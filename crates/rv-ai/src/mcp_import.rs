//! Claude Desktop / Cursor MCP JSON import.
//!
//! Accepts `{ "mcpServers": { "<name>": { "url": "...", ... } } }` (or `mcp_servers`) and a
//! top-level array of the same server objects, each with a required `name`. Fields may be
//! camelCase or snake_case. Errors are typed so the settings UI can localize each one.

use std::collections::BTreeMap;

use rv_core::{CreateMcpServerInput, McpAuthKind, McpSecretInput};
use serde_json::Value;

use crate::url_policy::{UrlProblem, mcp_url_problem};

/// A parsed import: the document as pasted, and one create input per server in order.
#[derive(Debug, Clone, PartialEq)]
pub struct McpImport {
    pub document: Value,
    pub servers: Vec<CreateMcpServerInput>,
}

/// Why an MCP JSON import was rejected. `server` is the (trimmed) server name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpImportError {
    #[error("Paste claude_desktop_config.json or mcp.json")]
    Empty,
    #[error("Invalid JSON ({line}:{column})")]
    InvalidJson { line: usize, column: usize },
    #[error("{field} must be a JSON object.")]
    NotAnObject { field: String },
    #[error("Use a JSON object with mcpServers or an array of servers.")]
    UnsupportedShape,
    #[error("The import contains no MCP servers")]
    NoServers,
    #[error("Server name is required")]
    NameRequired,
    #[error("{server}: invalid URL ({problem:?})")]
    Url { server: String, problem: UrlProblem },
    #[error("{name}: invalid header name")]
    HeaderName { name: String },
    #[error("Header {name} must be a string.")]
    HeaderValue { name: String },
    #[error("Header {name} contains invalid control characters.")]
    HeaderValueInvalid { name: String },
    #[error("toolPolicy.{name} must be a boolean.")]
    ToolPolicyValue { name: String },
    #[error("{server}: clientSecret requires clientId")]
    ClientSecretWithoutClientId { server: String },
    #[error("{server}: Unknown authKind.")]
    UnknownAuthKind { server: String },
}

/// Header names accepted by the MCP form and the importer: ASCII letters, digits and `-`.
pub fn is_valid_mcp_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Header values accepted by the MCP importer and secret store: valid HTTP header
/// values with no CR, LF, or NUL control characters.
pub fn is_valid_mcp_header_value(value: &str) -> bool {
    !value.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
        && reqwest::header::HeaderValue::from_str(value).is_ok()
}

/// Parse Claude Desktop / Cursor MCP JSON into create inputs.
pub fn parse_mcp_import_json(raw: &str) -> Result<McpImport, McpImportError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(McpImportError::Empty);
    }
    let document: Value =
        serde_json::from_str(trimmed).map_err(|error| McpImportError::InvalidJson {
            line: error.line(),
            column: error.column(),
        })?;
    if let Some(servers) = document
        .get("mcpServers")
        .or_else(|| document.get("mcp_servers"))
    {
        let Some(map) = servers.as_object() else {
            return Err(McpImportError::NotAnObject {
                field: "mcpServers".to_owned(),
            });
        };
        let servers = map
            .iter()
            .map(|(name, server)| server_from_value(name, server))
            .collect::<Result<Vec<_>, _>>()?;
        if servers.is_empty() {
            return Err(McpImportError::NoServers);
        }
        return Ok(McpImport { document, servers });
    }
    let Some(items) = document.as_array() else {
        return Err(McpImportError::UnsupportedShape);
    };
    if items.is_empty() {
        return Err(McpImportError::NoServers);
    }
    let servers = items
        .iter()
        .map(|item| server_from_value(string_field(item, "name", "name").unwrap_or(""), item))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(McpImport { document, servers })
}

fn string_field<'a>(object: &'a Value, camel: &str, snake: &str) -> Option<&'a str> {
    object
        .get(camel)
        .or_else(|| object.get(snake))
        .and_then(Value::as_str)
}

fn bool_field(object: &Value, camel: &str, snake: &str) -> Option<bool> {
    object
        .get(camel)
        .or_else(|| object.get(snake))
        .and_then(Value::as_bool)
}

