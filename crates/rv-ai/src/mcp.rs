//! Streamable HTTP MCP client, server catalog, and agent tools.
//!
//! `rmcp`'s streamable-HTTP feature is not enabled in this workspace, so the
//! transport is a small `reqwest` client that still satisfies
//! `Transport<RoleClient>`.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use rig::completion::message::ToolName;
use rig::tool::DynamicTool;
use rig_rmcp::rmcp::RoleClient;
use rig_rmcp::rmcp::ServiceExt;
use rig_rmcp::rmcp::model::ClientJsonRpcMessage;
use rig_rmcp::rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rig_rmcp::rmcp::transport::Transport;
use rig_rmcp::{McpConnection, McpTool};
use rv_core::{
    CreateMcpServerInput, McpAuthKind, McpConnectionState, McpServerStatus, McpServerSummary,
    McpToolInfo, McpTransport, RpcErrorCode, UpdateMcpServerInput,
};
use rv_db::{LibraryDatabase, OptionalExtension};
use rv_secrets::SecretStore;
use serde_json::json;
use serde_json::{Map, Value};
use tokio::sync::{Notify, watch};
use url::Url;

use crate::error::{ServiceError, ServiceResult};
use crate::mcp_import::{
    is_valid_mcp_header_name, is_valid_mcp_header_value, parse_mcp_import_json,
};
use crate::oauth::{self, McpOAuthProvider};
use crate::url_policy::{UrlProblem, mcp_url_problem};

const MAX_SCHEMA_DEPTH: usize = 24;
const MAX_SCHEMA_PROPERTIES: usize = 128;
const MAX_MCP_TOOL_NAME_CHARS: usize = 64;
const MAX_MCP_DESCRIPTION_CHARS: usize = 512;
const MAX_SCHEMA_DESCRIPTION_CHARS: usize = 256;
const MAX_SSE_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const MAX_SSE_RETRY_MS: u64 = 10_000;
const MAX_INBOX_MESSAGES: usize = 1_024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

macro_rules! map_mcp_row {
    ($row:expr) => {{
        let row = $row;
        let url: Option<String> = row.get(2)?;
        let auth_kind: String = row.get(5)?;
        let policy: String = row.get(4)?;
        let headers: String = row.get(9)?;
        let enabled: i64 = row.get(3)?;
        let allow: i64 = row.get(7)?;
        let secret: i64 = row.get(8)?;
        Ok(McpServerSummary {
            id: row.get(0)?,
            name: row.get(1)?,
            transport: McpTransport::StreamableHttp,
            url: url.unwrap_or_default(),
            enabled: enabled == 1,
            tool_policy: serde_json::from_str(&policy).unwrap_or_default(),
            auth_kind: parse_auth(&auth_kind),
            client_id: row.get(6)?,
            allow_insecure_http: allow == 1,
            secret_configured: secret == 1,
            header_names: serde_json::from_str(&headers).unwrap_or_default(),
        })
    }};
}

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
                ServiceError::new(
                    RpcErrorCode::McpAuthRequired,
                    if www_authenticate.is_empty() {
                        "Authorization required".to_owned()
                    } else {
                        format!("Authorization required www-authenticate:{www_authenticate}")
                    },
                )
            }
            Self::Transport(TransportError::Message(message)) => {
                ServiceError::new(RpcErrorCode::McpConnectFailed, message)
            }
            Self::Service(error) => error,
        }
    }
}

pub struct StreamableHttpTransport {
    shared: Arc<HttpShared>,
}

