//! OAuth 2.1 + PKCE for MCP servers.
//!
//! Discovery, dynamic client registration, the loopback callback, and token
//! refresh follow `electron/backend/mcp/oauth-provider.ts` plus the MCP SDK
//! authorization flow that provider plugs into.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use rv_core::RpcErrorCode;
use rv_secrets::SecretStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};

use crate::error::{ServiceError, ServiceResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access_token: String,
    pub token_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredTokens {
    #[serde(flatten)]
    tokens: OAuthTokens,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<i64>,
    #[serde(flatten)]
    binding: Option<OAuthBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OAuthBinding {
    issuer: String,
    mcp_endpoint: String,
    resource: Option<String>,
    resource_metadata_url: Option<String>,
    configured_client_id: Option<String>,
}

impl OAuthBinding {
    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.issuer == other.issuer
            && self.mcp_endpoint == other.mcp_endpoint
            && self.resource == other.resource
            && self.configured_client_id == other.configured_client_id
    }
}

#[derive(Serialize, Deserialize)]
struct StoredClient {
    #[serde(flatten)]
    info: ClientInformation,
    #[serde(flatten)]
    binding: Option<OAuthBinding>,
}

struct OAuthDiscovery {
    binding: OAuthBinding,
    scope: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OAuthFlightKey {
    pub scope_id: usize,
    pub server_id: i64,
}

pub(crate) struct OAuthRefreshFlight {
    pub lock: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    completed: Mutex<Option<(u64, String, OAuthTokens)>>,
}

impl OAuthRefreshFlight {
    fn new() -> Self {
        Self {
            lock: tokio::sync::Mutex::new(()),
            generation: AtomicU64::new(1),
            completed: Mutex::new(None),
        }
    }

    pub(crate) fn current_epoch(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        *crate::lock_unpoisoned(&self.completed, "OAuth completed refresh") = None;
    }
}

fn flights_registry() -> &'static Mutex<HashMap<OAuthFlightKey, std::sync::Weak<OAuthRefreshFlight>>>
{
    static FLIGHTS: OnceLock<Mutex<HashMap<OAuthFlightKey, std::sync::Weak<OAuthRefreshFlight>>>> =
        OnceLock::new();
    FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn acquire_refresh_flight(key: OAuthFlightKey) -> Arc<OAuthRefreshFlight> {
    let mut map = crate::lock_unpoisoned(flights_registry(), "OAuth refresh flights");
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = map.get(&key).and_then(std::sync::Weak::upgrade) {
        return existing;
    }
    let created = Arc::new(OAuthRefreshFlight::new());
    map.insert(key, Arc::downgrade(&created));
    created
}

pub(crate) fn clear_refresh_flight(key: OAuthFlightKey) {
    let mut map = crate::lock_unpoisoned(flights_registry(), "OAuth refresh flights");
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(weak) = map.remove(&key)
        && let Some(active) = weak.upgrade()
    {
        active.bump_generation();
    }
}

#[cfg(test)]
pub(crate) fn has_live_refresh_flight(key: OAuthFlightKey) -> bool {
    let mut map = crate::lock_unpoisoned(flights_registry(), "OAuth refresh flights");
    map.retain(|_, weak| weak.strong_count() > 0);
    map.get(&key).and_then(std::sync::Weak::upgrade).is_some()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientInformation {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint_auth_method: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProtectedResourceMetadata {
    pub resource: String,
    pub authorization_servers: Vec<String>,
    pub scopes_supported: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AuthorizationServerMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub token_endpoint_auth_methods_supported: Vec<String>,
    pub scopes_supported: Vec<String>,
}

pub struct McpOAuthProvider<'a> {
    pub server_id: i64,
    pub server_name: String,
    pub configured_client_id: Option<String>,
    pub secrets: &'a SecretStore,
    pub on_open_external: Arc<dyn Fn(String) + Send + Sync>,
    interactive: AtomicBool,
    pending_state: tokio::sync::Mutex<Option<String>>,
    expected_state: Option<Arc<std::sync::Mutex<Option<String>>>>,
    redirect_url: tokio::sync::Mutex<String>,
    pending_verifier: tokio::sync::Mutex<Option<String>>,
    discovery: Mutex<Option<OAuthDiscovery>>,
    lease: Option<Arc<Mutex<bool>>>,
    scope_id: usize,
    http: reqwest::Client,
    loopback_http: reqwest::Client,
}

// Leaves out the OAuth state, PKCE verifier and secret store.
impl std::fmt::Debug for McpOAuthProvider<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpOAuthProvider")
            .field("server_id", &self.server_id)
            .field("server_name", &self.server_name)
            .finish_non_exhaustive()
    }
}

impl<'a> McpOAuthProvider<'a> {
    pub fn new(
        server_id: i64,
        server_name: impl Into<String>,
        configured_client_id: Option<String>,
        secrets: &'a SecretStore,
        on_open_external: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            server_id,
            server_name: server_name.into(),
            configured_client_id,
            secrets,
            on_open_external,
            interactive: AtomicBool::new(false),
            pending_state: tokio::sync::Mutex::new(None),
            expected_state: None,
            redirect_url: tokio::sync::Mutex::new("http://127.0.0.1:0/oauth/callback".to_owned()),
            pending_verifier: tokio::sync::Mutex::new(None),
            discovery: Mutex::new(None),
            lease: None,
            scope_id: std::ptr::from_ref(secrets) as usize,
            http: oauth_http(false),
            loopback_http: oauth_http(true),
        }
    }

    pub(crate) fn with_lease(mut self, lease: Arc<Mutex<bool>>) -> Self {
        self.lease = Some(lease);
        self
    }

    pub(crate) fn with_scope_id(mut self, scope_id: usize) -> Self {
        self.scope_id = scope_id;
        self
    }

    pub(crate) fn flight_key(&self) -> OAuthFlightKey {
        OAuthFlightKey {
            scope_id: self.scope_id,
            server_id: self.server_id,
        }
    }

    fn write_credentials<T>(&self, write: impl FnOnce() -> ServiceResult<T>) -> ServiceResult<T> {
        let lease = self
            .lease
            .as_ref()
            .map(|lease| crate::lock_unpoisoned(lease, "OAuth lease"));
        if lease.as_deref() == Some(&false) {
            return Err(oauth_failure(
                "MCP configuration changed during authorization",
            ));
        }
        write()
    }

    fn http_for(&self, url: &str) -> &reqwest::Client {
        if crate::loopback::is_loopback_url(url) {
            &self.loopback_http
        } else {
            &self.http
        }
    }

    fn oauth_ns(&self) -> String {
        format!("mcp-oauth:{}", self.server_id)
    }

    fn server_ns(&self) -> String {
        format!("mcp:{}", self.server_id)
    }

    pub fn set_interactive(&self, enabled: bool) {
        self.interactive.store(enabled, Ordering::SeqCst);
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive.load(Ordering::SeqCst)
    }

    pub async fn client_information(&self) -> ServiceResult<Option<ClientInformation>> {
        if let Some(client_id) = self
            .configured_client_id
            .as_ref()
            .filter(|id| !id.is_empty())
        {
            let client_secret = self.secrets.get_secret(&self.server_ns(), "clientSecret")?;
            return Ok(Some(ClientInformation {
                client_id: client_id.clone(),
                client_secret,
                token_endpoint_auth_method: None,
            }));
        }
        let binding = self.discovered_binding();
        Ok(self
            .stored_client()?
            .filter(|client| {
                binding.as_ref().is_none_or(|binding| {
                    client
                        .binding
                        .as_ref()
                        .is_some_and(|stored| stored.matches(binding))
                })
            })
            .map(|client| client.info))
    }

    pub fn save_client_information(&self, info: &ClientInformation) -> ServiceResult<()> {
        self.save_credential(
            "client_info",
            &StoredClient {
                info: info.clone(),
                binding: self.discovered_binding(),
            },
        )
    }

    fn stored_client(&self) -> ServiceResult<Option<StoredClient>> {
        Ok(self
            .secrets
            .get_secret(&self.oauth_ns(), "client_info")?
            .and_then(|raw| serde_json::from_str(&raw).ok()))
    }

    fn save_credential(&self, key: &str, value: &impl Serialize) -> ServiceResult<()> {
        self.write_credentials(|| {
            let raw =
                serde_json::to_string(value).map_err(|error| oauth_failure(error.to_string()))?;
            self.secrets.set_secret(&self.oauth_ns(), key, &raw)?;
            Ok(())
        })
    }

    pub async fn tokens(&self) -> ServiceResult<Option<OAuthTokens>> {
        Ok(self.token_state()?.map(|(tokens, _)| tokens))
    }

    pub(crate) fn token_state(&self) -> ServiceResult<Option<(OAuthTokens, bool)>> {
        Ok(self.stored_tokens()?.map(|stored| {
            let expired = token_expired(&stored);
            (stored.tokens, expired)
        }))
    }

    fn stored_tokens(&self) -> ServiceResult<Option<StoredTokens>> {
        Ok(self
            .secrets
            .get_secret(&self.oauth_ns(), "tokens")?
            .and_then(|raw| serde_json::from_str(&raw).ok()))
    }

    pub(crate) fn bound_token_state(
        &self,
        endpoint: &str,
    ) -> ServiceResult<Option<(OAuthTokens, bool, OAuthBinding)>> {
        let endpoint = oauth_resource_endpoint(endpoint)?;
        Ok(self.stored_tokens()?.and_then(|stored| {
            let expired = token_expired(&stored);
            let binding = stored.binding?;
            (binding.mcp_endpoint == endpoint.as_str()
                && binding.configured_client_id == self.configured_client_id)
                .then_some((stored.tokens, expired, binding))
        }))
    }

    pub fn save_tokens(&self, tokens: &OAuthTokens) -> ServiceResult<()> {
        clear_refresh_flight(self.flight_key());
        self.save_tokens_internal(tokens)
    }

    fn save_tokens_internal(&self, tokens: &OAuthTokens) -> ServiceResult<()> {
        let stored = StoredTokens {
            tokens: tokens.clone(),
            expires_at: tokens.expires_in.map(|seconds| {
                chrono::Utc::now()
                    .timestamp()
                    .saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX))
            }),
            binding: self.discovered_binding(),
        };
        self.save_credential("tokens", &stored)
    }

    pub fn save_code_verifier(&self, verifier: &str) -> ServiceResult<()> {
        self.write_credentials(|| {
            self.secrets
                .set_secret(&self.oauth_ns(), "code_verifier", verifier)?;
            Ok(())
        })
    }

    pub fn code_verifier(&self) -> ServiceResult<String> {
        self.secrets
            .require_secret(&self.oauth_ns(), "code_verifier")
            .map_err(Into::into)
    }

    pub fn invalidate(&self, scope: &str) -> ServiceResult<()> {
        clear_refresh_flight(self.flight_key());
        self.write_credentials(|| {
            match scope {
                "all" => self.secrets.delete_namespace(&self.oauth_ns())?,
                "client" => self
                    .secrets
                    .delete_secret(&self.oauth_ns(), "client_info")?,
                "tokens" => self.secrets.delete_secret(&self.oauth_ns(), "tokens")?,
                "verifier" => self
                    .secrets
                    .delete_secret(&self.oauth_ns(), "code_verifier")?,
                "discovery" => {}
                _ => {}
            }
            Ok(())
        })
    }

    pub async fn redirect_url(&self) -> String {
        self.redirect_url.lock().await.clone()
    }

    pub async fn set_redirect_url(&self, url: String) {
        *self.redirect_url.lock().await = url;
    }

    pub fn bind_expected_state(&mut self, slot: Arc<std::sync::Mutex<Option<String>>>) {
        self.expected_state = Some(slot);
    }

    pub async fn discover(
        &self,
        mcp_url: &str,
        www_authenticate: Option<&str>,
    ) -> ServiceResult<(ProtectedResourceMetadata, AuthorizationServerMetadata)> {
        let endpoint = oauth_resource_endpoint(mcp_url)?;
        let bound_url = self
            .bound_token_state(mcp_url)?
            .and_then(|(_, _, binding)| binding.resource_metadata_url);
        let candidates = resource_metadata_candidates(mcp_url, www_authenticate, bound_url);
        let scope = www_authenticate.and_then(|header| auth_param(header, "scope"));
        let mut saw_not_found = false;
        let mut last_error = None;
        for url in candidates {
            match self.fetch_resource(&url).await {
                Ok(resource) => {
                    check_resource_endpoint(&endpoint, &resource.resource)?;
                    let issuer = resource
                        .authorization_servers
                        .first()
                        .cloned()
                        .filter(|issuer| !issuer.is_empty())
                        .unwrap_or_else(|| origin_of(mcp_url));
                    let auth = self.fetch_authorization_server(&issuer).await?;
                    let scope = select_scope(scope, &resource.scopes_supported);
                    self.record_discovery(
                        &endpoint,
                        &auth,
                        Some(resource.resource.clone()),
                        Some(url),
                        scope,
                    );
                    return Ok((resource, auth));
                }
                Err(error) if is_not_found(&error) => {
                    saw_not_found = true;
                    last_error = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        if saw_not_found {
            let auth = self.fetch_authorization_server(&origin_of(mcp_url)).await?;
            let scope = select_scope(scope, &[]);
            self.record_discovery(&endpoint, &auth, None, None, scope);
            return Ok((
                ProtectedResourceMetadata {
                    resource: endpoint.to_string(),
                    authorization_servers: vec![auth.issuer.clone()],
                    scopes_supported: Vec::new(),
                },
                auth,
            ));
        }
        Err(last_error.unwrap_or_else(|| {
            ServiceError::new(RpcErrorCode::McpOauthFailed, "OAuth discovery failed")
        }))
    }

    async fn fetch_resource(&self, url: &str) -> ServiceResult<ProtectedResourceMetadata> {
        let value = self.get_json(url).await?;
        Ok(ProtectedResourceMetadata {
            resource: value
                .get("resource")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            authorization_servers: string_list(&value["authorization_servers"]),
            scopes_supported: string_list(&value["scopes_supported"]),
        })
    }

    async fn fetch_authorization_server(
        &self,
        issuer: &str,
    ) -> ServiceResult<AuthorizationServerMetadata> {
        let expected_issuer = validate_oauth_endpoint(issuer)?;
        if expected_issuer.query().is_some() || expected_issuer.fragment().is_some() {
            return Err(oauth_failure("Invalid OAuth authorization server issuer"));
        }
        let mut last_error = None;
        let mut value = None;
        for url in authorization_metadata_urls(issuer) {
            match self.get_json(&url).await {
                Ok(found) => {
                    value = Some(found);
                    break;
                }
                Err(error) if is_not_found(&error) => last_error = Some(error),
                Err(error) => return Err(error),
            }
        }
        let value = value.ok_or_else(|| {
            last_error.unwrap_or_else(|| {
                ServiceError::new(
                    RpcErrorCode::McpOauthFailed,
                    "Authorization server metadata was not found",
                )
            })
        })?;
        let actual_issuer = value["issuer"]
            .as_str()
            .ok_or_else(|| oauth_failure("Authorization server metadata is missing issuer"))?;
        if validate_oauth_endpoint(actual_issuer)? != expected_issuer {
            return Err(oauth_failure(
                "Authorization server metadata issuer does not match discovery",
            ));
        }
        Ok(AuthorizationServerMetadata {
            issuer: expected_issuer.to_string(),
            authorization_endpoint: value
                .get("authorization_endpoint")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            token_endpoint: value
                .get("token_endpoint")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            registration_endpoint: value
                .get("registration_endpoint")
                .and_then(Value::as_str)
                .map(str::to_owned),
            token_endpoint_auth_methods_supported: string_list(
                &value["token_endpoint_auth_methods_supported"],
            ),
            scopes_supported: string_list(&value["scopes_supported"]),
        })
    }

    async fn get_json(&self, url: &str) -> ServiceResult<Value> {
        validate_oauth_endpoint(url)?;
        let response = self.http_for(url).get(url).send().await.map_err(|error| {
            ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                format!("OAuth discovery failed: {error}"),
            )
        })?;
        if !response.status().is_success() {
            return Err(ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                format!("OAuth discovery {} returned {}", url, response.status()),
            ));
        }
        response.json().await.map_err(|error| {
            ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                format!("OAuth discovery JSON failed: {error}"),
            )
        })
    }

    pub async fn ensure_client(
        &self,
        metadata: &AuthorizationServerMetadata,
        redirect_url: &str,
    ) -> ServiceResult<ClientInformation> {
        if let Some(info) = self.client_information().await? {
            if let Some(binding) = self.discovered_binding()
                && self.configured_client_id.is_some()
            {
                let stored = self.stored_client()?;
                if stored.as_ref().is_some_and(|stored| {
                    stored.info.client_id == info.client_id
                        && stored.info.client_secret == info.client_secret
                        && stored
                            .binding
                            .as_ref()
                            .is_some_and(|stored| stored.issuer != binding.issuer)
                }) {
                    return Err(oauth_failure(
                        "Configured OAuth client is bound to a different issuer",
                    ));
                }
                if stored.as_ref().and_then(|stored| stored.binding.as_ref()) != Some(&binding) {
                    self.save_client_information(&info)?;
                }
            }
            return Ok(info);
        }
        let endpoint = metadata.registration_endpoint.as_deref().ok_or_else(|| {
            ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                "Authorization server has no registration endpoint",
            )
        })?;
        validate_oauth_endpoint(endpoint)?;
        let mut body = json!({
            "client_name": format!("Reelvox ({})", self.server_name),
            "redirect_uris": [redirect_url],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        });
        if let Some(scope) = self.requested_scope() {
            body["scope"] = json!(scope);
        }
        let response = self
            .http_for(endpoint)
            .post(endpoint)
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                ServiceError::new(
                    RpcErrorCode::McpOauthFailed,
                    format!("Dynamic client registration failed: {error}"),
                )
            })?;
        if !response.status().is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                format!("Dynamic client registration failed: {text}"),
            ));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|error| ServiceError::new(RpcErrorCode::McpOauthFailed, error.to_string()))?;
        let info = ClientInformation {
            client_id: value
                .get("client_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            client_secret: value
                .get("client_secret")
                .and_then(Value::as_str)
                .map(str::to_owned),
            token_endpoint_auth_method: value["token_endpoint_auth_method"]
                .as_str()
                .map(str::to_owned),
        };
        if info.client_id.is_empty() {
            return Err(ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                "Registration response missing client_id",
            ));
        }
        self.save_client_information(&info)?;
        Ok(info)
    }

    pub async fn authorization_url(
        &self,
        metadata: &AuthorizationServerMetadata,
        client_id: &str,
        redirect_url: &str,
    ) -> ServiceResult<String> {
        let verifier = random_verifier();
        let challenge = pkce_s256(&verifier);
        self.save_code_verifier(&verifier)?;
        *self.pending_verifier.lock().await = Some(verifier);
        let state = random_state();
        *self.pending_state.lock().await = Some(state.clone());
        if let Some(slot) = &self.expected_state {
            *crate::lock_unpoisoned(slot, "OAuth expected state") = Some(state.clone());
        }
        let mut url = validate_oauth_endpoint(&metadata.authorization_endpoint)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_url)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state);
        if let Some(resource) = self
            .discovered_binding()
            .and_then(|binding| binding.resource)
        {
            url.query_pairs_mut().append_pair("resource", &resource);
        }
        if let Some(scope) = self.requested_scope() {
            url.query_pairs_mut().append_pair("scope", &scope);
            if scope
                .split_ascii_whitespace()
                .any(|part| part == "offline_access")
            {
                url.query_pairs_mut().append_pair("prompt", "consent");
            }
        }
        Ok(url.to_string())
    }

    pub async fn exchange_code(
        &self,
        metadata: &AuthorizationServerMetadata,
        client: &ClientInformation,
        redirect_url: &str,
        code: &str,
    ) -> ServiceResult<OAuthTokens> {
        let verifier = match self.pending_verifier.lock().await.take() {
            Some(verifier) => verifier,
            None => self.code_verifier()?,
        };
        let form = vec![
            ("grant_type".to_owned(), "authorization_code".to_owned()),
            ("code".to_owned(), code.to_owned()),
            ("redirect_uri".to_owned(), redirect_url.to_owned()),
            ("code_verifier".to_owned(), verifier),
        ];
        let mut tokens = self.post_token(metadata, client, form).await?;
        if tokens.scope.is_none() {
            tokens.scope = self.requested_scope();
        }
        Ok(tokens)
    }

    pub async fn refresh(
        &self,
        metadata: &AuthorizationServerMetadata,
        client: &ClientInformation,
        refresh_token: &str,
    ) -> ServiceResult<OAuthTokens> {
        let flight = acquire_refresh_flight(self.flight_key());
        let arrival_epoch = flight.current_epoch();
        let _guard = flight.lock.lock().await;
        self.refresh_locked(&flight, arrival_epoch, metadata, client, refresh_token)
            .await
    }

    pub(crate) async fn refresh_locked(
        &self,
        flight: &OAuthRefreshFlight,
        arrival_epoch: u64,
        metadata: &AuthorizationServerMetadata,
        client: &ClientInformation,
        refresh_token: &str,
    ) -> ServiceResult<OAuthTokens> {
        // Single-flight deduplication: reuse the fresh result ONLY if another concurrent
        // caller completed a refresh for `refresh_token` while we waited on `flight.lock`
        // (`completed_epoch > arrival_epoch`), never serving stale results to sequential calls.
        {
            let guard = crate::lock_unpoisoned(&flight.completed, "OAuth completed refresh");
            if let Some((completed_epoch, prev_refresh, fresh_tokens)) = guard.as_ref()
                && *completed_epoch > arrival_epoch
                && prev_refresh == refresh_token
            {
                return Ok(fresh_tokens.clone());
            }
        }
        if let Some(stored) = self.stored_tokens()?
            && !token_expired(&stored)
            && stored
                .tokens
                .refresh_token
                .as_deref()
                .is_some_and(|rt| rt != refresh_token)
            && self
                .discovered_binding()
                .zip(stored.binding.as_ref())
                .is_none_or(|(cur, st)| st.matches(&cur))
        {
            return Ok(stored.tokens);
        }

        let form = vec![
            ("grant_type".to_owned(), "refresh_token".to_owned()),
            ("refresh_token".to_owned(), refresh_token.to_owned()),
        ];
        let mut tokens = self.post_token(metadata, client, form).await?;
        if tokens.refresh_token.is_none() {
            tokens.refresh_token = Some(refresh_token.to_owned());
        }
        if tokens.scope.is_none() {
            let binding = self.discovered_binding();
            tokens.scope = self
                .stored_tokens()?
                .filter(|stored| {
                    stored
                        .binding
                        .as_ref()
                        .zip(binding.as_ref())
                        .is_some_and(|(stored, current)| stored.matches(current))
                        && stored.tokens.refresh_token.as_deref() == Some(refresh_token)
                })
                .and_then(|stored| stored.tokens.scope);
        }
        self.save_tokens_internal(&tokens)?;
        let next_epoch = flight.generation.fetch_add(1, Ordering::AcqRel) + 1;
        *crate::lock_unpoisoned(&flight.completed, "OAuth completed refresh") =
            Some((next_epoch, refresh_token.to_owned(), tokens.clone()));
        Ok(tokens)
    }

    async fn post_token(
        &self,
        metadata: &AuthorizationServerMetadata,
        client: &ClientInformation,
        mut form: Vec<(String, String)>,
    ) -> ServiceResult<OAuthTokens> {
        let endpoint = &metadata.token_endpoint;
        validate_oauth_endpoint(endpoint)?;
        if let Some(resource) = self
            .discovered_binding()
            .and_then(|binding| binding.resource)
        {
            form.push(("resource".to_owned(), resource));
        }
        let mut request = self.http_for(endpoint).post(endpoint);
        let method = client_auth_method(client, &metadata.token_endpoint_auth_methods_supported);
        if method == "client_secret_basic" {
            let secret = client
                .client_secret
                .as_deref()
                .filter(|secret| !secret.is_empty())
                .ok_or_else(|| oauth_failure("HTTP Basic OAuth client is missing its secret"))?;
            request = request.basic_auth(
                encode_component(&client.client_id),
                Some(encode_component(secret)),
            );
        } else {
            form.push(("client_id".to_owned(), client.client_id.clone()));
            if method == "client_secret_post"
                && let Some(secret) = &client.client_secret
            {
                form.push(("client_secret".to_owned(), secret.clone()));
            }
        }
        let response = request
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(encode_form(&form))
            .send()
            .await
            .map_err(|error| ServiceError::new(RpcErrorCode::McpOauthFailed, error.to_string()))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                format!("Token endpoint failed ({status}): {text}"),
            ));
        }
        serde_json::from_str(&text).map_err(|error| {
            ServiceError::new(
                RpcErrorCode::McpOauthFailed,
                format!("Token response invalid: {error}"),
            )
        })
    }

    fn record_discovery(
        &self,
        endpoint: &reqwest::Url,
        auth: &AuthorizationServerMetadata,
        resource: Option<String>,
        resource_metadata_url: Option<String>,
        scope: Option<String>,
    ) {
        *crate::lock_unpoisoned(&self.discovery, "OAuth discovery") = Some(OAuthDiscovery {
            binding: OAuthBinding {
                issuer: auth.issuer.clone(),
                mcp_endpoint: endpoint.to_string(),
                resource,
                resource_metadata_url,
                configured_client_id: self.configured_client_id.clone(),
            },
            scope,
        });
    }

    pub(crate) fn discovered_binding(&self) -> Option<OAuthBinding> {
        crate::lock_unpoisoned(&self.discovery, "OAuth discovery")
            .as_ref()
            .map(|data| data.binding.clone())
    }

    fn requested_scope(&self) -> Option<String> {
        crate::lock_unpoisoned(&self.discovery, "OAuth discovery")
            .as_ref()
            .and_then(|data| data.scope.clone())
    }

    pub fn open_authorization(&self, url: &str) -> ServiceResult<()> {
        if !self.is_interactive() {
            return Err(ServiceError::new(
                RpcErrorCode::McpAuthRequired,
                "OAuth authorization is required before connecting",
            ));
        }
        (self.on_open_external)(url.to_owned());
        Ok(())
    }
}

