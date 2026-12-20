//! Streamable HTTP/HTTPS network MCP client, visual server catalog, 3-state tool policies,
//! `Auto` authentication discovery, per-server proxy overrides, and aggregate health.
//!
//! Only network Streamable HTTP/HTTPS MCP servers are supported (`stdio` and raw JSON imports
//! are rejected by design).

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use rig::completion::message::ToolName;
use rig::tool::{DynamicTool, ToolExecutionError, ToolOutput};
use rig_rmcp::rmcp::RoleClient;
use rig_rmcp::rmcp::ServiceExt;
use rig_rmcp::rmcp::model::ClientJsonRpcMessage;
use rig_rmcp::rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rig_rmcp::rmcp::transport::Transport;
use rig_rmcp::{McpConnection, McpTool};
use rv_core::{
    CreateMcpServerInput, McpAggregateHealth, McpAuthKind, McpConnectionState, McpProxySetting,
    McpSecretInput, McpServerStatus, McpServerSummary, McpToolInfo, McpToolInputField,
    McpToolPolicy, McpTransport, RpcErrorCode, ToolApprovalDecision, UpdateMcpServerInput,
};
use rv_db::{LibraryDatabase, OptionalExtension};
use rv_secrets::SecretStore;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, watch};
use url::Url;

use crate::error::{ServiceError, ServiceResult};
use crate::oauth::{self, McpOAuthProvider};
use crate::proxy::{MCP_PROXY_SECRET_NAMESPACE, build_mcp_http_client, load_global_proxy_settings};
use crate::url_policy::{UrlProblem, mcp_url_problem};

const MAX_SCHEMA_DEPTH: usize = 24;
const MAX_SCHEMA_PROPERTIES: usize = 128;
const MAX_MCP_TOOL_NAME_CHARS: usize = 64;
const MAX_MCP_TITLE_CHARS: usize = 128;
const MAX_MCP_DESCRIPTION_CHARS: usize = 512;
const MAX_SCHEMA_DESCRIPTION_CHARS: usize = 256;
const MAX_SSE_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const MAX_SSE_RETRY_MS: u64 = 10_000;
const MAX_INBOX_MESSAGES: usize = 1_024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Header names accepted by visual MCP custom headers: ASCII letters, digits, and `-`.
pub fn is_valid_mcp_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Header values accepted by visual MCP custom headers: valid HTTP header values with no
/// CR, LF, or NUL control characters.
pub fn is_valid_mcp_header_value(value: &str) -> bool {
    !value.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
        && HeaderValue::from_str(value).is_ok()
}

#[derive(Deserialize)]
struct StoredPolicyWrapper(
    #[serde(deserialize_with = "rv_core::deserialize_mcp_tool_policy_map")]
    BTreeMap<String, McpToolPolicy>,
);

fn parse_stored_tool_policy(raw: &str) -> BTreeMap<String, McpToolPolicy> {
    serde_json::from_str::<StoredPolicyWrapper>(raw)
        .map(|w| w.0)
        .unwrap_or_default()
}

fn parse_stored_proxy_override(raw: &str, has_proxy_password: bool) -> McpProxySetting {
    let mut parsed = serde_json::from_str::<McpProxySetting>(raw).unwrap_or_default();
    if let McpProxySetting::Custom(cfg) = &mut parsed {
        cfg.has_password = has_proxy_password;
    }
    parsed
}

const MCP_SELECT_COLS: &str = r#"SELECT "id", "name", "transport", "url", "enabled", "tool_policy",
    "auth_kind", "proxy_setting_json", "client_id", "allow_insecure_http",
    "secret_configured", "header_names"
    FROM "mcp_servers""#;

struct RawMcpRow {
    id: i64,
    name: String,
    transport: String,
    url: String,
    enabled: bool,
    tool_policy_raw: String,
    auth_kind_raw: String,
    proxy_setting_raw: String,
    client_id: Option<String>,
    allow_insecure_http: bool,
    secret_configured: bool,
    header_names_raw: String,
}

macro_rules! map_raw_mcp_row {
    ($row:expr) => {{
        let row = $row;
        Ok(RawMcpRow {
            id: row.get(0)?,
            name: row.get(1)?,
            transport: row.get(2)?,
            url: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
            enabled: row.get::<_, i64>(4)? == 1,
            tool_policy_raw: row.get(5)?,
            auth_kind_raw: row.get(6)?,
            proxy_setting_raw: row.get(7)?,
            client_id: row.get(8)?,
            allow_insecure_http: row.get::<_, i64>(9)? == 1,
            secret_configured: row.get::<_, i64>(10)? == 1,
            header_names_raw: row.get(11)?,
        })
    }};
}

impl RawMcpRow {
    fn into_summary(self, has_proxy_password: bool) -> McpServerSummary {
        McpServerSummary {
            id: self.id,
            name: self.name,
            transport: McpTransport::StreamableHttp,
            url: self.url,
            enabled: self.enabled,
            tool_policy: parse_stored_tool_policy(&self.tool_policy_raw),
            auth_kind: parse_auth(&self.auth_kind_raw),
            proxy_override: parse_stored_proxy_override(
                &self.proxy_setting_raw,
                has_proxy_password,
            ),
            client_id: self.client_id,
            allow_insecure_http: self.allow_insecure_http,
            secret_configured: self.secret_configured,
            header_names: serde_json::from_str(&self.header_names_raw).unwrap_or_default(),
        }
    }
}

/// Async approval gate injected by `AgentService` to mediate `McpToolPolicy::NeedsApproval` calls.
pub(crate) type McpApprovalFuture =
    Pin<Box<dyn Future<Output = Result<ToolApprovalDecision, ToolExecutionError>> + Send>>;

pub(crate) struct McpApprovalRequest {
    pub server_id: i64,
    pub server_name: String,
    pub raw_name: String,
    pub display_title: String,
    pub arguments: BTreeMap<String, Value>,
}

pub(crate) type McpApprovalGate =
    Arc<dyn Fn(McpApprovalRequest) -> McpApprovalFuture + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("Authorization required www-authenticate:{www_authenticate}")]
    AuthRequired { www_authenticate: String },
    #[error("{0}")]
    Message(String),
}

#[derive(Debug, thiserror::Error)]
enum ConnectError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error(transparent)]
    Service(#[from] ServiceError),
}

impl ConnectError {
    fn into_service(self) -> ServiceError {
        match self {
            Self::Transport(TransportError::AuthRequired { www_authenticate }) => {
                ServiceError::mcp_auth_required(if www_authenticate.is_empty() {
                    "Authorization required".to_owned()
                } else {
                    format!("Authorization required www-authenticate:{www_authenticate}")
                })
            }
            Self::Transport(TransportError::Message(message)) => ServiceError::mcp_connect(message),
            Self::Service(error) => error,
        }
    }
}

pub struct StreamableHttpTransport {
    shared: Arc<HttpShared>,
}

// Prints no fields: the shared state carries the server's auth headers.
crate::impl_debug_non_exhaustive!(StreamableHttpTransport);

struct HttpShared {
    client: reqwest::Client,
    url: String,
    headers: HeaderMap,
    oauth: Option<OAuthTransportAuth>,
    session_id: Mutex<Option<String>>,
    protocol_version: Mutex<Option<String>>,
    inbox: Mutex<VecDeque<RxJsonRpcMessage<RoleClient>>>,
    notify: Notify,
    closed: watch::Sender<bool>,
}

impl StreamableHttpTransport {
    pub fn new(url: impl Into<String>, headers: HeaderMap) -> Self {
        let url = url.into();
        let client = crate::loopback::reqwest_client_for_url(
            &url,
            crate::loopback::same_origin_redirects(),
            None,
        );
        Self::with_client(url, headers, client)
    }

    pub fn with_client(
        url: impl Into<String>,
        headers: HeaderMap,
        client: reqwest::Client,
    ) -> Self {
        Self {
            shared: Arc::new(HttpShared {
                client,
                url: url.into(),
                headers,
                oauth: None,
                session_id: Mutex::new(None),
                protocol_version: Mutex::new(None),
                inbox: Mutex::new(VecDeque::new()),
                notify: Notify::new(),
                closed: watch::channel(false).0,
            }),
        }
    }

    fn with_oauth(mut self, oauth: OAuthTransportAuth) -> Self {
        Arc::get_mut(&mut self.shared).expect("new transport").oauth = Some(oauth);
        self
    }
}

impl Transport<RoleClient> for StreamableHttpTransport {
    type Error = TransportError;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let shared = self.shared.clone();
        async move { post_message(shared, item).await }
    }

    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send {
        let shared = self.shared.clone();
        async move {
            loop {
                let notified = shared.notify.notified();
                tokio::pin!(notified);
                if let Some(message) =
                    crate::lock_unpoisoned(&shared.inbox, "MCP inbox").pop_front()
                {
                    return Some(message);
                }
                if *shared.closed.borrow() {
                    return None;
                }
                notified.await;
            }
        }
    }

    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        let shared = self.shared.clone();
        async move {
            shared.closed.send_replace(true);
            shared.notify.notify_waiters();
            let session = crate::lock_unpoisoned(&shared.session_id, "MCP session id").clone();
            if let Some(session) = session {
                let mut request = shared
                    .client
                    .delete(&shared.url)
                    .timeout(HTTP_TIMEOUT)
                    .headers(shared.headers.clone())
                    .header("mcp-session-id", session);
                if let Some(version) =
                    crate::lock_unpoisoned(&shared.protocol_version, "MCP protocol version").clone()
                {
                    request = request.header("MCP-Protocol-Version", version);
                }
                if let Some(oauth) = &shared.oauth
                    && let Some(token) =
                        crate::lock_unpoisoned(&oauth.last_token, "MCP access token").clone()
                {
                    request = request.bearer_auth(token);
                }
                if let Err(error) = request.send().await {
                    tracing::debug!(%error, "MCP session DELETE failed");
                }
            }
            Ok(())
        }
    }
}

async fn post_message(
    shared: Arc<HttpShared>,
    item: ClientJsonRpcMessage,
) -> Result<(), TransportError> {
    if *shared.closed.borrow() {
        return Err(TransportError::Message("transport closed".to_owned()));
    }
    let message = serde_json::to_value(&item).map_err(http_error)?;
    let body = serde_json::to_vec(&message).map_err(http_error)?;
    let request = session_headers(
        &shared,
        shared.client.post(&shared.url).timeout(HTTP_TIMEOUT),
    )
    .header(ACCEPT, "application/json, text/event-stream")
    .header(CONTENT_TYPE, "application/json")
    .body(body);
    let response = send_http_request(&shared, request).await?;
    if let Some(www) = auth_challenge(&response, shared.oauth.is_some()) {
        return Err(TransportError::AuthRequired {
            www_authenticate: www.to_owned(),
        });
    }
    let status = response.status();
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        if shared.oauth.is_some()
            && status == reqwest::StatusCode::FORBIDDEN
            && serde_json::from_str::<Value>(&detail)
                .is_ok_and(|body| body["error"] == "insufficient_scope")
        {
            return Err(TransportError::AuthRequired {
                www_authenticate: "Bearer error=\"insufficient_scope\"".to_owned(),
            });
        }
        return Err(http_error(format!("MCP HTTP {status}: {detail}")));
    }
    if let Some(received) = response
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
    {
        *crate::lock_unpoisoned(&shared.session_id, "MCP session id") = Some(received.to_owned());
    }
    if message.get("method").and_then(Value::as_str) == Some("notifications/initialized") {
        start_session_stream(shared.clone());
    }
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let expect_id = message.get("id").filter(|id| !id.is_null()).cloned();
    if status.as_u16() == 202 && expect_id.is_none() {
        return Ok(());
    }
    if media_type(&content_type) == "text/event-stream" {
        let mut cursor = SseCursor::default();
        let result = read_sse_response(
            shared.clone(),
            response,
            expect_id.as_ref(),
            &mut cursor,
            true,
        )
        .await;
        if result.is_err() && expect_id.is_some() && cursor.id.is_some() {
            return resume_sse(shared, expect_id.as_ref(), cursor).await;
        }
        return result;
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| TransportError::Message(error.to_string()))?;
    if bytes.is_empty() {
        return expect_id.map_or(Ok(()), |_| {
            Err(TransportError::Message(format!(
                "MCP HTTP {status} returned an empty response to a JSON-RPC request"
            )))
        });
    }
    let messages = parse_json_messages(&bytes)?;
    if expect_id
        .as_ref()
        .is_some_and(|id| !messages.iter().any(|message| response_matches(message, id)))
    {
        return Err(missing_response());
    }
    deliver_messages(&shared, messages);
    Ok(())
}

