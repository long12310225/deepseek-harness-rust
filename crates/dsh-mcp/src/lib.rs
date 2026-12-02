//! Minimal MCP stdio client: initialize, list tools, and call tools.

#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// One MCP server launch configuration.
#[derive(Clone, Debug)]
pub struct McpConfig {
    /// Server name used in diagnostics.
    pub name: String,
    /// Executable.
    pub command: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Environment additions.
    pub env: BTreeMap<String, String>,
}

/// One discovered MCP tool.
#[derive(Clone, Debug, PartialEq)]
pub struct McpTool {
    /// Tool name.
    pub name: String,
    /// Description.
    pub description: String,
    /// JSON Schema for arguments.
    pub input_schema: Value,
}

/// MCP client failure.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// Process launch failed.
    #[error("mcp launch: {0}")]
    Launch(#[from] std::io::Error),
    /// Wire framing or JSON failed.
    #[error("mcp wire: {0}")]
    Wire(String),
    /// The server returned a JSON-RPC error.
    #[error("mcp server error: {0}")]
    Server(String),
    /// The connection closed.
    #[error("mcp connection closed")]
    Closed,
}

/// A connected stdio MCP server.
pub struct McpClient {
    #[allow(dead_code)]
    name: String,
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

impl McpClient {
    /// Launch and initialize one server.
    pub async fn connect(config: &McpConfig) -> Result<Self, McpError> {
        let mut command = Command::new(&config.command);
        command
            .args(&config.args)
            .envs(&config.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or(McpError::Closed)?;
        let stdout = child.stdout.take().ok_or(McpError::Closed)?;
        let mut client = Self {
            name: config.name.clone(),
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
            next_id: 1,
        };
        client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "deepseek-harness-rust", "version": "0.1.0"},
                }),
            )
            .await?;
        client
            .notify("notifications/initialized", json!({}))
            .await?;
        Ok(client)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        let line = json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string();
        self.stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .map_err(|error| McpError::Wire(error.to_string()))?;
        self.stdin
            .flush()
            .await
            .map_err(|error| McpError::Wire(error.to_string()))
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        let line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        self.stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .map_err(|error| McpError::Wire(error.to_string()))?;
        self.stdin
            .flush()
            .await
            .map_err(|error| McpError::Wire(error.to_string()))?;
        loop {
            let Some(line) = self
                .lines
                .next_line()
                .await
                .map_err(|error| McpError::Wire(error.to_string()))?
            else {
                return Err(McpError::Closed);
            };
            let value: Value =
                serde_json::from_str(&line).map_err(|error| McpError::Wire(error.to_string()))?;
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(McpError::Server(error.to_string()));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// List tools advertised by the server.
    pub async fn list_tools(&mut self) -> Result<Vec<McpTool>, McpError> {
        let result = self.request("tools/list", json!({})).await?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(tools
            .into_iter()
            .filter_map(|tool| {
                Some(McpTool {
                    name: tool.get("name")?.as_str()?.to_owned(),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    input_schema: tool.get("inputSchema").cloned().unwrap_or(Value::Null),
                })
            })
            .collect())
    }

    /// Call one tool by name.
    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, McpError> {
        self.request("tools/call", json!({"name": name, "arguments": arguments}))
            .await
    }

    /// Stop the server.
    pub async fn close(mut self) -> Result<(), McpError> {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn node() -> String {
        std::env::var("NODE").unwrap_or_else(|_| "node".to_owned())
    }

    #[tokio::test]
    async fn initializes_lists_and_calls_tools() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("mock-server.mjs");
        let mut client = McpClient::connect(&McpConfig {
            name: "mock".to_owned(),
            command: node(),
            args: vec![script.to_string_lossy().into_owned()],
            env: BTreeMap::new(),
        })
        .await
        .expect("connect");
        let tools = client.list_tools().await.expect("list");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");
        let result = client
            .call_tool("echo", json!({"text": "hello"}))
            .await
            .expect("call");
        assert_eq!(result["content"][0]["text"], "hello");
        client.close().await.expect("close");
    }
}