fn oauth_http(loopback: bool) -> reqwest::Client {
    static LOOPBACK: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    static EXTERNAL: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = if loopback { &LOOPBACK } else { &EXTERNAL };
    client
        .get_or_init(|| {
            crate::loopback::build_http_client(
                loopback,
                crate::loopback::same_origin_redirects(),
                Some(Duration::from_secs(20)),
            )
        })
        .clone()
}

fn validate_oauth_endpoint(raw: &str) -> ServiceResult<reqwest::Url> {
    if let Ok(url) = reqwest::Url::parse(raw)
        && url.username().is_empty()
        && url.password().is_none()
        && (url.scheme() == "https"
            || (url.scheme() == "http" && crate::loopback::is_loopback_url(raw)))
    {
        return Ok(url);
    }
    Err(ServiceError::new(
        RpcErrorCode::McpOauthFailed,
        "Invalid OAuth endpoint URL",
    ))
}

fn oauth_failure(message: impl Into<String>) -> ServiceError {
    ServiceError::new(RpcErrorCode::McpOauthFailed, message)
}

fn oauth_resource_endpoint(raw: &str) -> ServiceResult<reqwest::Url> {
    let mut url =
        reqwest::Url::parse(raw).map_err(|_| oauth_failure("Invalid MCP resource URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(oauth_failure("Invalid MCP resource URL"));
    }
    url.set_fragment(None);
    Ok(url)
}

fn check_resource_endpoint(endpoint: &reqwest::Url, resource: &str) -> ServiceResult<()> {
    let parsed = oauth_resource_endpoint(resource)?;
    let parent = parsed.path().trim_end_matches('/');
    let path = endpoint.path();
    if resource.contains('#')
        || parsed.origin() != endpoint.origin()
        || parsed.query() != endpoint.query()
        || path.len() < parsed.path().len()
        || !(path == parent
            || path
                .strip_prefix(parent)
                .is_some_and(|tail| tail.starts_with('/')))
    {
        return Err(oauth_failure(
            "Protected resource does not match the MCP endpoint",
        ));
    }
    Ok(())
}

fn token_expired(stored: &StoredTokens) -> bool {
    stored
        .expires_at
        .is_some_and(|at| at <= chrono::Utc::now().timestamp())
}

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect()
}