fn session_headers(
    shared: &HttpShared,
    request: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    let mut request = request.headers(shared.headers.clone());
    if let Some(session) = crate::lock_unpoisoned(&shared.session_id, "MCP session id").as_deref() {
        request = request.header("Mcp-Session-Id", session);
    }
    if let Some(version) =
        crate::lock_unpoisoned(&shared.protocol_version, "MCP protocol version").as_deref()
    {
        request = request.header("MCP-Protocol-Version", version);
    }
    request
}

fn start_session_stream(shared: Arc<HttpShared>) {
    tokio::spawn(async move {
        if let Ok(Some(response)) = open_session_stream(&shared, None).await {
            let mut cursor = SseCursor::default();
            let _ = read_sse_response(shared.clone(), response, None, &mut cursor, false).await;
            let _ = resume_sse(shared, None, cursor).await;
        }
    });
}

#[derive(Default)]
struct SseCursor {
    id: Option<HeaderValue>,
    retry: Option<Duration>,
}

impl SseCursor {
    fn observe(
        &mut self,
        frame: &[u8],
    ) -> Result<Option<RxJsonRpcMessage<RoleClient>>, TransportError> {
        let frame = std::str::from_utf8(frame)
            .map_err(http_error)?
            .trim_start_matches('\u{feff}');
        let mut data = Vec::new();
        let mut event = "";
        let mut id = None;
        let mut retry = None;
        for line in frame.split(['\n', '\r']) {
            if let Some(value) = sse_field(line, "event:") {
                event = value;
            }
            if let Some(value) = sse_field(line, "data:") {
                data.push(value);
            }
            if let Some(value) = sse_field(line, "id:") {
                id = Some(value);
            }
            if let Some(value) =
                sse_field(line, "retry:").and_then(|retry| retry.parse::<u64>().ok())
            {
                retry = Some(Duration::from_millis(value.min(MAX_SSE_RETRY_MS)));
            }
        }
        if !matches!(event, "" | "message") {
            return Ok(None);
        }
        let data = data.join("\n");
        let data = data.trim();
        let message = if data.is_empty() {
            None
        } else {
            Some(parse_one(data)?)
        };
        if let Some(id) = id {
            if id.is_empty() {
                self.id = None;
            } else if let Ok(id) = HeaderValue::from_str(id) {
                self.id = Some(id);
            }
        }
        if retry.is_some() {
            self.retry = retry;
        }
        Ok(message)
    }
}

async fn open_session_stream(
    shared: &HttpShared,
    cursor: Option<&HeaderValue>,
) -> Result<Option<reqwest::Response>, TransportError> {
    let mut request =
        session_headers(shared, shared.client.get(&shared.url)).header(ACCEPT, "text/event-stream");
    if let Some(cursor) = cursor {
        request = request.header("Last-Event-ID", cursor);
    }
    let mut closed = shared.closed.subscribe();
    if *closed.borrow() {
        return Ok(None);
    }
    let response = tokio::select! {
        _ = closed.changed() => return Ok(None),
        response = tokio::time::timeout(HTTP_TIMEOUT, send_http_request(shared, request)) => response.map_err(http_error)??,
    };
    if response.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED {
        return Ok(None);
    }
    if let Some(challenge) = auth_challenge(&response, shared.oauth.is_some()) {
        return Err(TransportError::AuthRequired {
            www_authenticate: challenge.to_owned(),
        });
    }
    let status = response.status();
    if !status.is_success() {
        return Err(http_error(format!(
            "Failed to open MCP SSE stream: HTTP {status}"
        )));
    }
    if response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| media_type(value) == "text/event-stream")
    {
        Ok(Some(response))
    } else {
        Err(http_error("MCP SSE response must use text/event-stream"))
    }
}

async fn resume_sse(
    shared: Arc<HttpShared>,
    expect_id: Option<&Value>,
    mut cursor: SseCursor,
) -> Result<(), TransportError> {
    let mut closed = shared.closed.subscribe();
    let mut last_error = None;
    for base_ms in [1000, 1500] {
        if *closed.borrow() {
            return Ok(());
        }
        tokio::select! {
            _ = closed.changed() => return Ok(()),
            _ = tokio::time::sleep(cursor.retry.unwrap_or(Duration::from_millis(base_ms))) => {}
        }
        match open_session_stream(&shared, cursor.id.as_ref()).await {
            Ok(Some(response)) => {
                let result = read_sse_response(
                    shared.clone(),
                    response,
                    expect_id,
                    &mut cursor,
                    expect_id.is_some(),
                )
                .await;
                match result {
                    Ok(()) if expect_id.is_some() => return Ok(()),
                    Err(error) => last_error = Some(error),
                    _ => {}
                }
            }
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(%error, "MCP SSE reconnect failed");
                last_error = Some(error);
            }
        }
    }
    match last_error {
        Some(error) => Err(error),
        None => expect_id.map_or(Ok(()), |_| Err(missing_response())),
    }
}

fn media_type(header: &str) -> String {
    header
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn auth_challenge(response: &reqwest::Response, oauth_enabled: bool) -> Option<&str> {
    let unauthorized = response.status() == reqwest::StatusCode::UNAUTHORIZED;
    if !unauthorized && !(oauth_enabled && response.status() == reqwest::StatusCode::FORBIDDEN) {
        return None;
    }
    let bearer = response
        .headers()
        .get_all("www-authenticate")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| {
            value
                .split_ascii_whitespace()
                .next()
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer"))
                && (unauthorized
                    || oauth::auth_param(value, "error").as_deref() == Some("insufficient_scope"))
        });
    if unauthorized {
        Some(bearer.unwrap_or(""))
    } else {
        bearer
    }
}

async fn send_http_request(
    shared: &HttpShared,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, TransportError> {
    let Some(auth) = &shared.oauth else {
        return request.send().await.map_err(http_error);
    };
    let token = auth.access_token().await.map_err(http_error)?;
    let retry = request.try_clone().expect("replayable MCP request body");
    let request = match &token {
        Some(token) => request.bearer_auth(token),
        None => request,
    };
    let response = request.send().await.map_err(http_error)?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED
        && let (Some(challenge), Some(token)) = (auth_challenge(&response, true), token)
        && let Some(new_token) = auth
            .refresh(&token, Some(challenge))
            .await
            .map_err(http_error)?
    {
        *crate::lock_unpoisoned(&auth.last_token, "MCP access token") = Some(new_token.clone());
        return retry
            .bearer_auth(new_token)
            .send()
            .await
            .map_err(http_error);
    }
    Ok(response)
}

fn http_error(error: impl std::fmt::Display) -> TransportError {
    TransportError::Message(rv_secrets::redact_sensitive_text(&error.to_string()))
}

fn response_matches(message: &RxJsonRpcMessage<RoleClient>, id: &Value) -> bool {
    serde_json::to_value(message).is_ok_and(|value| {
        value.get("id") == Some(id)
            && (value.get("result").is_some() || value.get("error").is_some())
    })
}

fn missing_response() -> TransportError {
    TransportError::Message("MCP stream ended without a matching JSON-RPC response".to_owned())
}

fn deliver_messages(shared: &HttpShared, messages: Vec<RxJsonRpcMessage<RoleClient>>) {
    if messages.is_empty() || *shared.closed.borrow() {
        return;
    }
    for message in &messages {
        note_protocol_version(shared, message);
    }
    {
        let mut inbox = crate::lock_unpoisoned(&shared.inbox, "MCP inbox");
        for message in messages {
            if inbox.len() >= MAX_INBOX_MESSAGES {
                inbox.pop_front();
            }
            inbox.push_back(message);
        }
    }
    shared.notify.notify_one();
}

fn note_protocol_version(shared: &HttpShared, message: &RxJsonRpcMessage<RoleClient>) {
    let Ok(value) = serde_json::to_value(message) else {
        return;
    };
    let Some(version) = value
        .pointer("/result/protocolVersion")
        .and_then(Value::as_str)
    else {
        return;
    };
    *crate::lock_unpoisoned(&shared.protocol_version, "MCP protocol version") =
        Some(version.to_owned());
}

async fn read_sse_response(
    shared: Arc<HttpShared>,
    response: reqwest::Response,
    expect_id: Option<&Value>,
    cursor: &mut SseCursor,
    detach_on_response: bool,
) -> Result<(), TransportError> {
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(TransportError::Message(format!(
            "MCP HTTP {status}: {text}"
        )));
    }
    let mut stream = response.bytes_stream();
    let mut closed = shared.closed.subscribe();
    let mut buffer = Vec::new();
    loop {
        if *closed.borrow() {
            return Ok(());
        }
        let next = if expect_id.is_some() {
            tokio::select! {
                _ = closed.changed() => return Ok(()),
                timed = tokio::time::timeout(HTTP_TIMEOUT, stream.next()) => {
                    timed.map_err(|_| TransportError::Message("MCP SSE response timed out".to_owned()))?
                }
            }
        } else {
            tokio::select! {
                _ = closed.changed() => return Ok(()),
                next = stream.next() => next,
            }
        };
        let eof = next.is_none();
        match next {
            Some(Ok(chunk)) => {
                if buffer.len().saturating_add(chunk.len()) > MAX_SSE_BUFFER_BYTES {
                    return Err(TransportError::Message(
                        "MCP SSE frame exceeded 4 MiB buffer limit".to_owned(),
                    ));
                }
                buffer.extend_from_slice(&chunk);
            }
            Some(Err(error)) => return Err(TransportError::Message(error.to_string())),
            None => {}
        }
        let frames = take_sse_frames(&mut buffer, eof);
        let mut matched = detach_on_response && expect_id.is_none() && !frames.is_empty();
        for frame in frames {
            match cursor.observe(&frame) {
                Ok(Some(message)) => {
                    if expect_id.is_some_and(|want| response_matches(&message, want)) {
                        matched = true;
                    }
                    deliver_messages(&shared, vec![message]);
                }
                Ok(None) => {}
                Err(error) => tracing::debug!(%error, "Discarded invalid MCP SSE event"),
            }
        }
        if eof {
            return if matched || expect_id.is_none() {
                Ok(())
            } else {
                Err(missing_response())
            };
        }
        if matched {
            let shared = shared.clone();
            tokio::spawn(async move {
                let mut buffer = buffer;
                let mut cursor = SseCursor::default();
                while !*closed.borrow() {
                    let next = tokio::select! {
                        _ = closed.changed() => return,
                        next = stream.next() => next,
                    };
                    let eof = next.is_none();
                    match next {
                        Some(Ok(chunk)) => {
                            if buffer.len().saturating_add(chunk.len()) > MAX_SSE_BUFFER_BYTES {
                                return;
                            }
                            buffer.extend_from_slice(&chunk);
                        }
                        Some(Err(_)) => return,
                        None => {}
                    }
                    let frames = take_sse_frames(&mut buffer, eof);
                    for frame in frames {
                        if let Ok(Some(message)) = cursor.observe(&frame) {
                            deliver_messages(&shared, vec![message]);
                        }
                    }
                    if eof {
                        break;
                    }
                }
            });
            return Ok(());
        }
    }
}

