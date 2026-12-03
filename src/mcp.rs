//! MCP client with a hard tool allowlist. Every call is checked client-side
//! before anything is sent, so write tools are unreachable by construction.

use std::path::Path;

use rmcp::model::{CallToolRequestParams, ContentBlock, ClientConfig};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;

/// Errors never display server-supplied text: tool error text, JSON-RPC messages and HTTP bodies
/// may echo meeting content, and these errors end up in logs. `Transport` holds only a fixed string.
#[derive(thiserror::Error)]
pub enum McpError {
    #[error("tool is not on the allowlist")]
    NotAllowed,
    /// The tool reported an error. Raw text is available only through `tool_text()`.
    #[error("the tool reported an error")]
    Tool(String),
    #[error("mcp transport: {0}")]
    Transport(&'static str),
    #[error("the MCP server refused access (HTTP 403)")]
    Forbidden,
}

impl McpError {
    /// The raw text of a tool error, for a non-logged decision only. Never put it in a message.
    pub fn tool_text(&self) -> Option<&str> {
        match self {
            McpError::Tool(t) => Some(t),
            _ => None,
        }
    }
}

impl std::fmt::Debug for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            McpError::NotAllowed => f.write_str("NotAllowed"),
            McpError::Tool(_) => f.write_str("Tool(<redacted>)"),
            McpError::Transport(m) => write!(f, "Transport({m:?})"),
            McpError::Forbidden => f.write_str("Forbidden"),
        }
    }
}

pub struct McpClient {
    service: RunningService<RoleClient, ClientConfig>,
    allow: &'static [&'static str],
}

/// rmcp's `StreamableHttpError::UnexpectedServerResponse` Display prefix for a non-success status
/// (rmcp 3.12.1, `transport/common/reqwest/streamable_http_client.rs`: "HTTP {status}: {body}").
const FORBIDDEN_MARKER: &str = "unexpected server response: HTTP 403";

/// Whether `text` carries rmcp's 403 marker followed by a non-digit (so not "HTTP 4031").
fn is_forbidden_text(text: &str) -> bool {
    text.match_indices(FORBIDDEN_MARKER)
        .any(|(i, m)| !text[i + m.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// Maps an rmcp error to a fixed string. Only the 403 marker is read from the text, never kept.
fn transport_err(e: impl std::fmt::Display, fixed: &'static str) -> McpError {
    // rmcp does not expose a typed 403 (only 429/5xx are classified), so match its stable prefix.
    if is_forbidden_text(&e.to_string()) {
        return McpError::Forbidden;
    }
    McpError::Transport(fixed)
}

fn init_err(e: rmcp::service::ClientInitializeError) -> McpError {
    use rmcp::service::ClientInitializeError as E;
    let fixed = match &e {
        E::ConnectionClosed(_) => "connection closed",
        _ => "initialize failed",
    };
    transport_err(e, fixed)
}

fn call_err(e: rmcp::service::ServiceError) -> McpError {
    use rmcp::service::ServiceError as E;
    let fixed = match &e {
        E::TransportClosed => "connection closed",
        E::TransportSend(_) => "send failed",
        E::Timeout { .. } => "request timed out",
        _ => "request failed",
    };
    transport_err(e, fixed)
}

impl McpClient {
    pub async fn connect_http(
        url: &str,
        bearer: String,
        allow: &'static [&'static str],
    ) -> Result<Self, McpError> {
        let config = StreamableHttpClientTransportConfig::with_uri(url.to_string()).auth_header(bearer);
        let transport = StreamableHttpClientTransport::from_config(config);
        let service = ClientConfig::default().serve(transport).await.map_err(init_err)?;
        Ok(Self { service, allow })
    }

    pub async fn connect_stdio(
        program: &Path,
        allow: &'static [&'static str],
    ) -> Result<Self, McpError> {
        Self::connect_stdio_with(program, &[], &[], allow).await
    }

    /// Like `connect_stdio`, with arguments and extra environment variables.
    pub async fn connect_stdio_with(
        program: &Path,
        args: &[String],
        env: &[(String, String)],
        allow: &'static [&'static str],
    ) -> Result<Self, McpError> {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let transport = TokioChildProcess::new(cmd).map_err(|e| transport_err(e, "connect failed"))?;
        let service = ClientConfig::default().serve(transport).await.map_err(init_err)?;
        Ok(Self { service, allow })
    }

    /// Calls `tool` and returns the concatenated text content blocks.
    pub async fn call(&self, tool: &str, args: Value) -> Result<String, McpError> {
        if !self.allow.contains(&tool) {
            return Err(McpError::NotAllowed);
        }
        let mut params = CallToolRequestParams::new(tool.to_string());
        match args {
            Value::Object(map) => params.arguments = Some(map),
            Value::Null => {}
            _ => return Err(McpError::Transport("tool arguments must be a JSON object")),
        }
        let result = self.service.call_tool(params).await.map_err(call_err)?;
        let text: String = result
            .content
            .iter()
            .filter_map(|c: &ContentBlock| c.as_text().map(|t| t.text.as_str()))
            .collect();
        if result.is_error == Some(true) {
            return Err(McpError::Tool(text));
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_needs_the_rmcp_unexpected_response_prefix() {
        let is_forbidden = |s: &str| matches!(transport_err(s, "x"), McpError::Forbidden);
        assert!(is_forbidden("unexpected server response: HTTP 403: nope"));
        assert!(is_forbidden("transport error: unexpected server response: HTTP 403"));
        // A bare "HTTP 403" elsewhere in the text (for example echoed content) is not a refusal.
        assert!(!is_forbidden("Client error: HTTP 403 appears in a title"));
        assert!(!is_forbidden("unexpected server response: HTTP 404: HTTP 403 in body"));
        assert!(!is_forbidden("unexpected server response: HTTP 4031"));
    }
}