fn select_scope(challenge: Option<String>, resource: &[String]) -> Option<String> {
    challenge
        .filter(|scope| !scope.trim().is_empty())
        .or_else(|| (!resource.is_empty()).then(|| resource.join(" ")))
}

fn client_auth_method<'a>(client: &'a ClientInformation, advertised: &[String]) -> &'a str {
    let supports = |name: &str| advertised.iter().any(|method| method == name);
    if let Some(method) = client.token_endpoint_auth_method.as_deref()
        && matches!(
            method,
            "client_secret_basic" | "client_secret_post" | "none"
        )
        && (advertised.is_empty() || supports(method))
    {
        return method;
    }
    if client.client_secret.is_none() {
        "none"
    } else if advertised.is_empty() || supports("client_secret_basic") {
        "client_secret_basic"
    } else if supports("client_secret_post") || !supports("none") {
        "client_secret_post"
    } else {
        "none"
    }
}

pub struct CallbackSession {
    redirect_url: String,
    state: Arc<tokio::sync::Mutex<CallbackInner>>,
    expected_state: Arc<std::sync::Mutex<Option<String>>>,
    shutdown: watch::Sender<bool>,
}

// Leaves out the received callback and the expected OAuth state.
impl std::fmt::Debug for CallbackSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CallbackSession")
            .field("redirect_url", &self.redirect_url)
            .finish_non_exhaustive()
    }
}