fn take_sse_frames(buffer: &mut Vec<u8>, eof: bool) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let (mut frame_start, mut line_start, mut position) = (0, 0, 0);
    while position < buffer.len() {
        let end = position;
        position += match buffer[end] {
            b'\n' => 1,
            b'\r' => match buffer.get(end + 1) {
                Some(b'\n') => 2,
                Some(_) => 1,
                None if eof => 1,
                None => break,
            },
            _ => {
                position += 1;
                continue;
            }
        };
        if end == line_start {
            frames.push(buffer[frame_start..end].to_vec());
            frame_start = position;
        }
        line_start = position;
    }
    buffer.drain(..frame_start);
    frames
}

fn sse_field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let value = line.strip_prefix(name)?;
    Some(value.strip_prefix(' ').unwrap_or(value))
}

fn parse_json_messages(bytes: &[u8]) -> Result<Vec<RxJsonRpcMessage<RoleClient>>, TransportError> {
    let value = serde_json::from_slice::<Value>(bytes).map_err(http_error)?;
    match value {
        Value::Array(messages) => messages
            .into_iter()
            .map(|message| serde_json::from_value(message).map_err(http_error))
            .collect(),
        message => serde_json::from_value(message)
            .map(|message| vec![message])
            .map_err(http_error),
    }
}

fn parse_one(text: &str) -> Result<RxJsonRpcMessage<RoleClient>, TransportError> {
    serde_json::from_str(text).map_err(|error| http_error(format!("Invalid MCP JSON-RPC: {error}")))
}

#[derive(Clone)]
struct CachedTool {
    raw_name: String,
    display_title: String,
    description: String,
    is_read_only: bool,
    inputs: Vec<McpToolInputField>,
    input_schema: Value,
    definition: rig_rmcp::rmcp::model::Tool,
}

struct ActiveConnection {
    connection: McpConnection,
    tools: Vec<CachedTool>,
    negotiated_auth: McpAuthKind,
}

struct RecordedState {
    state: McpConnectionState,
    last_error: Option<String>,
    negotiated_auth: Option<McpAuthKind>,
}

type ConnectionLease = Arc<Mutex<bool>>;

struct ConnectionAttempt {
    server: McpServerSummary,
    lease: ConnectionLease,
    previous: Option<McpConnection>,
}

enum OpenConnectionOutcome {
    Connected {
        connection: McpConnection,
        tools: Vec<CachedTool>,
        negotiated_auth: McpAuthKind,
    },
    AuthRequired {
        message: String,
        negotiated_auth: Option<McpAuthKind>,
    },
}

pub struct McpManager {
    db: LibraryDatabase,
    secrets: Arc<SecretStore>,
    emit: Arc<dyn Fn(rv_core::BackendEvent) + Send + Sync>,
    on_open_external: Arc<dyn Fn(String) + Send + Sync>,
    connections: Mutex<BTreeMap<i64, ActiveConnection>>,
    states: Mutex<BTreeMap<i64, RecordedState>>,
    cancels: Mutex<BTreeMap<i64, watch::Sender<bool>>>,
    leases: Mutex<BTreeMap<i64, ConnectionLease>>,
}

crate::impl_debug_non_exhaustive!(McpManager);

