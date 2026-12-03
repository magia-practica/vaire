use std::path::{Path, PathBuf};

use serde_json::json;
use vaire::mcp::{McpClient, McpError};

const ALLOW: &[&str] = &["echo", "fail", "rpc_error"];

fn python() -> PathBuf {
    for name in ["python3", "python"] {
        // Require a successful run: on Windows `python3` can be the Microsoft Store
        // placeholder, which starts but exits non-zero.
        let ok = std::process::Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            return PathBuf::from(name);
        }
    }
    panic!("no python interpreter found");
}

async fn connect(log: &Path) -> McpClient {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_mcp.py");
    McpClient::connect_stdio_with(
        &python(),
        &[script.to_str().unwrap().to_string()],
        &[("VAIRE_FAKE_MCP_LOG".to_string(), log.to_str().unwrap().to_string())],
        ALLOW,
    )
    .await
    .expect("connect")
}

#[tokio::test]
async fn refuses_unlisted_tool() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.log");
    let client = connect(&log).await;

    let err = client.call("trash_meeting", json!({})).await.unwrap_err();
    assert!(matches!(err, McpError::NotAllowed), "got {err:?}");

    // The log must be live: an allowed call shows up, and the refused one never did.
    client.call("echo", json!({})).await.unwrap();
    let logged = std::fs::read_to_string(&log).expect("log exists after allowed call");
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines.len(), 1, "log: {logged}");
    assert!(lines[0].contains("\"echo\""), "log: {logged}");
    assert!(!logged.contains("trash_meeting"));
}

#[tokio::test]
async fn allowed_tool_returns_concatenated_text_and_tool_errors_map() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.log");
    let client = connect(&log).await;

    let out = client.call("echo", json!({"k": 1})).await.unwrap();
    assert_eq!(out, "a{\"k\": 1}");

    let err = client.call("fail", json!({})).await.unwrap_err();
    assert!(matches!(&err, McpError::Tool(m) if m == "boom"), "got {err:?}");
    // Tool text is reachable only through the accessor, never through Display or Debug.
    assert_eq!(err.tool_text(), Some("boom"));
    assert!(!format!("{err} {err:?}").contains("boom"));

    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(logged.lines().count(), 2);
}

/// A server that answers every HTTP request with the given raw status line.
async fn http_server_always(status: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let resp = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    url
}

#[tokio::test]
async fn http_403_maps_to_forbidden() {
    let url = http_server_always("403 Forbidden").await;
    let err = McpClient::connect_http(&url, "tok".into(), ALLOW).await.err().expect("should fail");
    assert!(matches!(err, McpError::Forbidden), "got {err:?}");
}

#[tokio::test]
async fn server_supplied_text_never_reaches_error_display_or_debug() {
    let dir = tempfile::tempdir().unwrap();
    let client = connect(&dir.path().join("calls.log")).await;
    let err = client.call("rpc_error", json!({})).await.unwrap_err();
    let shown = format!("{err} | {err:?}");
    assert!(!shown.contains("SECRET-MEETING-CONTENT"), "leaked: {shown}");
    assert!(matches!(err, McpError::Transport(_)), "got {err:?}");

    // The JSON-RPC error must not poison the connection or leak through a later tool error either.
    let err = client.call("fail", json!({})).await.unwrap_err();
    assert!(!format!("{err} {err:?}").contains("boom"));
}