struct CallbackInner {
    outcome: Option<Result<String, String>>,
    notify: Arc<Notify>,
}

impl CallbackSession {
    pub fn redirect_url(&self) -> &str {
        &self.redirect_url
    }

    pub fn expected_state(&self) -> Arc<std::sync::Mutex<Option<String>>> {
        self.expected_state.clone()
    }

    pub async fn wait_for_code(
        &self,
        cancel: &tokio::sync::watch::Receiver<bool>,
    ) -> ServiceResult<String> {
        let mut cancel = cancel.clone();
        let deadline = tokio::time::sleep(Duration::from_secs(300));
        tokio::pin!(deadline);
        loop {
            if *cancel.borrow() {
                return Err(ServiceError::new(
                    RpcErrorCode::McpOauthFailed,
                    "OAuth authorization cancelled",
                ));
            }
            if let Some(outcome) = self.state.lock().await.outcome.clone() {
                return outcome
                    .map_err(|error| ServiceError::new(RpcErrorCode::McpOauthFailed, error));
            }
            let notify = self.state.lock().await.notify.clone();
            let notified = notify.notified();
            tokio::pin!(notified);
            tokio::select! {
                _ = &mut deadline => return Err(oauth_failure("OAuth authorization timed out after 300 seconds")),
                _ = &mut notified => {}
                changed = cancel.changed() => {
                    if changed.is_err() {
                        return Err(ServiceError::new(RpcErrorCode::McpOauthFailed, "OAuth authorization cancelled"));
                    }
                }
            }
        }
    }