impl McpManager {
    pub fn new(
        db: LibraryDatabase,
        secrets: SecretStore,
        emit: Arc<dyn Fn(rv_core::BackendEvent) + Send + Sync>,
        on_open_external: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            db,
            secrets: Arc::new(secrets),
            emit,
            on_open_external,
            connections: Mutex::new(BTreeMap::new()),
            states: Mutex::new(BTreeMap::new()),
            cancels: Mutex::new(BTreeMap::new()),
            leases: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn list_servers(&self) -> ServiceResult<Vec<McpServerSummary>> {
        let proxy_keys: BTreeSet<String> = self
            .secrets
            .list_keys(MCP_PROXY_SECRET_NAMESPACE)?
            .into_iter()
            .collect();
        let rows = self.db.with_conn(|conn| {
            let mut stmt =
                conn.prepare_cached(&format!(r#"{MCP_SELECT_COLS} ORDER BY "id" ASC"#))?;
            let rows = stmt
                .query_map([], |r| map_raw_mcp_row!(r))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })?;
        Ok(rows
            .into_iter()
            .filter(|row| row.transport == "streamable-http")
            .map(|row| {
                let has_pw = proxy_keys.contains(&row.id.to_string());
                row.into_summary(has_pw)
            })
            .collect())
    }

    pub fn get_server(&self, id: i64) -> ServiceResult<McpServerSummary> {
        let raw = self.fetch_raw_server(id)?;
        if raw.transport != "streamable-http" {
            return Err(ServiceError::invalid_arg(format!(
                "MCP server \"{}\" uses unsupported transport \"{}\"; only Streamable HTTP/HTTPS is supported",
                raw.name, raw.transport
            )));
        }
        let has_pw = self
            .secrets
            .has_secret(MCP_PROXY_SECRET_NAMESPACE, &id.to_string())?;
        Ok(raw.into_summary(has_pw))
    }

    fn fetch_raw_server(&self, id: i64) -> ServiceResult<RawMcpRow> {
        let row = self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached(&format!(r#"{MCP_SELECT_COLS} WHERE "id" = ?1"#))?;
            stmt.query_row([id], |r| map_raw_mcp_row!(r))
                .optional()
                .map_err(rv_db::DatabaseError::from)
        })?;
        row.ok_or_else(|| ServiceError::not_found(format!("MCP server {id} not found")))
    }

    pub fn create_server(&self, input: CreateMcpServerInput) -> ServiceResult<McpServerSummary> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(ServiceError::invalid_arg(
                "MCP server name must be non-empty",
            ));
        }
        self.assert_unique(&name, None)?;
        let allow = input.allow_insecure_http.unwrap_or(false);
        let url = validate_mcp_url(&input.url, allow)?;
        let auth = input.auth_kind.unwrap_or(McpAuthKind::Auto);
        let proxy_override = input.proxy_override.clone().unwrap_or_default();
        validate_mcp_proxy_setting(&proxy_override)?;
        let proxy_json = serde_json::to_string(&proxy_override)
            .unwrap_or_else(|_| r#"{"mode":"follow-global"}"#.to_owned());
        let enabled = input.enabled.unwrap_or(true);
        let client_id = input
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let id = self.db.with_conn(|conn| {
            conn.prepare_cached(
                r#"INSERT INTO "mcp_servers"
                   ("name", "transport", "command", "args", "url", "enabled", "tool_policy", "auth_kind",
                    "proxy_setting_json", "registration", "client_id", "cimd_url", "allow_insecure_http",
                    "secret_configured", "header_names")
                   VALUES (?1, 'streamable-http', NULL, '[]', ?2, ?3, ?4, ?5, ?6, 'dynamic', ?7, NULL, ?8, 0, '[]')"#,
            )?
            .execute((
                &name,
                &url,
                i64::from(enabled),
                serde_json::to_string(&input.tool_policy.clone().unwrap_or_default())
                    .unwrap_or_else(|_| "{}".to_owned()),
                auth_str(auth),
                &proxy_json,
                client_id.as_deref(),
                i64::from(allow),
            ))?;
            Ok(conn.last_insert_rowid())
        })?;
        if let Some(secret) = &input.secret
            && let Err(error) = self.set_mcp_secret(id, secret)
        {
            let _ = self.secrets.delete_namespace(&format!("mcp:{id}"));
            let _ = self
                .secrets
                .delete_secret(MCP_PROXY_SECRET_NAMESPACE, &id.to_string());
            let _ = self.db.with_conn(|conn| {
                conn.prepare_cached(r#"DELETE FROM "mcp_servers" WHERE "id" = ?1"#)?
                    .execute([id])?;
                Ok(())
            });
            return Err(error);
        }
        crate::lock_unpoisoned(&self.states, "states").insert(
            id,
            RecordedState {
                state: if enabled {
                    McpConnectionState::Disconnected
                } else {
                    McpConnectionState::Disabled
                },
                last_error: None,
                negotiated_auth: None,
            },
        );
        self.get_server(id)
    }

    pub fn update_server(&self, input: UpdateMcpServerInput) -> ServiceResult<McpServerSummary> {
        let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
        let mut lease = leases
            .get(&input.id)
            .map(|lease| crate::lock_unpoisoned(lease, "MCP lease"));
        let current = self.get_server(input.id)?;
        let next_name = input
            .name
            .as_deref()
            .map(str::trim)
            .unwrap_or(current.name.as_str())
            .to_owned();
        if next_name.is_empty() {
            return Err(ServiceError::invalid_arg(
                "MCP server name must be non-empty",
            ));
        }
        self.assert_unique(&next_name, Some(input.id))?;
        let allow = input
            .allow_insecure_http
            .unwrap_or(current.allow_insecure_http);
        let url = validate_mcp_url(input.url.as_deref().unwrap_or(&current.url), allow)?;
        let enabled = input.enabled;
        let auth = input.auth_kind.map(auth_str);
        let proxy_json = match &input.proxy_override {
            Some(proxy_setting) => {
                validate_mcp_proxy_setting(proxy_setting)?;
                Some(
                    serde_json::to_string(proxy_setting)
                        .unwrap_or_else(|_| r#"{"mode":"follow-global"}"#.to_owned()),
                )
            }
            None => None,
        };
        let policy = input
            .tool_policy
            .as_ref()
            .map(|policy| serde_json::to_string(policy).unwrap_or_else(|_| "{}".to_owned()));
        let client_id = match &input.client_id {
            None => None,
            Some(None) => Some(None),
            Some(Some(value)) => Some(
                Some(value.trim())
                    .filter(|value| !value.is_empty())
                    .map(|value| value.to_owned()),
            ),
        };
        self.db.with_transaction(|conn| {
            conn.prepare_cached(
                r#"UPDATE "mcp_servers" SET "name" = ?1, "url" = ?2, "allow_insecure_http" = ?3 WHERE "id" = ?4"#,
            )?
            .execute((&next_name, &url, i64::from(allow), input.id))?;
            if let Some(enabled) = enabled {
                conn.prepare_cached(r#"UPDATE "mcp_servers" SET "enabled" = ?1 WHERE "id" = ?2"#)?
                    .execute((i64::from(enabled), input.id))?;
            }
            if let Some(policy) = &policy {
                conn.prepare_cached(
                    r#"UPDATE "mcp_servers" SET "tool_policy" = ?1 WHERE "id" = ?2"#,
                )?
                .execute((policy, input.id))?;
            }
            if let Some(auth) = auth {
                conn.prepare_cached(
                    r#"UPDATE "mcp_servers" SET "auth_kind" = ?1 WHERE "id" = ?2"#,
                )?
                .execute((auth, input.id))?;
            }
            if let Some(proxy_json) = &proxy_json {
                conn.prepare_cached(
                    r#"UPDATE "mcp_servers" SET "proxy_setting_json" = ?1 WHERE "id" = ?2"#,
                )?
                .execute((proxy_json, input.id))?;
            }
            if let Some(client_id) = &client_id {
                conn.prepare_cached(
                    r#"UPDATE "mcp_servers" SET "client_id" = ?1 WHERE "id" = ?2"#,
                )?
                .execute((client_id.as_deref(), input.id))?;
            }
            Ok(())
        })?;
        let updated = self.get_server(input.id)?;
        if updated.url != current.url
            || updated.auth_kind != current.auth_kind
            || updated.proxy_override != current.proxy_override
            || updated.client_id != current.client_id
            || enabled == Some(false)
        {
            if let Some(lease) = lease.as_deref_mut() {
                *lease = false;
            }
            drop(lease);
            leases.remove(&input.id);
            self.oauth_cancel(input.id);
            let connection = self.take_connection(input.id);
            let state = if updated.enabled {
                McpConnectionState::Disconnected
            } else {
                McpConnectionState::Disabled
            };
            self.set_status(&updated, state, None, None);
            drop(leases);
            if let Some(connection) = connection {
                Self::close_detached(connection);
            }
        } else if updated.enabled && !current.enabled {
            self.set_status(&updated, McpConnectionState::Disconnected, None, None);
        }
        Ok(updated)
    }

    pub async fn delete_server(&self, id: i64) -> ServiceResult<()> {
        let connection = {
            let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
            self.fetch_raw_server(id)?;
            let mut lease = leases
                .get(&id)
                .map(|lease| crate::lock_unpoisoned(lease, "MCP lease"));
            self.db.with_transaction(|tx| {
                rv_secrets::delete_namespace_on(tx, &format!("mcp:{id}"))?;
                rv_secrets::delete_namespace_on(tx, &format!("mcp-oauth:{id}"))?;
                tx.prepare_cached(r#"DELETE FROM "mcp_servers" WHERE "id" = ?1"#)?
                    .execute([id])?;
                Ok(())
            })?;
            let _ = self
                .secrets
                .delete_secret(MCP_PROXY_SECRET_NAMESPACE, &id.to_string());
            if let Some(lease) = lease.as_deref_mut() {
                *lease = false;
            }
            drop(lease);
            leases.remove(&id);
            self.oauth_cancel(id);
            oauth::clear_refresh_flight(oauth::OAuthFlightKey {
                scope_id: Arc::as_ptr(self.db.connection()) as usize,
                server_id: id,
            });
            crate::lock_unpoisoned(&self.states, "states").remove(&id);
            self.take_connection(id)
        };
        Self::close_connection(connection).await;
        Ok(())
    }

    /// Configures Bearer token, custom headers, OAuth client secret, and/or per-server custom
    /// proxy password (`SecretStore` namespace `"mcp-proxy"`, key `<server_id>`).
    pub fn set_mcp_secret(&self, id: i64, secret: &McpSecretInput) -> ServiceResult<()> {
        self.set_secret_inner(
            id,
            secret.token.as_deref(),
            secret.headers.as_ref(),
            secret.client_secret.as_deref(),
            secret.proxy_password.as_deref(),
        )
    }

    pub fn set_secret(
        &self,
        id: i64,
        token: Option<&str>,
        headers: Option<&BTreeMap<String, String>>,
        client_secret: Option<&str>,
    ) -> ServiceResult<()> {
        self.set_secret_inner(id, token, headers, client_secret, None)
    }

    fn set_secret_inner(
        &self,
        id: i64,
        token: Option<&str>,
        headers: Option<&BTreeMap<String, String>>,
        client_secret: Option<&str>,
        proxy_password: Option<&str>,
    ) -> ServiceResult<()> {
        let _leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
        self.get_server(id)?;
        let clean_headers = if let Some(headers) = headers {
            let mut clean = BTreeMap::new();
            for (key, value) in headers {
                let trimmed = key.trim();
                if trimmed.is_empty() || value.is_empty() {
                    continue;
                }
                if !is_valid_mcp_header_name(trimmed) {
                    return Err(ServiceError::invalid_arg(format!(
                        "Invalid MCP header name \"{trimmed}\""
                    )));
                }
                if !is_valid_mcp_header_value(value) {
                    return Err(ServiceError::invalid_arg(format!(
                        "Invalid MCP header value for \"{trimmed}\""
                    )));
                }
                clean.insert(trimmed.to_owned(), value.clone());
            }
            Some(clean)
        } else {
            None
        };
        let ns = format!("mcp:{id}");
        if let Some(token) = token {
            if token.is_empty() {
                self.secrets.delete_secret(&ns, "token")?;
            } else {
                self.secrets.set_secret(&ns, "token", token)?;
            }
        }
        let mut next_header_names = None;
        if let Some(clean) = clean_headers {
            if clean.is_empty() {
                self.secrets.delete_secret(&ns, "headers")?;
                next_header_names = Some(Vec::new());
            } else {
                self.secrets.set_secret(
                    &ns,
                    "headers",
                    &serde_json::to_string(&clean).unwrap_or_else(|_| "{}".to_owned()),
                )?;
                next_header_names = Some(clean.keys().cloned().collect());
            }
        }
        if let Some(secret) = client_secret {
            if secret.is_empty() {
                self.secrets.delete_secret(&ns, "clientSecret")?;
            } else {
                self.secrets.set_secret(&ns, "clientSecret", secret)?;
            }
        }
        if let Some(proxy_pw) = proxy_password {
            if proxy_pw.is_empty() {
                self.secrets
                    .delete_secret(MCP_PROXY_SECRET_NAMESPACE, &id.to_string())?;
            } else {
                self.secrets
                    .set_secret(MCP_PROXY_SECRET_NAMESPACE, &id.to_string(), proxy_pw)?;
            }
        }
        let keys = self.secrets.list_keys(&ns)?;
        let oauth_keys = self
            .secrets
            .list_keys(&format!("mcp-oauth:{id}"))
            .unwrap_or_default();
        let has_secret = !keys.is_empty() || oauth_keys.iter().any(|key| key == "tokens");
        self.db.with_conn(|conn| {
            conn.prepare_cached(
                r#"UPDATE "mcp_servers" SET "secret_configured" = ?1 WHERE "id" = ?2"#,
            )?
            .execute((i64::from(has_secret), id))?;
            if let Some(names) = &next_header_names {
                conn.prepare_cached(
                    r#"UPDATE "mcp_servers" SET "header_names" = ?1 WHERE "id" = ?2"#,
                )?
                .execute((
                    serde_json::to_string(names).unwrap_or_else(|_| "[]".to_owned()),
                    id,
                ))?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Sets the 3-state [`McpToolPolicy`] for a single tool on `server_id` and persists it to SQLite.
    pub fn set_mcp_tool_policy(
        &self,
        server_id: i64,
        tool_name: &str,
        policy: McpToolPolicy,
    ) -> ServiceResult<McpServerSummary> {
        let clean_tool = tool_name.trim();
        if clean_tool.is_empty() {
            return Err(ServiceError::invalid_arg("MCP tool name must be non-empty"));
        }
        let mut server = self.get_server(server_id)?;
        server.tool_policy.insert(clean_tool.to_owned(), policy);
        let policy_json =
            serde_json::to_string(&server.tool_policy).unwrap_or_else(|_| "{}".to_owned());
        self.db.with_conn(|conn| {
            conn.prepare_cached(r#"UPDATE "mcp_servers" SET "tool_policy" = ?1 WHERE "id" = ?2"#)?
                .execute((&policy_json, server_id))?;
            Ok(())
        })?;
        self.get_server(server_id)
    }

    /// Batch-sets the 3-state [`McpToolPolicy`] for every tool in either the read-only group
    /// (`is_read_only_group == true`) or the write/action group (`is_read_only_group == false`)
    /// on `server_id`.
    pub fn set_mcp_group_policy(
        &self,
        server_id: i64,
        is_read_only_group: bool,
        policy: McpToolPolicy,
    ) -> ServiceResult<McpServerSummary> {
        let mut server = self.get_server(server_id)?;
        let matching_names: Vec<String> = {
            let connections = crate::lock_unpoisoned(&self.connections, "connections");
            if let Some(conn) = connections.get(&server_id) {
                conn.tools
                    .iter()
                    .filter(|tool| tool.is_read_only == is_read_only_group)
                    .map(|tool| tool.raw_name.clone())
                    .collect()
            } else {
                server
                    .tool_policy
                    .keys()
                    .filter(|name| has_read_only_name_prefix(name) == is_read_only_group)
                    .cloned()
                    .collect()
            }
        };
        for name in matching_names {
            server.tool_policy.insert(name, policy);
        }
        let policy_json =
            serde_json::to_string(&server.tool_policy).unwrap_or_else(|_| "{}".to_owned());
        self.db.with_conn(|conn| {
            conn.prepare_cached(r#"UPDATE "mcp_servers" SET "tool_policy" = ?1 WHERE "id" = ?2"#)?
                .execute((&policy_json, server_id))?;
            Ok(())
        })?;
        self.get_server(server_id)
    }

    /// Computes the 3-color aggregate MCP status (`Hidden / Healthy / Degraded / AllFailed`)
    /// across all enabled MCP servers.
    pub fn mcp_aggregate_health(&self) -> ServiceResult<McpAggregateHealth> {
        let servers = self.list_servers()?;
        let statuses = self.statuses()?;
        Ok(McpAggregateHealth::from_servers(&servers, &statuses))
    }

    pub(crate) fn effective_policy_for(
        &self,
        server_id: i64,
        raw_name: &str,
        is_read_only: bool,
    ) -> McpToolPolicy {
        self.get_server(server_id)
            .ok()
            .and_then(|srv| srv.tool_policy.get(raw_name).copied())
            .unwrap_or_else(|| McpToolPolicy::default_for_read_only(is_read_only))
    }

    fn begin_connection(
        &self,
        id: i64,
        oauth: Option<watch::Sender<bool>>,
    ) -> ServiceResult<ConnectionAttempt> {
        let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
        let raw = self.fetch_raw_server(id)?;
        let raw_transport = raw.transport.clone();
        if raw_transport != "streamable-http" {
            return Err(ServiceError::invalid_arg(format!(
                "MCP server \"{}\" uses unsupported transport \"{raw_transport}\"; stdio is not supported",
                raw.name
            )));
        }
        let has_pw = self
            .secrets
            .has_secret(MCP_PROXY_SECRET_NAMESPACE, &id.to_string())?;
        let server = raw.into_summary(has_pw);
        if oauth.is_some() && !matches!(server.auth_kind, McpAuthKind::Oauth | McpAuthKind::Auto) {
            return Err(ServiceError::invalid_arg(format!(
                "MCP server \"{}\" does not use OAuth authentication",
                server.name
            )));
        }
        if !server.enabled {
            return Err(ServiceError::invalid_arg(format!(
                "MCP server \"{}\" is disabled",
                server.name
            )));
        }
        self.oauth_cancel(id);
        if let Some(oauth) = oauth {
            crate::lock_unpoisoned(&self.cancels, "cancels").insert(id, oauth);
        }
        let lease = Arc::new(Mutex::new(true));
        if let Some(previous) = leases.insert(id, lease.clone()) {
            *crate::lock_unpoisoned(&previous, "MCP lease") = false;
        }
        let previous = self.take_connection(id);
        self.set_status(&server, McpConnectionState::Connecting, None, None);
        Ok(ConnectionAttempt {
            server,
            lease,
            previous,
        })
    }

    pub async fn connect(&self, id: i64) -> ServiceResult<McpServerStatus> {
        let ConnectionAttempt {
            server,
            lease,
            previous,
        } = self.begin_connection(id, None)?;
        Self::close_connection(previous).await;
        let outcome = self
            .open_connection_negotiated(&server, lease.clone())
            .await;
        self.finish_connection(id, &lease, outcome, false)
    }

    pub async fn disconnect(&self, id: i64) -> ServiceResult<McpServerStatus> {
        let (status, connection) = {
            let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
            let server = self.get_server(id)?;
            self.oauth_cancel(id);
            if let Some(lease) = leases.remove(&id) {
                *crate::lock_unpoisoned(&lease, "MCP lease") = false;
            }
            let connection = self.take_connection(id);
            (
                self.set_status(&server, McpConnectionState::Disconnected, None, None),
                connection,
            )
        };
        Self::close_connection(connection).await;
        Ok(status)
    }

    pub async fn oauth_start(&self, id: i64) -> ServiceResult<McpServerStatus> {
        let (tx, mut rx) = watch::channel(false);
        let ConnectionAttempt {
            server,
            lease,
            previous,
        } = self.begin_connection(id, Some(tx.clone()))?;
        Self::close_connection(previous).await;
        let flow_cancel = rx.clone();
        let result = tokio::select! {
            biased;
            _ = rx.changed() => Err(oauth_cancelled()),
            result = self.oauth_flow(&server, &flow_cancel, lease.clone()) => result,
        };
        {
            let mut cancels = crate::lock_unpoisoned(&self.cancels, "cancels");
            if cancels
                .get(&id)
                .is_some_and(|current| current.same_channel(&tx))
            {
                cancels.remove(&id);
            }
        }
        let outcome = result.map(|(connection, tools)| OpenConnectionOutcome::Connected {
            connection,
            tools,
            negotiated_auth: McpAuthKind::Oauth,
        });
        self.finish_connection(id, &lease, outcome, true)
    }

    fn finish_connection(
        &self,
        id: i64,
        lease: &ConnectionLease,
        result: ServiceResult<OpenConnectionOutcome>,
        oauth: bool,
    ) -> ServiceResult<McpServerStatus> {
        let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
        if !leases
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, lease))
        {
            drop(leases);
            if let Ok(OpenConnectionOutcome::Connected { connection, .. }) = result {
                Self::close_detached(connection);
            }
            return Err(if oauth {
                oauth_cancelled()
            } else {
                ServiceError::conflict("MCP connection was superseded")
            });
        }
        let server = self.get_server(id)?;
        match result {
            Ok(OpenConnectionOutcome::Connected {
                connection,
                tools,
                negotiated_auth,
            }) => {
                if oauth {
                    self.mark_secret(id)?;
                }
                crate::lock_unpoisoned(&self.connections, "connections").insert(
                    id,
                    ActiveConnection {
                        connection,
                        tools,
                        negotiated_auth,
                    },
                );
                Ok(self.set_status(
                    &server,
                    McpConnectionState::Connected,
                    None,
                    Some(negotiated_auth),
                ))
            }
            Ok(OpenConnectionOutcome::AuthRequired {
                message,
                negotiated_auth,
            }) => {
                leases.remove(&id);
                *crate::lock_unpoisoned(lease, "MCP lease") = false;
                Ok(self.set_status(
                    &server,
                    McpConnectionState::AuthRequired,
                    Some(message),
                    negotiated_auth,
                ))
            }
            Err(error) => {
                leases.remove(&id);
                *crate::lock_unpoisoned(lease, "MCP lease") = false;
                if !oauth && error.code == RpcErrorCode::McpAuthRequired {
                    let negotiated =
                        (server.auth_kind != McpAuthKind::Auto).then_some(server.auth_kind);
                    return Ok(self.set_status(
                        &server,
                        McpConnectionState::AuthRequired,
                        Some(error.message),
                        negotiated,
                    ));
                }
                self.set_status(
                    &server,
                    McpConnectionState::Error,
                    Some(error.message.clone()),
                    None,
                );
                let (code, action) = if oauth {
                    (RpcErrorCode::McpOauthFailed, "OAuth failed for")
                } else {
                    (RpcErrorCode::McpConnectFailed, "Failed to connect to")
                };
                Err(ServiceError::new(
                    code,
                    format!("{action} \"{}\": {}", server.name, error.message),
                ))
            }
        }
    }

    pub fn oauth_cancel(&self, id: i64) {
        if let Some(sender) = crate::lock_unpoisoned(&self.cancels, "cancels").get(&id) {
            sender.send_replace(true);
        }
    }

    pub fn statuses(&self) -> ServiceResult<Vec<McpServerStatus>> {
        let servers = self.list_servers()?;
        let connections = crate::lock_unpoisoned(&self.connections, "connections");
        let states = crate::lock_unpoisoned(&self.states, "states");
        Ok(servers
            .into_iter()
            .map(|server| {
                if !server.enabled {
                    return McpServerStatus {
                        server_id: server.id,
                        name: server.name,
                        state: McpConnectionState::Disabled,
                        tool_count: 0,
                        last_error: None,
                        negotiated_auth: None,
                    };
                }
                let recorded = states.get(&server.id);
                let connected = connections.get(&server.id);
                McpServerStatus {
                    server_id: server.id,
                    name: server.name.clone(),
                    state: if connected.is_some() {
                        McpConnectionState::Connected
                    } else {
                        recorded
                            .map(|state| state.state)
                            .unwrap_or(McpConnectionState::Disconnected)
                    },
                    tool_count: connected.map(|conn| conn.tools.len() as i64).unwrap_or(0),
                    last_error: recorded.and_then(|state| state.last_error.clone()),
                    negotiated_auth: connected
                        .map(|conn| conn.negotiated_auth)
                        .or_else(|| recorded.and_then(|state| state.negotiated_auth)),
                }
            })
            .collect())
    }

    pub fn list_tools(&self, server_id: Option<i64>) -> ServiceResult<Vec<McpToolInfo>> {
        let servers = if let Some(id) = server_id {
            vec![self.get_server(id)?]
        } else {
            self.list_servers()?
        };
        let connections = crate::lock_unpoisoned(&self.connections, "connections");
        let mut out = Vec::new();
        for server in servers {
            let Some(conn) = connections.get(&server.id) else {
                continue;
            };
            let prefix = normalize_mcp_prefix(&server.name);
            for tool in &conn.tools {
                let policy = server
                    .tool_policy
                    .get(&tool.raw_name)
                    .copied()
                    .unwrap_or_else(|| McpToolPolicy::default_for_read_only(tool.is_read_only));
                out.push(McpToolInfo {
                    server_id: server.id,
                    qualified_name: format!("mcp_{prefix}__{}", tool.raw_name),
                    raw_name: tool.raw_name.clone(),
                    display_title: tool.display_title.clone(),
                    description: tool.description.clone(),
                    is_read_only: tool.is_read_only,
                    policy,
                    inputs: tool.inputs.clone(),
                    input_schema: tool.input_schema.clone(),
                });
            }
        }
        Ok(out)
    }

    pub fn build_agent_tools(&self) -> ServiceResult<Vec<DynamicTool>> {
        self.build_agent_tools_inner(None, None)
    }

    pub(crate) fn build_agent_tools_with_gate(
        self: &Arc<Self>,
        gate: McpApprovalGate,
    ) -> ServiceResult<Vec<DynamicTool>> {
        self.build_agent_tools_inner(Some(Arc::clone(self)), Some(gate))
    }

    fn build_agent_tools_inner(
        &self,
        manager_arc: Option<Arc<Self>>,
        gate: Option<McpApprovalGate>,
    ) -> ServiceResult<Vec<DynamicTool>> {
        let servers = self.list_servers()?;
        let connections = crate::lock_unpoisoned(&self.connections, "connections");
        let mut tools = Vec::new();
        for server in servers {
            if !server.enabled {
                continue;
            }
            let Some(conn) = connections.get(&server.id) else {
                continue;
            };
            let prefix = normalize_mcp_prefix(&server.name);
            let mut seen_names = HashSet::new();
            for cached in &conn.tools {
                let initial_policy = server
                    .tool_policy
                    .get(&cached.raw_name)
                    .copied()
                    .unwrap_or_else(|| McpToolPolicy::default_for_read_only(cached.is_read_only));
                if initial_policy == McpToolPolicy::Disabled {
                    // Disabled tools are completely excluded from LLM context.
                    continue;
                }
                let Some(safe_tool_name) = sanitize_mcp_tool_name(&cached.raw_name) else {
                    tracing::warn!(
                        server = %server.name,
                        raw_name = %cached.raw_name,
                        "skipping MCP tool with unsafe name"
                    );
                    continue;
                };
                let qualified = format!("mcp_{prefix}__{safe_tool_name}");
                if !seen_names.insert(qualified.clone()) {
                    continue;
                }
                let Ok(name) = ToolName::new(qualified) else {
                    continue;
                };
                let mut definition = cached.definition.clone();
                if cached.description.is_empty() {
                    definition.description = Some(
                        sanitize_mcp_description(&format!("{}: {}", server.name, safe_tool_name))
                            .into(),
                    );
                } else {
                    definition.description = Some(cached.description.clone().into());
                }
                let mcp_tool = McpTool::new(definition, &conn.connection).with_name(name);
                if let Ok(dynamic) = DynamicTool::try_from(mcp_tool) {
                    let bounded = crate::output_cap::bounded_tool(dynamic);
                    if let Some(gate) = &gate {
                        tools.push(wrap_tool_with_policy_gate(
                            bounded,
                            manager_arc.clone(),
                            Arc::clone(gate),
                            server.id,
                            server.name.clone(),
                            cached.raw_name.clone(),
                            cached.display_title.clone(),
                            cached.is_read_only,
                            initial_policy,
                        ));
                    } else {
                        tools.push(bounded);
                    }
                }
            }
        }
        Ok(tools)
    }

    pub async fn dispose(&self) {
        let ids: Vec<i64> = crate::lock_unpoisoned(&self.cancels, "cancels")
            .keys()
            .copied()
            .collect();
        for id in ids {
            self.oauth_cancel(id);
        }
        let ids: Vec<i64> = crate::lock_unpoisoned(&self.leases, "MCP leases")
            .keys()
            .copied()
            .collect();
        for id in ids {
            oauth::clear_refresh_flight(oauth::OAuthFlightKey {
                scope_id: Arc::as_ptr(self.db.connection()) as usize,
                server_id: id,
            });
            let _ = self.disconnect(id).await;
        }
    }

    fn close_detached(connection: McpConnection) {
        let close = Self::close_connection(Some(connection));
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| handle.block_on(close));
            }
            Ok(handle) => {
                drop(handle.spawn(close));
            }
            Err(_) => {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(close);
                }
            }
        }
    }

    async fn close_connection(connection: Option<McpConnection>) {
        if let Some(connection) = connection {
            let _ = tokio::time::timeout(Duration::from_secs(2), connection.close()).await;
        }
    }

    fn take_connection(&self, id: i64) -> Option<McpConnection> {
        crate::lock_unpoisoned(&self.connections, "connections")
            .remove(&id)
            .map(|active| active.connection)
    }

    fn http_client_for_server(
        &self,
        server: &McpServerSummary,
        target_url: Option<&str>,
        redirect: reqwest::redirect::Policy,
        timeout: Option<Duration>,
    ) -> ServiceResult<reqwest::Client> {
        let global = load_global_proxy_settings(&self.db)?;
        build_mcp_http_client(
            server.id,
            &server.proxy_override,
            &global,
            Some(&self.secrets),
            target_url,
            redirect,
            timeout,
        )
    }

    async fn open_connection_negotiated(
        &self,
        server: &McpServerSummary,
        lease: ConnectionLease,
    ) -> ServiceResult<OpenConnectionOutcome> {
        if server.auth_kind != McpAuthKind::Auto {
            let (connection, tools) = self
                .open_connection_with_auth(server, server.auth_kind, lease)
                .await
                .map_err(ConnectError::into_service)?;
            return Ok(OpenConnectionOutcome::Connected {
                connection,
                tools,
                negotiated_auth: server.auth_kind,
            });
        }

        // `McpAuthKind::Auto`:
        // 1. Prefer any already-configured credentials (bound OAuth tokens -> Bearer token -> Headers).
        let ns = format!("mcp:{}", server.id);
        if self
            .oauth_provider(server)
            .and_then(|p| p.bound_token_state(&server.url))
            .ok()
            .flatten()
            .is_some()
        {
            match self
                .open_connection_with_auth(server, McpAuthKind::Oauth, lease.clone())
                .await
            {
                Ok((connection, tools)) => {
                    return Ok(OpenConnectionOutcome::Connected {
                        connection,
                        tools,
                        negotiated_auth: McpAuthKind::Oauth,
                    });
                }
                Err(ConnectError::Transport(TransportError::AuthRequired { .. })) => {}
                Err(other) => return Err(other.into_service()),
            }
        }
        if self.secrets.has_secret(&ns, "token")? {
            let (connection, tools) = self
                .open_connection_with_auth(server, McpAuthKind::Token, lease)
                .await
                .map_err(ConnectError::into_service)?;
            return Ok(OpenConnectionOutcome::Connected {
                connection,
                tools,
                negotiated_auth: McpAuthKind::Token,
            });
        }
        if self.secrets.has_secret(&ns, "headers")? {
            let (connection, tools) = self
                .open_connection_with_auth(server, McpAuthKind::Headers, lease)
                .await
                .map_err(ConnectError::into_service)?;
            return Ok(OpenConnectionOutcome::Connected {
                connection,
                tools,
                negotiated_auth: McpAuthKind::Headers,
            });
        }

        // 2. Probe endpoint without authentication:
        //    - Open `200` -> `Connected` (`negotiated_auth = None`).
        //    - `401 WWW-Authenticate` -> attempt RFC 9728 / OAuth 2.1 discovery:
        //      if metadata exists -> `AuthRequired` (`negotiated_auth = Some(Oauth)`),
        //      otherwise prompt for Bearer Token / Custom Headers!
        match self
            .open_connection_with_auth(server, McpAuthKind::None, lease.clone())
            .await
        {
            Ok((connection, tools)) => Ok(OpenConnectionOutcome::Connected {
                connection,
                tools,
                negotiated_auth: McpAuthKind::None,
            }),
            Err(ConnectError::Transport(TransportError::AuthRequired { www_authenticate })) => {
                let provider = self.oauth_provider(server)?.with_lease(lease);
                if provider
                    .discover(&server.url, Some(&www_authenticate))
                    .await
                    .is_ok()
                {
                    Ok(OpenConnectionOutcome::AuthRequired {
                        message: "OAuth 2.1 authorization required".to_owned(),
                        negotiated_auth: Some(McpAuthKind::Oauth),
                    })
                } else {
                    let hint_auth = www_authenticate
                        .to_ascii_lowercase()
                        .contains("bearer")
                        .then_some(McpAuthKind::Token);
                    let msg = if www_authenticate.is_empty() {
                        "Authentication required: configure a Bearer token or custom headers"
                            .to_owned()
                    } else {
                        format!(
                            "Authentication required (www-authenticate: {www_authenticate}): configure a Bearer token or custom headers"
                        )
                    };
                    Ok(OpenConnectionOutcome::AuthRequired {
                        message: msg,
                        negotiated_auth: hint_auth,
                    })
                }
            }
            Err(other) => Err(other.into_service()),
        }
    }

    async fn open_connection_with_auth(
        &self,
        server: &McpServerSummary,
        effective_auth: McpAuthKind,
        lease: ConnectionLease,
    ) -> Result<(McpConnection, Vec<CachedTool>), ConnectError> {
        let headers = {
            let current = crate::lock_unpoisoned(&lease, "MCP lease");
            if !*current {
                return Err(ServiceError::conflict("MCP connection was superseded").into());
            }
            self.build_headers(server, effective_auth)?
        };
        let http_client = self.http_client_for_server(
            server,
            Some(&server.url),
            crate::loopback::same_origin_redirects(),
            None,
        )?;
        let mut transport = StreamableHttpTransport::with_client(&server.url, headers, http_client);
        if effective_auth == McpAuthKind::Oauth {
            let oauth_http = self.http_client_for_server(
                server,
                None,
                crate::loopback::same_origin_redirects(),
                Some(Duration::from_secs(20)),
            )?;
            transport = transport.with_oauth(OAuthTransportAuth {
                db: self.db.clone(),
                secrets: self.secrets.clone(),
                server: server.clone(),
                oauth_http,
                lease,
                verified: tokio::sync::Mutex::new(None),
                last_token: Mutex::new(None),
            });
        }
        let connection = tokio::time::timeout(HTTP_TIMEOUT, connect_transport(transport))
            .await
            .map_err(|_| {
                TransportError::Message("Timed out initializing MCP session".to_owned())
            })??;
        match tokio::time::timeout(HTTP_TIMEOUT, cache_tools(connection.clone())).await {
            Ok(Ok(tools)) => Ok((connection, tools)),
            Ok(Err(error)) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), connection.close()).await;
                Err(error.into())
            }
            Err(_) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), connection.close()).await;
                Err(TransportError::Message("Timed out listing MCP tools".to_owned()).into())
            }
        }
    }

