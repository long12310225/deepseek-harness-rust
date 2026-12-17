//! Sidecar tools projected into [`dsh_tools::ToolRegistry`].
//!
//! A plugin's tool body stays in the sidecar; Rust registers a forwarding
//! [`Tool`] for it. Registration is a value the caller installs and disposes
//! explicitly, and the sidecar stays authoritative: when a plugin disposes a
//! tool the bridge forwards `TOOL_NOT_FOUND` for it rather than calling a dead
//! definition.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolRegistry};
use serde_json::{Value, json};

use crate::client::SidecarClient;
use crate::error::BridgeError;
use crate::protocol::{self, PluginNotification, ToolDescriptor};

/// One tool whose body runs in the sidecar.
pub struct SidecarTool {
    descriptor: ToolDescriptor,
    client: Arc<SidecarClient>,
}

impl SidecarTool {
    /// Bind one descriptor to the running sidecar.
    #[must_use]
    pub fn new(descriptor: ToolDescriptor, client: Arc<SidecarClient>) -> Self {
        Self { descriptor, client }
    }

    /// The descriptor this tool forwards.
    #[must_use]
    pub fn descriptor(&self) -> &ToolDescriptor {
        &self.descriptor
    }

    fn invalid(&self, reason: &str) -> ToolError {
        ToolError::new(
            "PLUGIN_INVALID_RESULT",
            format!(
                "Tool \"{}\" returned an invalid result: {reason}",
                self.descriptor.name
            ),
        )
    }

    fn project_error(&self, error: &BridgeError) -> ToolError {
        if let BridgeError::Rpc(failure) = error {
            let detail = failure.data.as_ref().and_then(Value::as_object);
            let plugin_code = detail
                .and_then(|object| object.get("code"))
                .and_then(Value::as_str)
                .unwrap_or(match failure.code {
                    protocol::codes::TOOL_NOT_FOUND => "TOOL_NOT_FOUND",
                    _ => "PLUGIN_TOOL_FAILED",
                });
            let reason = detail
                .and_then(|object| object.get("reason"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut tool_error = ToolError::new(plugin_code.to_owned(), failure.message.clone());
            tool_error.reason = reason;
            return tool_error;
        }
        error.to_tool_error(&format!("tool \"{}\"", self.descriptor.name))
    }
}

#[async_trait]
impl Tool for SidecarTool {
    fn name(&self) -> &str {
        &self.descriptor.name
    }

    fn description(&self) -> &str {
        &self.descriptor.description
    }

    fn parameters(&self) -> Value {
        self.descriptor.parameters.clone()
    }

    fn output_schema(&self) -> Value {
        self.descriptor
            .output_schema
            .clone()
            .unwrap_or_else(|| json!({}))
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let session_id = context
            .session_id
            .clone()
            .or_else(|| {
                context
                    .session
                    .as_ref()
                    .map(|session| session.header().id.as_str().to_owned())
            })
            .filter(|id| !id.is_empty());
        let mut params = json!({
            "name": self.descriptor.name,
            "arguments": arguments,
            "callId": context.call_id,
        });
        if let Some(session_id) = session_id {
            params["sessionId"] = json!(session_id);
        }
        if let Some(agent_id) = context.agent_id.as_deref().filter(|id| !id.is_empty()) {
            params["agentId"] = json!(agent_id);
        }
        let outcome = tokio::select! {
            biased;
            () = context.signal.cancelled() => {
                return Err(ToolError::new("ABORTED", "tool call cancelled"));
            }
            outcome = self.client.request("tools/call", params) => outcome,
        };
        let result = outcome.map_err(|error| self.project_error(&error))?;
        let object = result
            .as_object()
            .ok_or_else(|| self.invalid("the result is not an object"))?;
        let value = object.get("value").cloned().unwrap_or(Value::Null);
        let content = object
            .get("content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| project_value(&value));
        Ok(ToolOutput {
            value,
            content,
            meta: object.get("meta").cloned(),
        })
    }
}

/// Project a canonical value into one text content block.
fn project_value(value: &Value) -> Vec<Value> {
    let text = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    vec![json!({"type": "text", "text": text})]
}

/// The live tool set the sidecar registered, updated by its notifications.
#[derive(Debug, Default)]
pub struct ToolSet {
    tools: Mutex<BTreeMap<String, ToolDescriptor>>,
    client: Option<Arc<SidecarClient>>,
}

impl ToolSet {
    /// Build a set from the handshake's initial registrations.
    #[must_use]
    pub fn new(client: Arc<SidecarClient>, descriptors: Vec<ToolDescriptor>) -> Self {
        let tools = descriptors
            .into_iter()
            .map(|tool| (tool.name.clone(), tool))
            .collect();
        Self {
            tools: Mutex::new(tools),
            client: Some(client),
        }
    }

    /// A detached set, for tests and for a bridge without a process.
    #[must_use]
    pub fn detached() -> Self {
        Self::default()
    }

    /// Current descriptors in name order.
    #[must_use]
    pub fn descriptors(&self) -> Vec<ToolDescriptor> {
        self.tools
            .lock()
            .map(|tools| tools.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Current names in stable order.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.tools
            .lock()
            .map(|tools| tools.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Apply one notification to the live set.
    pub fn apply(&self, notification: &PluginNotification) {
        let Ok(mut tools) = self.tools.lock() else {
            return;
        };
        match notification {
            PluginNotification::ToolRegistered(registered) => {
                tools.insert(registered.tool.name.clone(), registered.tool.clone());
            }
            PluginNotification::ToolDisposed(disposed) => {
                tools.remove(&disposed.name);
            }
            PluginNotification::PluginsChanged(_) | PluginNotification::Exited { .. } => {}
            _ => {}
        }
    }

    /// Register every live tool into `registry`.
    ///
    /// A tool whose JSON Schema is outside the registry's enforced subset is
    /// skipped and reported in [`ToolInstallation::failures`]; nothing is
    /// dropped silently.
    #[must_use]
    pub fn register_into(&self, registry: &ToolRegistry) -> ToolInstallation {
        let mut names = Vec::new();
        let mut failures = Vec::new();
        let Some(client) = self.client.clone() else {
            return ToolInstallation { names, failures };
        };
        for descriptor in self.descriptors() {
            let name = descriptor.name.clone();
            let tool = Arc::new(SidecarTool::new(descriptor, Arc::clone(&client)));
            match registry.register(tool) {
                Ok(()) => names.push(name),
                Err(reason) => failures.push((name, reason)),
            }
        }
        ToolInstallation { names, failures }
    }
}

/// What one `register_into` installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInstallation {
    names: Vec<String>,
    failures: Vec<(String, String)>,
}

impl ToolInstallation {
    /// Names registered in the registry.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Tools the registry refused, with the reason. Empty means every live tool was registered.
    #[must_use]
    pub fn failures(&self) -> &[(String, String)] {
        &self.failures
    }

    /// Remove the installed tools; returns how many were present.
    pub fn dispose(&self, registry: &ToolRegistry) -> usize {
        let mut removed = 0;
        for name in &self.names {
            if registry.remove(name).is_some() {
                removed += 1;
            }
        }
        removed
    }
}