    pub fn close(self) {
        let _ = self.shutdown.send(true);
    }
}

impl Drop for CallbackSession {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

pub async fn start_callback_server(
    expected_state: Option<Arc<std::sync::Mutex<Option<String>>>>,
) -> ServiceResult<(CallbackSession, String)> {
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|error| {
        ServiceError::new(
            RpcErrorCode::McpOauthFailed,
            format!("Failed to bind loopback OAuth callback server: {error}"),
        )
    })?;
    let port = listener
        .local_addr()
        .map_err(|error| ServiceError::new(RpcErrorCode::McpOauthFailed, error.to_string()))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/oauth/callback");
    let expected_state = expected_state.unwrap_or_else(|| Arc::new(std::sync::Mutex::new(None)));
    let state = Arc::new(tokio::sync::Mutex::new(CallbackInner {
        outcome: None,
        notify: Arc::new(Notify::new()),
    }));
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let task_state = state.clone();
    let task_expected = expected_state.clone();
    tokio::spawn(async move {
        let mut requests = tokio::task::JoinSet::new();
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            tokio::select! {
                biased;
                // Drop may signal before `changed()` is polled. `watch` keeps
                // that value, unlike `Notify`, which drops a permit with no waiter.
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = requests.join_next(), if !requests.is_empty() => {}
                accepted = listener.accept(), if requests.len() < 16 => {
                    let Ok((socket, _)) = accepted else { break };
                    let state = task_state.clone();
                    let expected = task_expected.clone();
                    requests.spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(3), read_callback(socket, state, expected)).await;
                    });
                }
            }
        }
    });
    Ok((
        CallbackSession {
            redirect_url: redirect.clone(),
            state,
            expected_state,
            shutdown: shutdown_tx,
        },
        redirect,
    ))
}