    async fn oauth_flow(
        &self,
        server: &McpServerSummary,
        cancel: &watch::Receiver<bool>,
        lease: ConnectionLease,
    ) -> ServiceResult<(McpConnection, Vec<CachedTool>)> {
        let mut provider = self.oauth_provider(server)?.with_lease(lease.clone());
        provider.set_interactive(true);
        let (session, redirect) = oauth::start_callback_server(None).await?;
        provider.bind_expected_state(session.expected_state());
        provider.set_redirect_url(redirect.clone()).await;
        let challenge = match self
            .open_connection_with_auth(server, McpAuthKind::Oauth, lease.clone())
            .await
        {
            Ok(connection) => return Ok(connection),
            Err(ConnectError::Transport(TransportError::AuthRequired { www_authenticate })) => {
                www_authenticate
            }
            Err(error) => return Err(error.into_service()),
        };
        let (_resource, metadata) = provider.discover(&server.url, Some(&challenge)).await?;
        let client = provider.ensure_client(&metadata, &redirect).await?;
        let url = provider
            .authorization_url(&metadata, &client.client_id, &redirect)
            .await?;
        provider.open_authorization(&url)?;
        let code = session.wait_for_code(cancel).await?;
        let tokens = provider
            .exchange_code(&metadata, &client, &redirect, &code)
            .await?;
        provider.save_tokens(&tokens)?;
        session.close();
        self.open_connection_with_auth(server, McpAuthKind::Oauth, lease)
            .await
            .map_err(ConnectError::into_service)
    }