fn trimmed_field(object: &Value, camel: &str, snake: &str) -> Option<String> {
    string_field(object, camel, snake)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn headers_of(object: &Value) -> Result<BTreeMap<String, String>, McpImportError> {
    let Some(raw) = object.get("headers") else {
        return Ok(BTreeMap::new());
    };
    let Some(map) = raw.as_object() else {
        return Err(McpImportError::NotAnObject {
            field: "headers".to_owned(),
        });
    };
    let mut headers = BTreeMap::new();
    for (name, value) in map {
        if !is_valid_mcp_header_name(name) {
            return Err(McpImportError::HeaderName { name: name.clone() });
        }
        let Some(text) = value.as_str() else {
            return Err(McpImportError::HeaderValue { name: name.clone() });
        };
        if !is_valid_mcp_header_value(text) {
            return Err(McpImportError::HeaderValueInvalid { name: name.clone() });
        }
        headers.insert(name.clone(), text.to_owned());
    }
    Ok(headers)
}

fn tool_policy_of(object: &Value) -> Result<Option<BTreeMap<String, bool>>, McpImportError> {
    let Some(raw) = object
        .get("toolPolicy")
        .or_else(|| object.get("tool_policy"))
    else {
        return Ok(None);
    };
    let Some(map) = raw.as_object() else {
        return Err(McpImportError::NotAnObject {
            field: "toolPolicy".to_owned(),
        });
    };
    let mut policy = BTreeMap::new();
    for (name, value) in map {
        let Some(enabled) = value.as_bool() else {
            return Err(McpImportError::ToolPolicyValue { name: name.clone() });
        };
        policy.insert(name.clone(), enabled);
    }
    Ok(Some(policy))
}

fn server_from_value(name: &str, value: &Value) -> Result<CreateMcpServerInput, McpImportError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(McpImportError::NameRequired);
    }
    if !value.is_object() {
        return Err(McpImportError::NotAnObject {
            field: name.to_owned(),
        });
    }
    let server = || name.to_owned();
    let url = string_field(value, "url", "url")
        .unwrap_or("")
        .trim()
        .to_owned();
    let allow = bool_field(value, "allowInsecureHttp", "allow_insecure_http").unwrap_or(false);
    if let Some(problem) = mcp_url_problem(&url, allow) {
        return Err(McpImportError::Url {
            server: server(),
            problem,
        });
    }
    let headers = headers_of(value)?;
    let token = trimmed_field(value, "token", "token");
    let client_id = trimmed_field(value, "clientId", "client_id");
    let client_secret = trimmed_field(value, "clientSecret", "client_secret");
    if client_secret.is_some() && client_id.is_none() {
        return Err(McpImportError::ClientSecretWithoutClientId { server: server() });
    }
    let auth = match string_field(value, "authKind", "auth_kind")
        .map(|raw| raw.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("none") => McpAuthKind::None,
        Some("token" | "bearer") => McpAuthKind::Token,
        Some("headers") => McpAuthKind::Headers,
        Some("oauth") => McpAuthKind::Oauth,
        Some(_) => return Err(McpImportError::UnknownAuthKind { server: server() }),
        None if token.is_some() => McpAuthKind::Token,
        None if !headers.is_empty() => McpAuthKind::Headers,
        None if client_id.is_some() => McpAuthKind::Oauth,
        None => McpAuthKind::None,
    };
    let secret = (token.is_some() || !headers.is_empty() || client_secret.is_some()).then(|| {
        McpSecretInput {
            token,
            headers: (!headers.is_empty()).then_some(headers),
            client_secret,
        }
    });
    Ok(CreateMcpServerInput {
        name: name.to_owned(),
        url,
        enabled: bool_field(value, "enabled", "enabled"),
        tool_policy: tool_policy_of(value)?,
        auth_kind: Some(auth),
        client_id,
        allow_insecure_http: Some(allow),
        secret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_cursor_json_parses_objects_arrays_and_rejects_bad_secrets() {
        let parsed = parse_mcp_import_json(
            r#"{"mcpServers":{"music":{"url":"https://example.com/mcp","authKind":"token","token":"sekret","headers":{"X-Trace":"1"},"allowInsecureHttp":false,"enabled":true,"toolPolicy":{"lookup":true}}}}"#,
        )
        .expect("object")
        .servers;
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "music");
        assert_eq!(parsed[0].auth_kind, Some(McpAuthKind::Token));
        assert_eq!(
            parsed[0]
                .secret
                .as_ref()
                .and_then(|secret| secret.token.as_deref()),
            Some("sekret")
        );
        assert_eq!(
            parsed[0].tool_policy,
            Some(BTreeMap::from([("lookup".to_owned(), true)]))
        );
        let array = parse_mcp_import_json(
            r#"[{"name":" array-server ","url":"https://example.com/a","client_id":"id"}]"#,
        )
        .expect("array")
        .servers;
        assert_eq!(array[0].name, "array-server");
        assert_eq!(array[0].auth_kind, Some(McpAuthKind::Oauth));
        assert_eq!(array[0].secret, None);
    }

    #[test]
    fn each_rejection_has_its_own_variant() {
        let url = |server: &str, problem| McpImportError::Url {
            server: server.to_owned(),
            problem,
        };
        for (input, expected) in [
            ("  ", McpImportError::Empty),
            ("{", McpImportError::InvalidJson { line: 1, column: 1 }),
            ("{}", McpImportError::UnsupportedShape),
            ("[]", McpImportError::NoServers),
            (r#"{"mcpServers":{}}"#, McpImportError::NoServers),
            (
                r#"{"mcpServers":null}"#,
                McpImportError::NotAnObject {
                    field: "mcpServers".into(),
                },
            ),
            (
                r#"{"mcpServers":{" ":{"url":"https://example.test"}}}"#,
                McpImportError::NameRequired,
            ),
            (
                r#"{"mcpServers":{"s":1}}"#,
                McpImportError::NotAnObject { field: "s".into() },
            ),
            (r#"{"mcpServers":{"s":{}}}"#, url("s", UrlProblem::Required)),
            (
                r#"{"mcpServers":{"s":{"url":"http://example.test"}}}"#,
                url("s", UrlProblem::Insecure),
            ),
            (
                r#"{"mcpServers":{"s":{"url":"https://example.test","headers":{"Bad Name":"x"}}}}"#,
                McpImportError::HeaderName {
                    name: "Bad Name".into(),
                },
            ),
            (
                r#"{"mcpServers":{"s":{"url":"https://example.test","headers":{"X-Key":123}}}}"#,
                McpImportError::HeaderValue {
                    name: "X-Key".into(),
                },
            ),
            (
                r#"{"mcpServers":{"s":{"url":"https://example.test","headers":{"X-Key":"ok\r\nX-Injected: 1"}}}}"#,
                McpImportError::HeaderValueInvalid {
                    name: "X-Key".into(),
                },
            ),
            (
                r#"{"mcpServers":{"s":{"url":"https://example.test","headers":{"X-Key":"null\u0000byte"}}}}"#,
                McpImportError::HeaderValueInvalid {
                    name: "X-Key".into(),
                },
            ),
            (
                r#"{"mcpServers":{"s":{"url":"https://example.test","toolPolicy":{"tool":123}}}}"#,
                McpImportError::ToolPolicyValue {
                    name: "tool".into(),
                },
            ),
            (
                r#"{"mcpServers":{"s":{"url":"https://example.test","authKind":"oauth","clientSecret":"hidden"}}}"#,
                McpImportError::ClientSecretWithoutClientId { server: "s".into() },
            ),
            (
                r#"{"mcpServers":{"s":{"url":"https://example.test","authKind":"basic"}}}"#,
                McpImportError::UnknownAuthKind { server: "s".into() },
            ),
        ] {
            assert_eq!(parse_mcp_import_json(input), Err(expected), "{input}");
        }
    }

    #[test]
    fn header_names_and_values_reject_invalid_tokens_and_control_chars() {
        assert!(is_valid_mcp_header_name("X-Api-Key"));
        assert!(!is_valid_mcp_header_name("Bad Header"));
        assert!(!is_valid_mcp_header_name(""));
        assert!(!is_valid_mcp_header_name("X_Key"));
        assert!(!is_valid_mcp_header_name("Ключ"));

        assert!(is_valid_mcp_header_value("Bearer abc.123"));
        assert!(!is_valid_mcp_header_value("line1\r\nX-Evil: 1"));
        assert!(!is_valid_mcp_header_value("line1\nline2"));
        assert!(!is_valid_mcp_header_value("bad\0nul"));
        assert!(!is_valid_mcp_header_value("bad\x7fdel"));
    }

    #[test]
    fn auth_kind_accepts_case_insensitive_bearer_alias() {
        for kind in ["bearer", "BEARER", " Token "] {
            let parsed = parse_mcp_import_json(&format!(
                r#"{{"mcpServers":{{"s":{{"url":"https://example.test/mcp","authKind":"{kind}","token":"t"}}}}}}"#
            ))
            .expect("bearer alias");
            assert_eq!(parsed.servers[0].auth_kind, Some(McpAuthKind::Token));
        }
    }
}