async fn read_callback(
    mut socket: TcpStream,
    state: Arc<tokio::sync::Mutex<CallbackInner>>,
    expected: Arc<std::sync::Mutex<Option<String>>>,
) -> std::io::Result<()> {
    let mut buf = [0; 8192];
    let mut len = 0;
    while len < buf.len() && !buf[..len].windows(2).any(|bytes| bytes == b"\r\n") {
        let read = socket.read(&mut buf[len..]).await?;
        if read == 0 {
            return Ok(());
        }
        len += read;
    }
    let request = String::from_utf8_lossy(&buf[..len]);
    let expected = crate::lock_unpoisoned(&expected, "OAuth expected state").clone();
    let (status, body, outcome) = handle_callback_request(&request, expected.as_deref());
    let reason = reqwest::StatusCode::from_u16(status)
        .ok()
        .and_then(|status| status.canonical_reason())
        .unwrap_or_default();
    let raw = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(raw.as_bytes()).await?;
    if let Some(outcome) = outcome {
        let mut state = state.lock().await;
        if state.outcome.is_none() {
            state.outcome = Some(outcome);
            state.notify.notify_one();
        }
    }
    Ok(())
}

fn handle_callback_request(
    request: &str,
    expected_state: Option<&str>,
) -> (u16, &'static str, Option<Result<String, String>>) {
    let mut request_line = request.lines().next().unwrap_or("").split_whitespace();
    if request_line.next() != Some("GET") {
        return (405, "Method not allowed", None);
    }
    let path = request_line.next().unwrap_or("/");
    let Ok(url) = reqwest::Url::parse(&format!("http://127.0.0.1{path}")) else {
        return (404, "Not found", None);
    };
    if url.path() != "/oauth/callback" {
        return (404, "Not found", None);
    }
    if let Some(error) = url
        .query_pairs()
        .find(|(key, _)| key == "error")
        .map(|(_, value)| value.into_owned())
        && !error.is_empty()
    {
        let desc = url
            .query_pairs()
            .find(|(key, _)| key == "error_description")
            .map(|(_, value)| value.into_owned())
            .unwrap_or(error);
        return (
            400,
            "<html><body><h1>Authorization failed</h1><p>You can close this tab.</p></body></html>",
            Some(Err(format!("OAuth callback returned error: {desc}"))),
        );
    }
    let returned_state = url
        .query_pairs()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value.into_owned());
    if expected_state.is_none() {
        return (400, "Authorization has not started", None);
    }
    if returned_state.as_deref() != expected_state {
        return (
            400,
            "<html><body><h1>OAuth state parameter mismatch</h1></body></html>",
            Some(Err("OAuth state parameter mismatch".to_owned())),
        );
    }
    let code = url
        .query_pairs()
        .find(|(key, _)| key == "code")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    if code.is_empty() {
        return (
            400,
            "<html><body><h1>Missing authorization code</h1></body></html>",
            Some(Err("OAuth callback missing code".to_owned())),
        );
    }
    (
        200,
        "<html><body><h1>Authorization complete</h1><p>You may return to Reelvox.</p></body></html>",
        Some(Ok(code)),
    )
}