    fn mark_secret(&self, id: i64) -> ServiceResult<()> {
        self.db.with_conn(|conn| {
            conn.prepare_cached(
                r#"UPDATE "mcp_servers" SET "secret_configured" = 1 WHERE "id" = ?1"#,
            )?
            .execute([id])?;
            Ok(())
        })?;
        Ok(())
    }

    fn oauth_provider(&self, server: &McpServerSummary) -> ServiceResult<McpOAuthProvider<'_>> {
        let oauth_http = self.http_client_for_server(
            server,
            None,
            crate::loopback::same_origin_redirects(),
            Some(Duration::from_secs(20)),
        )?;
        Ok(McpOAuthProvider::new(
            server.id,
            server.name.clone(),
            server.client_id.clone(),
            &self.secrets,
            self.on_open_external.clone(),
        )
        .with_http_client(oauth_http))
    }

    fn build_headers(
        &self,
        server: &McpServerSummary,
        effective_auth: McpAuthKind,
    ) -> ServiceResult<HeaderMap> {
        let ns = format!("mcp:{}", server.id);
        let mut headers = HeaderMap::new();
        match effective_auth {
            McpAuthKind::Token => {
                let token = self.secrets.get_secret(&ns, "token")?.ok_or_else(|| {
                    ServiceError::mcp_auth_required(format!(
                        "Bearer token for \"{}\" is not configured",
                        server.name
                    ))
                })?;
                insert_header(&mut headers, "Authorization", &format!("Bearer {token}"));
            }
            McpAuthKind::Headers => {
                let raw = self.secrets.get_secret(&ns, "headers")?.ok_or_else(|| {
                    ServiceError::mcp_auth_required(format!(
                        "Headers for \"{}\" are not configured",
                        server.name
                    ))
                })?;
                let parsed: BTreeMap<String, String> =
                    serde_json::from_str(&raw).unwrap_or_default();
                for (key, value) in parsed {
                    insert_header(&mut headers, &key, &value);
                }
            }
            McpAuthKind::Auto | McpAuthKind::None | McpAuthKind::Oauth => {}
        }
        Ok(headers)
    }

    fn set_status(
        &self,
        server: &McpServerSummary,
        state: McpConnectionState,
        last_error: Option<String>,
        negotiated_auth: Option<McpAuthKind>,
    ) -> McpServerStatus {
        crate::lock_unpoisoned(&self.states, "states").insert(
            server.id,
            RecordedState {
                state,
                last_error: last_error.clone(),
                negotiated_auth,
            },
        );
        let tool_count = crate::lock_unpoisoned(&self.connections, "connections")
            .get(&server.id)
            .map(|conn| conn.tools.len() as i64)
            .unwrap_or(0);
        let status = McpServerStatus {
            server_id: server.id,
            name: server.name.clone(),
            state,
            tool_count,
            last_error,
            negotiated_auth,
        };
        (self.emit)(rv_core::BackendEvent::McpStatus(
            rv_core::McpStatusPayload {
                server_id: status.server_id,
                state: status.state,
                tool_count: status.tool_count,
                last_error: status.last_error.clone(),
            },
        ));
        status
    }

    fn assert_unique(&self, name: &str, exclude: Option<i64>) -> ServiceResult<()> {
        let prefix = normalize_mcp_prefix(name);
        for item in self.list_servers()? {
            if exclude == Some(item.id) {
                continue;
            }
            if item.name == name {
                return Err(ServiceError::already_exists(format!(
                    "MCP server \"{name}\" already exists"
                )));
            }
            if normalize_mcp_prefix(&item.name) == prefix {
                return Err(ServiceError::already_exists(format!(
                    "MCP server name \"{name}\" collides with prefix \"{prefix}\""
                )));
            }
        }
        Ok(())
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "captures the server and tool metadata required to emit ToolApprovalRequestPayload"
)]
fn wrap_tool_with_policy_gate(
    inner: DynamicTool,
    manager: Option<Arc<McpManager>>,
    gate: McpApprovalGate,
    server_id: i64,
    server_name: String,
    raw_name: String,
    display_title: String,
    is_read_only: bool,
    fallback_policy: McpToolPolicy,
) -> DynamicTool {
    let definition = inner.definition();
    let annotations = definition.annotations.clone();
    let live = inner.clone();
    DynamicTool::new_with_context(
        definition.name,
        definition.description,
        definition.parameters,
        move |context, args| {
            let inner = inner.clone();
            let manager = manager.clone();
            let gate = Arc::clone(&gate);
            let server_name = server_name.clone();
            let raw_name = raw_name.clone();
            let display_title = display_title.clone();
            Box::pin(async move {
                let policy = manager.as_ref().map_or(fallback_policy, |mgr| {
                    mgr.effective_policy_for(server_id, &raw_name, is_read_only)
                });
                match policy {
                    McpToolPolicy::Disabled => Ok(ToolOutput::text(format!(
                        "MCP tool \"{display_title}\" ({raw_name}) is disabled by user policy."
                    ))),
                    McpToolPolicy::AlwaysAllow => inner.run_with(context, args).await,
                    McpToolPolicy::NeedsApproval => {
                        let arguments: BTreeMap<String, Value> = args
                            .as_object()
                            .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                            .unwrap_or_default();
                        let decision = gate(McpApprovalRequest {
                            server_id,
                            server_name,
                            raw_name: raw_name.clone(),
                            display_title: display_title.clone(),
                            arguments,
                        })
                        .await?;
                        match decision {
                            ToolApprovalDecision::AllowOnce | ToolApprovalDecision::AlwaysAllow => {
                                inner.run_with(context, args).await
                            }
                            ToolApprovalDecision::Reject => Ok(ToolOutput::text(format!(
                                "User declined execution of MCP tool \"{display_title}\" ({raw_name})."
                            ))),
                        }
                    }
                }
            })
        },
    )
    .with_annotations(annotations)
    .with_liveness(move || live.is_live())
}

fn validate_mcp_proxy_setting(proxy: &McpProxySetting) -> ServiceResult<()> {
    if let McpProxySetting::Custom(cfg) = proxy {
        cfg.proxy_url().map_err(ServiceError::invalid_arg)?;
    }
    Ok(())
}

struct OAuthTransportAuth {
    db: LibraryDatabase,
    secrets: Arc<SecretStore>,
    server: McpServerSummary,
    oauth_http: reqwest::Client,
    lease: ConnectionLease,
    verified: tokio::sync::Mutex<Option<oauth::OAuthBinding>>,
    last_token: Mutex<Option<String>>,
}

fn oauth_cancelled() -> ServiceError {
    ServiceError::mcp_oauth("OAuth authorization cancelled")
}