// Prints no fields: the shared state carries the server's auth headers.
impl std::fmt::Debug for StreamableHttpTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StreamableHttpTransport")
            .finish_non_exhaustive()
    }
}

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
        Self {
            shared: Arc::new(HttpShared {
                client,
                url,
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
                // Register interest before inspecting the inbox so `close`
                // cannot notify between the empty check and the wait.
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

struct CachedTool {
    raw_name: String,
    description: String,
    input_schema: Value,
    definition: rig_rmcp::rmcp::model::Tool,
}

struct ActiveConnection {
    connection: McpConnection,
    tools: Vec<CachedTool>,
}

struct RecordedState {
    state: McpConnectionState,
    last_error: Option<String>,
}

type ConnectionLease = Arc<Mutex<bool>>;

struct ConnectionAttempt {
    server: McpServerSummary,
    lease: ConnectionLease,
    previous: Option<McpConnection>,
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

impl std::fmt::Debug for McpManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpManager").finish_non_exhaustive()
    }
}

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
        self.db
            .with_conn(|conn| {
                let mut stmt = conn.prepare_cached(
                    r#"SELECT "id", "name", "url", "enabled", "tool_policy", "auth_kind", "client_id",
                              "allow_insecure_http", "secret_configured", "header_names"
                       FROM "mcp_servers" ORDER BY "id" ASC"#,
                )?;
                let rows = stmt
                    .query_map([], |row| map_mcp_row!(row))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .map_err(Into::into)
    }

    pub fn get_server(&self, id: i64) -> ServiceResult<McpServerSummary> {
        let row = self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                r#"SELECT "id", "name", "url", "enabled", "tool_policy", "auth_kind", "client_id",
                          "allow_insecure_http", "secret_configured", "header_names"
                   FROM "mcp_servers" WHERE "id" = ?1"#,
            )?;
            stmt.query_row([id], |row| map_mcp_row!(row))
                .optional()
                .map_err(rv_db::DatabaseError::from)
        })?;
        row.ok_or_else(|| {
            ServiceError::new(RpcErrorCode::NotFound, format!("MCP server {id} not found"))
        })
    }

    pub fn create_server(&self, input: CreateMcpServerInput) -> ServiceResult<McpServerSummary> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(ServiceError::new(
                RpcErrorCode::InvalidArgument,
                "MCP server name must be non-empty",
            ));
        }
        self.assert_unique(&name, None)?;
        let allow = input.allow_insecure_http.unwrap_or(false);
        let url = validate_mcp_url(&input.url, allow)?;
        let auth = input.auth_kind.unwrap_or(McpAuthKind::None);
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
                    "registration", "client_id", "cimd_url", "allow_insecure_http", "secret_configured", "header_names")
                   VALUES (?1, 'streamable-http', NULL, '[]', ?2, ?3, ?4, ?5, 'dynamic', ?6, NULL, ?7, 0, '[]')"#,
            )?
            .execute((
                &name,
                &url,
                i64::from(enabled),
                serde_json::to_string(&input.tool_policy.clone().unwrap_or_default())
                    .unwrap_or_else(|_| "{}".to_owned()),
                auth_str(auth),
                client_id.as_deref(),
                i64::from(allow),
            ))?;
            Ok(conn.last_insert_rowid())
        })?;
        if let Some(secret) = &input.secret
            && let Err(error) = self.set_secret(
                id,
                secret.token.as_deref(),
                secret.headers.as_ref(),
                secret.client_secret.as_deref(),
            )
        {
            let _ = self.secrets.delete_namespace(&format!("mcp:{id}"));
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
            return Err(ServiceError::new(
                RpcErrorCode::InvalidArgument,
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
            self.set_status(&updated, state, None);
            drop(leases);
            if let Some(connection) = connection {
                Self::close_detached(connection);
            }
        } else if updated.enabled && !current.enabled {
            self.set_status(&updated, McpConnectionState::Disconnected, None);
        }
        Ok(updated)
    }

    pub async fn delete_server(&self, id: i64) -> ServiceResult<()> {
        let connection = {
            let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
            self.get_server(id)?;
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

    pub fn set_secret(
        &self,
        id: i64,
        token: Option<&str>,
        headers: Option<&BTreeMap<String, String>>,
        client_secret: Option<&str>,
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
                    return Err(ServiceError::new(
                        RpcErrorCode::InvalidArgument,
                        format!("Invalid MCP header name \"{trimmed}\""),
                    ));
                }
                if !is_valid_mcp_header_value(value) {
                    return Err(ServiceError::new(
                        RpcErrorCode::InvalidArgument,
                        format!("Invalid MCP header value for \"{trimmed}\""),
                    ));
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

    fn begin_connection(
        &self,
        id: i64,
        oauth: Option<watch::Sender<bool>>,
    ) -> ServiceResult<ConnectionAttempt> {
        let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
        let server = self.get_server(id)?;
        if oauth.is_some() && server.auth_kind != McpAuthKind::Oauth {
            return Err(ServiceError::new(
                RpcErrorCode::InvalidArgument,
                format!(
                    "MCP server \"{}\" does not use OAuth authentication",
                    server.name
                ),
            ));
        }
        if !server.enabled {
            return Err(ServiceError::new(
                RpcErrorCode::InvalidArgument,
                format!("MCP server \"{}\" is disabled", server.name),
            ));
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
        self.set_status(&server, McpConnectionState::Connecting, None);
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
        let result = self
            .open_connection(&server, lease.clone())
            .await
            .map_err(ConnectError::into_service);
        self.finish_connection(id, &lease, result, false)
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
                self.set_status(&server, McpConnectionState::Disconnected, None),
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
        self.finish_connection(id, &lease, result, true)
    }

    fn finish_connection(
        &self,
        id: i64,
        lease: &ConnectionLease,
        result: ServiceResult<(McpConnection, Vec<CachedTool>)>,
        oauth: bool,
    ) -> ServiceResult<McpServerStatus> {
        let mut leases = crate::lock_unpoisoned(&self.leases, "MCP leases");
        if !leases
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, lease))
        {
            drop(leases);
            if let Ok((connection, _)) = result {
                Self::close_detached(connection);
            }
            return Err(if oauth {
                oauth_cancelled()
            } else {
                ServiceError::new(RpcErrorCode::Conflict, "MCP connection was superseded")
            });
        }
        let server = self.get_server(id)?;
        match result {
            Ok((connection, tools)) => {
                if oauth {
                    self.mark_secret(id)?;
                }
                crate::lock_unpoisoned(&self.connections, "connections")
                    .insert(id, ActiveConnection { connection, tools });
                Ok(self.set_status(&server, McpConnectionState::Connected, None))
            }
            Err(error) => {
                leases.remove(&id);
                *crate::lock_unpoisoned(lease, "MCP lease") = false;
                if !oauth && error.code == RpcErrorCode::McpAuthRequired {
                    return Ok(self.set_status(
                        &server,
                        McpConnectionState::AuthRequired,
                        Some(error.message),
                    ));
                }
                self.set_status(
                    &server,
                    McpConnectionState::Error,
                    Some(error.message.clone()),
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
                out.push(McpToolInfo {
                    server_id: server.id,
                    qualified_name: format!("mcp_{prefix}__{}", tool.raw_name),
                    raw_name: tool.raw_name.clone(),
                    description: tool.description.clone(),
                    enabled: server.tool_policy.get(&tool.raw_name).copied() != Some(false),
                    input_schema: tool.input_schema.clone(),
                });
            }
        }
        Ok(out)
    }

    pub fn build_agent_tools(&self) -> ServiceResult<Vec<DynamicTool>> {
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
            let mut seen_names = std::collections::HashSet::new();
            for cached in &conn.tools {
                if server.tool_policy.get(&cached.raw_name).copied() == Some(false) {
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
                    // A remote server decides how large its results (text and structured
                    // content) and errors are; bound them before they reach the model.
                    tools.push(crate::output_cap::bounded_tool(dynamic));
                }
            }
        }
        Ok(tools)
    }

    pub fn import_servers_from_json(&self, raw: &str) -> ServiceResult<Vec<McpServerSummary>> {
        let import = parse_mcp_import_json(raw)
            .map_err(|error| ServiceError::new(RpcErrorCode::InvalidArgument, error.to_string()))?;
        let existing = self.list_servers()?;
        let mut seen_names: HashSet<String> =
            existing.iter().map(|item| item.name.clone()).collect();
        let mut seen_prefixes: HashSet<String> = existing
            .iter()
            .map(|item| normalize_mcp_prefix(&item.name))
            .collect();
        for input in &import.servers {
            let name = input.name.trim();
            if !seen_names.insert(name.to_owned()) {
                return Err(ServiceError::new(
                    RpcErrorCode::AlreadyExists,
                    format!("MCP server \"{name}\" already exists"),
                ));
            }
            let prefix = normalize_mcp_prefix(name);
            if !seen_prefixes.insert(prefix.clone()) {
                return Err(ServiceError::new(
                    RpcErrorCode::AlreadyExists,
                    format!("MCP server name \"{name}\" collides with prefix \"{prefix}\""),
                ));
            }
        }
        let mut created = Vec::with_capacity(import.servers.len());
        for input in import.servers {
            created.push(self.create_server(input)?);
        }
        Ok(created)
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
        // `block_in_place` panics on a current-thread runtime (`#[tokio::test]`).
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

    async fn open_connection(
        &self,
        server: &McpServerSummary,
        lease: ConnectionLease,
    ) -> Result<(McpConnection, Vec<CachedTool>), ConnectError> {
        let headers = {
            let current = crate::lock_unpoisoned(&lease, "MCP lease");
            if !*current {
                return Err(ServiceError::new(
                    RpcErrorCode::Conflict,
                    "MCP connection was superseded",
                )
                .into());
            }
            self.build_headers(server)?
        };
        let mut transport = StreamableHttpTransport::new(&server.url, headers);
        if server.auth_kind == McpAuthKind::Oauth {
            transport = transport.with_oauth(OAuthTransportAuth {
                db: self.db.clone(),
                secrets: self.secrets.clone(),
                server: server.clone(),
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
        let mut provider = self.oauth_provider(server).with_lease(lease.clone());
        provider.set_interactive(true);
        let (session, redirect) = oauth::start_callback_server(None).await?;
        provider.bind_expected_state(session.expected_state());
        provider.set_redirect_url(redirect.clone()).await;
        let challenge = match self.open_connection(server, lease.clone()).await {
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
        self.open_connection(server, lease)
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

    fn oauth_provider(&self, server: &McpServerSummary) -> McpOAuthProvider<'_> {
        McpOAuthProvider::new(
            server.id,
            server.name.clone(),
            server.client_id.clone(),
            &self.secrets,
            self.on_open_external.clone(),
        )
    }

    fn build_headers(&self, server: &McpServerSummary) -> ServiceResult<HeaderMap> {
        let ns = format!("mcp:{}", server.id);
        let mut headers = HeaderMap::new();
        match server.auth_kind {
            McpAuthKind::Token => {
                let token = self.secrets.get_secret(&ns, "token")?.ok_or_else(|| {
                    ServiceError::new(
                        RpcErrorCode::McpAuthRequired,
                        format!("Bearer token for \"{}\" is not configured", server.name),
                    )
                })?;
                insert_header(&mut headers, "Authorization", &format!("Bearer {token}"));
            }
            McpAuthKind::Headers => {
                let raw = self.secrets.get_secret(&ns, "headers")?.ok_or_else(|| {
                    ServiceError::new(
                        RpcErrorCode::McpAuthRequired,
                        format!("Headers for \"{}\" are not configured", server.name),
                    )
                })?;
                let parsed: BTreeMap<String, String> =
                    serde_json::from_str(&raw).unwrap_or_default();
                for (key, value) in parsed {
                    insert_header(&mut headers, &key, &value);
                }
            }
            McpAuthKind::None | McpAuthKind::Oauth => {}
        }
        Ok(headers)
    }

    fn set_status(
        &self,
        server: &McpServerSummary,
        state: McpConnectionState,
        last_error: Option<String>,
    ) -> McpServerStatus {
        crate::lock_unpoisoned(&self.states, "states").insert(
            server.id,
            RecordedState {
                state,
                last_error: last_error.clone(),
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
                return Err(ServiceError::new(
                    RpcErrorCode::AlreadyExists,
                    format!("MCP server \"{name}\" already exists"),
                ));
            }
            if normalize_mcp_prefix(&item.name) == prefix {
                return Err(ServiceError::new(
                    RpcErrorCode::AlreadyExists,
                    format!("MCP server name \"{name}\" collides with prefix \"{prefix}\""),
                ));
            }
        }
        Ok(())
    }
}

struct OAuthTransportAuth {
    db: LibraryDatabase,
    secrets: Arc<SecretStore>,
    server: McpServerSummary,
    lease: ConnectionLease,
    verified: tokio::sync::Mutex<Option<oauth::OAuthBinding>>,
    last_token: Mutex<Option<String>>,
}

fn oauth_cancelled() -> ServiceError {
    ServiceError::new(
        RpcErrorCode::McpOauthFailed,
        "OAuth authorization cancelled",
    )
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
    }

    async fn access_token(&self) -> ServiceResult<Option<String>> {
        if !*crate::lock_unpoisoned(&self.lease, "MCP lease") {
            return Err(ServiceError::new(
                RpcErrorCode::Conflict,
                "MCP connection was superseded",
            ));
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
        // Fast single-flight exit: if a concurrent request already rotated `previous_token`
        // to a fresh unexpired access token while we waited on `flight.lock`, return
        // immediately without repeating OAuth metadata discovery or `/token` POSTs!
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
            let description =
                sanitize_mcp_description(definition.description.as_deref().unwrap_or(""));
            let schema_value = definition.schema_as_json_value();
            let sanitized = to_json_schema(&schema_value);
            let object = sanitized.as_object().cloned().unwrap_or_default();
            let mut rebuilt = definition.clone();
            rebuilt.input_schema = Arc::new(object);
            rebuilt.description = (!description.is_empty()).then(|| description.clone().into());
            Some(CachedTool {
                raw_name,
                description,
                input_schema: sanitized,
                definition: rebuilt,
            })
        })
        .collect())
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
    // Strip control chars and Unicode bidirectional override characters.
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
    // Neutralize prompt-injection structural delimiters & role-spoofing markers.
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

/// The normalized MCP server URL, or why [`mcp_url_problem`] rejects it.
pub fn validate_mcp_url(raw_url: &str, allow_insecure_http: bool) -> ServiceResult<String> {
    let trimmed = raw_url.trim();
    let invalid = |message: String| ServiceError::new(RpcErrorCode::InvalidArgument, message);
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
        let mut seen = std::collections::HashSet::with_capacity(list.len());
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
        McpAuthKind::None => "none",
        McpAuthKind::Token => "token",
        McpAuthKind::Headers => "headers",
        McpAuthKind::Oauth => "oauth",
    }
}

fn parse_auth(raw: &str) -> McpAuthKind {
    match raw {
        "token" => McpAuthKind::Token,
        "headers" => McpAuthKind::Headers,
        "oauth" => McpAuthKind::Oauth,
        _ => McpAuthKind::None,
    }
}