pub fn pkce_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn random_verifier() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn random_state() -> String {
    let mut bytes = [0_u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_not_found(error: &ServiceError) -> bool {
    error.message.contains("returned 404") || error.message.contains(" 404")
}

fn resource_metadata_candidates(
    mcp_url: &str,
    www_authenticate: Option<&str>,
    bound_url: Option<String>,
) -> Vec<String> {
    let challenged = www_authenticate.and_then(|header| auth_param(header, "resource_metadata"));
    let scoped = alternate_resource_url(mcp_url);
    let root = format!(
        "{}/.well-known/oauth-protected-resource",
        origin_of(mcp_url)
    );
    let mut urls = Vec::new();
    for url in [challenged, bound_url, Some(scoped), Some(root)]
        .into_iter()
        .flatten()
    {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

fn authorization_metadata_urls(issuer: &str) -> Vec<String> {
    let origin = origin_of(issuer);
    let path = reqwest::Url::parse(issuer)
        .ok()
        .map(|url| url.path().trim_matches('/').to_owned())
        .unwrap_or_default();
    let mut urls = Vec::new();
    if !path.is_empty() {
        urls.push(format!(
            "{origin}/.well-known/oauth-authorization-server/{path}"
        ));
        urls.push(format!("{origin}/.well-known/openid-configuration/{path}"));
        urls.push(format!("{origin}/{path}/.well-known/openid-configuration"));
        urls.push(format!(
            "{origin}/{path}/.well-known/oauth-authorization-server"
        ));
    }
    urls.push(format!("{origin}/.well-known/oauth-authorization-server"));
    urls.push(format!("{origin}/.well-known/openid-configuration"));
    let mut unique = Vec::new();
    for url in urls {
        if !unique.contains(&url) {
            unique.push(url);
        }
    }
    unique
}

pub fn resource_metadata_url(mcp_url: &str, www_authenticate: Option<&str>) -> String {
    if let Some(header) = www_authenticate
        && let Some(url) = auth_param(header, "resource_metadata")
    {
        return url;
    }
    alternate_resource_url(mcp_url)
}

fn alternate_resource_url(mcp_url: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(mcp_url) else {
        return mcp_url.to_owned();
    };
    let path = url.path().trim_end_matches('/');
    url.set_path(&format!("/.well-known/oauth-protected-resource{path}"));
    url.set_fragment(None);
    url.into()
}

fn origin_of(raw: &str) -> String {
    reqwest::Url::parse(raw)
        .map(|url| {
            format!("{}://{}", url.scheme(), url.host_str().unwrap_or("")).to_owned()
                + url
                    .port()
                    .map(|port| format!(":{port}"))
                    .as_deref()
                    .unwrap_or("")
        })
        .unwrap_or_else(|_| raw.to_owned())
}

pub(crate) fn auth_param(header: &str, name: &str) -> Option<String> {
    let (scheme, mut params) = header.trim().split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    while let Some((key, raw)) = params
        .trim_start_matches(|ch: char| ch.is_whitespace() || ch == ',')
        .split_once('=')
    {
        let key = key.trim();
        if key.contains(char::is_whitespace) {
            break; // A new authentication scheme starts a separate challenge.
        }
        let raw = raw.trim_start();
        let value = if let Some(quoted) = raw.strip_prefix('"') {
            let mut value = String::new();
            let mut escaped = false;
            let end = quoted.char_indices().find_map(|(index, ch)| {
                if escaped {
                    value.push(ch);
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    return Some(index);
                } else {
                    value.push(ch);
                }
                None
            })?;
            params = &quoted[end + 1..];
            value
        } else {
            let (value, rest) = raw.split_once(',').unwrap_or((raw, ""));
            params = rest;
            value.trim().to_owned()
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

fn encode_form(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn encode_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(byte as char);
        } else if byte == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::TcpStream;

    use super::start_callback_server;

    #[tokio::test(start_paused = true)]
    async fn a_silently_failed_browser_open_times_out_after_five_minutes() {
        use std::sync::Arc;
        let db = rv_db::LibraryDatabase::open_in_memory().unwrap();
        let secrets = rv_secrets::SecretStore::new(
            db.connection().clone(),
            Arc::new(rv_secrets::AesGcmCipher::generate()),
        );
        let provider = super::McpOAuthProvider::new(1, "silent", None, &secrets, Arc::new(|_| {}));
        provider.set_interactive(true);
        let (session, _) = start_callback_server(None).await.unwrap();
        provider
            .open_authorization("https://example.test/authorize")
            .unwrap();
        let (_cancel, receiver) = tokio::sync::watch::channel(false);
        let start = tokio::time::Instant::now();
        let error = session.wait_for_code(&receiver).await.unwrap_err();
        assert_eq!(error.code, rv_core::RpcErrorCode::McpOauthFailed);
        assert!(error.message().contains("timed out"));
        assert_eq!(start.elapsed(), Duration::from_secs(300));
    }

    #[tokio::test]
    async fn fragmented_callback_requires_live_state_and_ignores_idle_connections() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let expected = Arc::new(Mutex::new(None));
        let (session, redirect) = start_callback_server(Some(expected.clone())).await.unwrap();
        let url = reqwest::Url::parse(&redirect).unwrap();
        let address = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap());
        let idle = TcpStream::connect(&address).await.unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let early = http
            .get(format!("{redirect}?code=early"))
            .send()
            .await
            .unwrap();
        assert_eq!(early.status(), 400);
        *expected.lock().unwrap() = Some("live-state".to_owned());

        let mut socket = TcpStream::connect(&address).await.unwrap();
        socket
            .write_all(b"GET /oauth/callback?state=live-state&co")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(15)).await;
        socket
            .write_all(b"de=authorized HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let (_cancel, receiver) = tokio::sync::watch::channel(false);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), session.wait_for_code(&receiver))
                .await
                .unwrap()
                .unwrap(),
            "authorized"
        );
        let mut status = String::new();
        socket.read_to_string(&mut status).await.unwrap();
        assert!(status.starts_with("HTTP/1.1 200 "));
        drop(session);
        drop(idle);
        assert!(super::validate_oauth_endpoint("http://example.com/token").is_err());
        assert!(super::validate_oauth_endpoint("https://key:secret@example.com/token").is_err());
    }

    #[tokio::test]
    async fn dropping_callback_session_stops_the_listener() {
        let (session, redirect) = start_callback_server(None).await.unwrap();
        let url = reqwest::Url::parse(&redirect).unwrap();
        let address = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap());
        let live = TcpStream::connect(&address)
            .await
            .expect("callback listener is bound");
        drop(live);
        drop(session);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if listener_gone(&address).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
                assert!(
                    listener_gone(&address).await,
                    "callback listener accepted again after CallbackSession was dropped"
                );
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "callback listener still accepting after CallbackSession was dropped"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn listener_gone(address: &str) -> bool {
        match TcpStream::connect(address).await {
            // Dropping the listener resets a handshake that already reached the
            // backlog. A later refused connect is the same released port.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
                ) =>
            {
                true
            }
            Ok(stream) => {
                drop(stream);
                false
            }
            Err(error) => panic!("unexpected connect error after drop: {error}"),
        }
    }
}