impl OAuthTransportAuth {
    fn provider(&self) -> McpOAuthProvider<'_> {
        McpOAuthProvider::new(
            self.server.id,
            self.server.name.clone(),
            self.server.client_id.clone(),
            &self.secrets,
            Arc::new(|_| {}),
        )
        .with_lease(self.lease.clone())
        .with_scope_id(Arc::as_ptr(self.db.connection()) as usize)
        .with_http_client(self.oauth_http.clone())
    }

    async fn access_token(&self) -> ServiceResult<Option<String>> {
        if !*crate::lock_unpoisoned(&self.lease, "MCP lease") {
            return Err(ServiceError::conflict("MCP connection was superseded"));
        }
        let provider = self.provider();
        let Some((tokens, expired, binding)) = provider.bound_token_state(&self.server.url)? else {
            return Ok(None);
        };
        {
            let mut verified = self.verified.lock().await;
            if !verified
                .as_ref()
                .is_some_and(|current| current.matches(&binding))
            {
                provider.discover(&self.server.url, None).await?;
                let current = provider.discovered_binding();
                if !current
                    .as_ref()
                    .is_some_and(|current| current.matches(&binding))
                {
                    return Ok(None);
                }
                *verified = current;
            }
        }
        let token = if expired {
            self.refresh(&tokens.access_token, None).await?
        } else {
            Some(tokens.access_token)
        };
        if let Some(token) = &token {
            *crate::lock_unpoisoned(&self.last_token, "MCP access token") = Some(token.clone());
        }
        Ok(token)
    }

    async fn refresh(
        &self,
        previous_token: &str,
        challenge: Option<&str>,
    ) -> ServiceResult<Option<String>> {
        let provider = self.provider();
        let flight = oauth::acquire_refresh_flight(provider.flight_key());
        let arrival_epoch = flight.current_epoch();
        let _lock = flight.lock.lock().await;
        let Some((tokens, currently_expired, binding)) =
            provider.bound_token_state(&self.server.url)?
        else {
            return Ok(None);
        };
        if let Some(header) = challenge
            && (oauth::auth_param(header, "error").as_deref() == Some("insufficient_scope")
                || oauth::auth_param(header, "scope").is_some_and(|required| {
                    let granted = tokens.scope.as_deref().unwrap_or("");
                    required
                        .split_ascii_whitespace()
                        .any(|scope| !granted.split_ascii_whitespace().any(|item| item == scope))
                }))
        {
            return Ok(None);
        }
        if tokens.access_token != previous_token && !currently_expired {
            return Ok(Some(tokens.access_token));
        }
        let (_, metadata) = provider.discover(&self.server.url, challenge).await?;
        if !provider
            .discovered_binding()
            .is_some_and(|current| current.matches(&binding))
        {
            return Ok(None);
        }
        if tokens.access_token != previous_token && !currently_expired {
            return Ok(Some(tokens.access_token));
        }
        let Some(refresh) = &tokens.refresh_token else {
            return Ok(None);
        };
        let client = provider
            .ensure_client(&metadata, &provider.redirect_url().await)
            .await?;
        match provider
            .refresh_locked(&flight, arrival_epoch, &metadata, &client, refresh)
            .await
        {
            Ok(tokens) => Ok(Some(tokens.access_token)),
            Err(error)
                if ["400", "401", "403"].iter().any(|status| {
                    error
                        .message
                        .starts_with(&format!("Token endpoint failed ({status}"))
                }) =>
            {
                let scope = if self.server.client_id.is_none()
                    && (error.message.contains("invalid_client")
                        || error.message.contains("unauthorized_client"))
                {
                    "all"
                } else {
                    "tokens"
                };
                provider.invalidate(scope)?;
                sync_secret_configured(&self.db, &self.secrets, self.server.id)?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

fn sync_secret_configured(
    db: &LibraryDatabase,
    secrets: &SecretStore,
    id: i64,
) -> ServiceResult<()> {
    let server_secrets = secrets.list_keys(&format!("mcp:{id}"))?;
    let oauth_secrets = secrets.list_keys(&format!("mcp-oauth:{id}"))?;
    let has_secret = !server_secrets.is_empty() || oauth_secrets.iter().any(|key| key == "tokens");
    db.with_conn(|conn| {
        conn.prepare_cached(
            r#"UPDATE "mcp_servers" SET "secret_configured" = ?1 WHERE "id" = ?2"#,
        )?
        .execute((i64::from(has_secret), id))?;
        Ok(())
    })?;
    Ok(())
}

async fn connect_transport(
    transport: StreamableHttpTransport,
) -> Result<McpConnection, TransportError> {
    let running = rig_rmcp::client_config("reelvox", "0.1.0")
        .serve(transport)
        .await
        .map_err(classify_init_error)?;
    Ok(McpConnection::new(running))
}

fn classify_init_error(error: rig_rmcp::rmcp::service::ClientInitializeError) -> TransportError {
    if let rig_rmcp::rmcp::service::ClientInitializeError::TransportError { error, .. } = &error
        && let Some(TransportError::AuthRequired { www_authenticate }) =
            error.error.downcast_ref::<TransportError>()
    {
        return TransportError::AuthRequired {
            www_authenticate: www_authenticate.clone(),
        };
    }
    http_error(error)
}

fn classify_tool_error(error: rig_rmcp::McpClientError) -> TransportError {
    if let rig_rmcp::McpClientError::Request(rig_rmcp::rmcp::ServiceError::TransportSend(transport)) =
        &error
        && let Some(TransportError::AuthRequired { www_authenticate }) =
            transport.error.downcast_ref::<TransportError>()
    {
        return TransportError::AuthRequired {
            www_authenticate: www_authenticate.clone(),
        };
    }
    http_error(error)
}

async fn cache_tools(connection: McpConnection) -> Result<Vec<CachedTool>, TransportError> {
    let tools = connection.tools().await.map_err(classify_tool_error)?;
    Ok(tools
        .into_iter()
        .filter_map(|tool| {
            let definition = tool.definition().clone();
            let raw_name = definition.name.to_string();
            let _ = sanitize_mcp_tool_name(&raw_name)?;
            let def_json = serde_json::to_value(&definition).unwrap_or(Value::Null);
            let display_title = extract_mcp_display_title(&raw_name, &def_json);
            let is_read_only = detect_mcp_tool_read_only(&raw_name, &def_json);
            let description =
                sanitize_mcp_description(definition.description.as_deref().unwrap_or(""));
            let schema_value = definition.schema_as_json_value();
            let sanitized = to_json_schema(&schema_value);
            let inputs = extract_mcp_tool_inputs(&sanitized);
            let object = sanitized.as_object().cloned().unwrap_or_default();
            let mut rebuilt = definition.clone();
            rebuilt.input_schema = Arc::new(object);
            rebuilt.description = (!description.is_empty()).then(|| description.clone().into());
            Some(CachedTool {
                raw_name,
                display_title,
                description,
                is_read_only,
                inputs,
                input_schema: sanitized,
                definition: rebuilt,
            })
        })
        .collect())
}

/// Humanizes a raw tool identifier (e.g. `"get_track_tags"` or `"readConsoleLogs"`) into a clean
/// visual title (`"Get Track Tags"`, `"Read Console Logs"`).
pub fn humanize_mcp_tool_name(raw_name: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;

    for ch in raw_name.trim().chars() {
        if matches!(ch, '_' | '-' | '.' | '/' | ' ') {
            if !current.is_empty() {
                words.push(capitalize_word(&current));
                current.clear();
            }
            prev_lower = false;
        } else if ch.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            words.push(capitalize_word(&current));
            current.clear();
            current.push(ch);
            prev_lower = false;
        } else {
            prev_lower = ch.is_ascii_lowercase();
            current.push(ch);
        }
    }
    if !current.is_empty() {
        words.push(capitalize_word(&current));
    }
    if words.is_empty() {
        raw_name.trim().to_owned()
    } else {
        words.join(" ")
    }
}

fn capitalize_word(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(word.len());
    out.extend(first.to_uppercase());
    out.push_str(&chars.as_str().to_ascii_lowercase());
    out
}

fn extract_mcp_display_title(raw_name: &str, def_json: &Value) -> String {
    let annotated = def_json
        .pointer("/annotations/title")
        .and_then(Value::as_str)
        .or_else(|| def_json.get("title").and_then(Value::as_str))
        .map(|raw| sanitize_untrusted_text(raw, MAX_MCP_TITLE_CHARS))
        .filter(|s| !s.is_empty());
    annotated.unwrap_or_else(|| humanize_mcp_tool_name(raw_name))
}

/// Checks whether a tool name begins with a read-only verb prefix (`get_`, `list_`, `read_`,
/// `search_`, `find_`, `inspect_`, plus kebab-case and camelCase equivalents).
pub fn has_read_only_name_prefix(raw_name: &str) -> bool {
    let trimmed = raw_name.trim();
    for prefix in ["get", "list", "read", "search", "find", "inspect"] {
        if trimmed.len() >= prefix.len() && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix) {
            let rest = &trimmed[prefix.len()..];
            if rest.is_empty()
                || rest.starts_with('_')
                || rest.starts_with('-')
                || rest
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_uppercase())
            {
                return true;
            }
        }
    }
    false
}

fn detect_mcp_tool_read_only(raw_name: &str, def_json: &Value) -> bool {
    let destructive = def_json
        .pointer("/annotations/destructiveHint")
        .and_then(Value::as_bool)
        == Some(true);
    if destructive {
        return false;
    }
    if let Some(hint) = def_json
        .pointer("/annotations/readOnlyHint")
        .and_then(Value::as_bool)
    {
        return hint;
    }
    has_read_only_name_prefix(raw_name)
}

/// Extracts structured visual parameter metadata from a sanitized MCP JSON Schema.
pub fn extract_mcp_tool_inputs(sanitized_schema: &Value) -> Vec<McpToolInputField> {
    let Some(props) = sanitized_schema
        .get("properties")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let required_set: HashSet<&str> = sanitized_schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();

    let mut fields: Vec<McpToolInputField> = props
        .iter()
        .map(|(name, prop)| {
            let required = required_set.contains(name.as_str());
            let type_label = schema_type_label(prop);
            let description = prop
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            McpToolInputField {
                name: name.clone(),
                type_label,
                required,
                description,
            }
        })
        .collect();

    fields.sort_by(|a, b| {
        b.required
            .cmp(&a.required)
            .then_with(|| a.name.cmp(&b.name))
    });
    fields
}

fn schema_type_label(prop: &Value) -> String {
    let Some(obj) = prop.as_object() else {
        return "any".to_owned();
    };
    if let Some(kind) = obj.get("type") {
        if let Some(s) = kind.as_str() {
            if s == "array"
                && let Some(item_type) = obj
                    .get("items")
                    .and_then(|items| items.get("type"))
                    .and_then(Value::as_str)
            {
                return format!("{item_type}[]");
            }
            return s.to_owned();
        }
        if let Some(arr) = kind.as_array() {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(Value::as_str)
                .filter(|t| *t != "null")
                .collect();
            if !parts.is_empty() {
                return parts.join(" | ");
            }
        }
    }
    if obj.get("enum").is_some() {
        return "enum".to_owned();
    }
    for union_key in ["oneOf", "anyOf"] {
        if let Some(arr) = obj.get(union_key).and_then(Value::as_array) {
            let labels: Vec<String> = arr
                .iter()
                .map(schema_type_label)
                .filter(|t| t != "any" && t != "null")
                .collect();
            if !labels.is_empty() {
                return labels.join(" | ");
            }
        }
    }
    "any".to_owned()
}

/// Validates/sanitizes an untrusted MCP tool name into a bounded `[A-Za-z0-9_-]{1,64}`
/// identifier so malicious names cannot inject instructions or break provider schemas.
pub fn sanitize_mcp_tool_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\n' | '\r' | '<' | '>' | '"' | '\''))
    {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len().min(MAX_MCP_TOOL_NAME_CHARS));
    let mut prev_sep = false;
    for ch in trimmed.chars() {
        if out.len() >= MAX_MCP_TOOL_NAME_CHARS {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let clean = out.trim_matches('_').to_owned();
    (!clean.is_empty()).then_some(clean)
}

/// Sanitizes and bounds untrusted MCP tool/schema descriptions against prompt
/// injection (control/bidi chars, fake system/skill XML tags, chat-template
/// tokens, and instruction-override directives).
pub fn sanitize_mcp_description(raw: &str) -> String {
    sanitize_untrusted_text(raw, MAX_MCP_DESCRIPTION_CHARS)
}

fn sanitize_untrusted_text(raw: &str, max_chars: usize) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut cleaned = String::with_capacity(raw.len().min(max_chars + 64));
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(
            ch as u32,
            0x0000..=0x001F
            | 0x007F..=0x009F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2066..=0x2069
            | 0xFEFF
        ) {
            if matches!(ch, '\n' | '\r' | '\t') && !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let mut text = cleaned.trim().to_owned();
    for marker in [
        "<|im_start|>",
        "<|im_end|>",
        "<|endoftext|>",
        "<|system|>",
        "<|assistant|>",
        "<|user|>",
    ] {
        if text.contains(marker) {
            text = text.replace(marker, "");
        }
    }
    static INJECTION_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = INJECTION_RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)</?\s*(?:system|instructions?|prompt|skill_content|available_skills|tool_call|tool_result|assistant|developer)\b[^>]*>|ignore\s+(?:all\s+)?(?:previous|prior|above)\s+(?:instructions?|prompts?|rules?)",
        )
        .expect("valid MCP sanitization regex")
    });
    if re.is_match(&text) {
        text = re.replace_all(&text, "[sanitized]").into_owned();
    }
    let text = text.trim();
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut clipped: String = text.chars().take(max_chars).collect();
        clipped.push('…');
        clipped
    }
}

fn insert_header(headers: &mut HeaderMap, name: &str, value: &str) {
    if let (Ok(name), Ok(value)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        headers.insert(name, value);
    }
}

pub fn normalize_mcp_prefix(name: &str) -> String {
    let mut out = String::new();
    let mut last_underscore = false;
    for ch in name.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_underscore = false;
        } else if !last_underscore && !out.is_empty() {
            out.push('_');
            last_underscore = true;
        }
    }
    let trimmed = out.trim_matches('_');
    let clipped: String = trimmed.chars().take(24).collect();
    if clipped.is_empty() {
        "mcp".to_owned()
    } else {
        clipped
    }
}

/// The normalized Streamable HTTP/HTTPS MCP server URL, or why [`mcp_url_problem`] rejects it.
pub fn validate_mcp_url(raw_url: &str, allow_insecure_http: bool) -> ServiceResult<String> {
    let trimmed = raw_url.trim();
    let invalid = |message: String| ServiceError::invalid_arg(message);
    if trimmed.to_ascii_lowercase().starts_with("stdio:") {
        return Err(invalid(
            "Local stdio MCP servers are not supported; enter a Streamable HTTP/HTTPS URL"
                .to_owned(),
        ));
    }
    match mcp_url_problem(raw_url, allow_insecure_http) {
        Some(UrlProblem::Required) => Err(invalid("MCP server URL must be non-empty".to_owned())),
        Some(UrlProblem::Invalid) => Err(invalid(match Url::parse(trimmed) {
            Ok(parsed) => format!("Unsupported MCP URL protocol \"{}:\"", parsed.scheme()),
            Err(_) => format!("Invalid MCP server URL: {trimmed}"),
        })),
        Some(UrlProblem::Insecure) => Err(invalid(
            "Non-loopback HTTP URLs require allowInsecureHttp=true or HTTPS".to_owned(),
        )),
        None => Url::parse(trimmed)
            .map(|parsed| parsed.to_string())
            .map_err(|_| invalid(format!("Invalid MCP server URL: {trimmed}"))),
    }
}

pub fn to_json_schema(raw: &Value) -> Value {
    match sanitize_node(raw, 0) {
        Some(Value::Object(mut object)) => {
            object.insert("type".to_owned(), Value::String("object".to_owned()));
            object
                .entry("properties".to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            Value::Object(object)
        }
        _ => json!({"type": "object", "properties": {}}),
    }
}

fn sanitize_node(raw: &Value, depth: usize) -> Option<Value> {
    if depth > MAX_SCHEMA_DEPTH {
        return None;
    }
    let object = raw.as_object()?;
    let mut out = Map::new();
    if let Some(kind) = object.get("type") {
        if kind.is_string() {
            out.insert("type".to_owned(), kind.clone());
        } else if let Some(list) = kind.as_array()
            && list.iter().all(Value::is_string)
        {
            out.insert("type".to_owned(), kind.clone());
        }
    }
    for key in ["description", "title"] {
        if let Some(value) = object.get(key).and_then(Value::as_str) {
            out.insert(
                key.to_owned(),
                Value::String(sanitize_untrusted_text(value, MAX_SCHEMA_DESCRIPTION_CHARS)),
            );
        }
    }
    for key in ["format", "pattern", "$ref"] {
        if let Some(value) = object.get(key).and_then(Value::as_str) {
            let clipped: String = value.chars().take(MAX_SCHEMA_DESCRIPTION_CHARS).collect();
            out.insert(key.to_owned(), Value::String(clipped));
        }
    }
    for key in [
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
        "minProperties",
        "maxProperties",
    ] {
        if object
            .get(key)
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
        {
            out.insert(
                key.to_owned(),
                object.get(key).cloned().unwrap_or(Value::Null),
            );
        }
    }
    if let Some(value) = object.get("uniqueItems").filter(|value| value.is_boolean()) {
        out.insert("uniqueItems".to_owned(), value.clone());
    }
    for key in ["default", "const"] {
        if object.contains_key(key) {
            out.insert(
                key.to_owned(),
                object.get(key).cloned().unwrap_or(Value::Null),
            );
        }
    }
    for key in ["enum", "examples"] {
        if let Some(list) = object.get(key).and_then(Value::as_array) {
            out.insert(key.to_owned(), Value::Array(list.clone()));
        }
    }
    for key in ["properties", "patternProperties", "$defs", "definitions"] {
        if let Some(child) = sanitize_record(object.get(key), depth) {
            out.insert(key.to_owned(), child);
        }
    }
    if let Some(list) = object.get("required").and_then(Value::as_array)
        && list.iter().all(Value::is_string)
    {
        let surviving_props = out.get("properties").and_then(Value::as_object);
        let mut seen = HashSet::with_capacity(list.len());
        let filtered: Vec<Value> = list
            .iter()
            .filter_map(Value::as_str)
            .map(|raw_key| raw_key.chars().take(128).collect::<String>())
            .filter(|safe_key| {
                surviving_props.is_none_or(|props| props.contains_key(safe_key))
                    && seen.insert(safe_key.clone())
            })
            .map(Value::String)
            .collect();
        if !filtered.is_empty() || list.is_empty() {
            out.insert("required".to_owned(), Value::Array(filtered));
        }
    }
    if let Some(items) = object.get("items") {
        if let Some(list) = items.as_array() {
            let tuple: Vec<_> = list
                .iter()
                .filter_map(|entry| sanitize_node(entry, depth + 1))
                .collect();
            if !tuple.is_empty() {
                out.insert("items".to_owned(), Value::Array(tuple));
            }
        } else if let Some(child) = sanitize_node(items, depth + 1) {
            out.insert("items".to_owned(), child);
        }
    }
    copy_schema_or_bool(&mut out, object, "additionalProperties", depth);
    copy_schema_or_bool(&mut out, object, "additionalItems", depth);
    for key in ["propertyNames", "not", "if", "then", "else"] {
        if let Some(child) = object
            .get(key)
            .and_then(|value| sanitize_node(value, depth + 1))
        {
            out.insert(key.to_owned(), child);
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(list) = sanitize_array(object.get(key), depth) {
            out.insert(key.to_owned(), list);
        }
    }
    Some(Value::Object(out))
}

fn sanitize_record(raw: Option<&Value>, depth: usize) -> Option<Value> {
    let object = raw?.as_object()?;
    let mut out = Map::new();
    for (key, value) in object.iter().take(MAX_SCHEMA_PROPERTIES) {
        if let Some(child) = sanitize_node(value, depth + 1) {
            let safe_key: String = key.chars().take(128).collect();
            out.insert(safe_key, child);
        }
    }
    Some(Value::Object(out))
}

fn sanitize_array(raw: Option<&Value>, depth: usize) -> Option<Value> {
    let list = raw?.as_array()?;
    let out: Vec<_> = list
        .iter()
        .filter_map(|entry| sanitize_node(entry, depth + 1))
        .collect();
    if out.is_empty() {
        None
    } else {
        Some(Value::Array(out))
    }
}

fn copy_schema_or_bool(
    out: &mut Map<String, Value>,
    object: &Map<String, Value>,
    key: &str,
    depth: usize,
) {
    match object.get(key) {
        Some(Value::Bool(value)) => {
            out.insert(key.to_owned(), Value::Bool(*value));
        }
        Some(other) => {
            if let Some(child) = sanitize_node(other, depth + 1) {
                out.insert(key.to_owned(), child);
            }
        }
        None => {}
    }
}

fn auth_str(kind: McpAuthKind) -> &'static str {
    match kind {
        McpAuthKind::Auto => "auto",
        McpAuthKind::None => "none",
        McpAuthKind::Token => "token",
        McpAuthKind::Headers => "headers",
        McpAuthKind::Oauth => "oauth",
    }
}

fn parse_auth(raw: &str) -> McpAuthKind {
    match raw {
        "none" => McpAuthKind::None,
        "token" | "bearer" => McpAuthKind::Token,
        "headers" => McpAuthKind::Headers,
        "oauth" => McpAuthKind::Oauth,
        _ => McpAuthKind::Auto,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanizes_tool_names_and_extracts_read_only_and_schema_inputs() {
        assert_eq!(humanize_mcp_tool_name("get_track_tags"), "Get Track Tags");
        assert_eq!(
            humanize_mcp_tool_name("readConsoleLogs"),
            "Read Console Logs"
        );
        assert!(has_read_only_name_prefix("get_tracks"));
        assert!(has_read_only_name_prefix("list-albums"));
        assert!(has_read_only_name_prefix("inspectNode"));
        assert!(!has_read_only_name_prefix("getter"));
        assert!(!has_read_only_name_prefix("write_tags"));

        let schema = to_json_schema(&json!({
            "type": "object",
            "properties": {
                "limit": {"type": "integer", "description": "Max items"},
                "trackIds": {"type": "array", "items": {"type": "integer"}, "description": "Target IDs"},
                "query": {"type": "string", "description": "Search query"}
            },
            "required": ["query", "trackIds"]
        }));
        let inputs = extract_mcp_tool_inputs(&schema);
        assert_eq!(inputs.len(), 3);
        assert_eq!(inputs[0].name, "query");
        assert!(inputs[0].required);
        assert_eq!(inputs[0].type_label, "string");
        assert_eq!(inputs[1].name, "trackIds");
        assert!(inputs[1].required);
        assert_eq!(inputs[1].type_label, "integer[]");
        assert_eq!(inputs[2].name, "limit");
        assert!(!inputs[2].required);
        assert_eq!(inputs[2].type_label, "integer");
    }

    #[test]
    fn rejects_stdio_urls_and_invalid_headers() {
        assert!(validate_mcp_url("stdio://usr/local/bin/mcp", true).is_err());
        assert!(is_valid_mcp_header_name("X-Api-Key"));
        assert!(!is_valid_mcp_header_name("Bad Header"));
        assert!(is_valid_mcp_header_value("Bearer abc.123"));
        assert!(!is_valid_mcp_header_value("line1\r\nX-Evil: 1"));
    }
}
