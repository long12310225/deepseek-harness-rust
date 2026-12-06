//! Sidecar-backed `commands` namespace.
//!
//! The bridge owns the plugin command registry and dispatch; this adapter maps
//! descriptors to the client shape and turns bridge failures into command
//! failures (D-124).

use std::sync::Arc;

use async_trait::async_trait;
use dsh_plugin_bridge::{BridgeError, PluginBridge};
use serde_json::{Value, json};

use dsh_web::{CommandFailure, CommandSource};

/// The bridge-backed command registry.
pub struct BridgeCommands {
    bridge: Option<Arc<PluginBridge>>,
}

impl std::fmt::Debug for BridgeCommands {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BridgeCommands")
            .field("composed", &self.bridge.is_some())
            .finish()
    }
}

impl BridgeCommands {
    /// Build the registry from an optional bridge.
    #[must_use]
    pub fn new(bridge: Option<&Arc<PluginBridge>>) -> Self {
        Self {
            bridge: bridge.cloned(),
        }
    }
}

#[async_trait]
impl CommandSource for BridgeCommands {
    fn list(&self) -> Vec<Value> {
        let Some(bridge) = &self.bridge else {
            return Vec::new();
        };
        let mut commands: Vec<Value> = bridge
            .commands()
            .into_iter()
            .map(|command| {
                let mut value = json!({
                    "name": command.name,
                    "description": command.description,
                });
                if let Some(input) = command.input {
                    value["input"] = input;
                }
                value
            })
            .collect();
        commands.sort_by(|left, right| {
            left.get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .cmp(
                    right
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )
        });
        commands
    }

    async fn execute(&self, name: &str, raw_input: &str) -> Result<Value, CommandFailure> {
        let Some(bridge) = &self.bridge else {
            return Err(CommandFailure::new(
                "gateway/invocation-unavailable",
                "no command registry is composed",
                json!({}),
            ));
        };
        bridge
            .execute_command(name, raw_input)
            .await
            .map_err(|error| match &error {
                BridgeError::Rpc(failure)
                    if failure.message.to_lowercase().contains("not found")
                        || failure.message.to_lowercase().contains("unknown command") =>
                {
                    CommandFailure::new(
                        "commands/not-found",
                        format!("command {name:?} is not registered"),
                        json!({ "name": name }),
                    )
                }
                other => CommandFailure::new("gateway/internal", other.to_string(), json!({})),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_bridge_is_an_empty_unavailable_registry() {
        let commands = BridgeCommands::new(None);
        assert!(CommandSource::list(&commands).is_empty());
        let error = CommandSource::execute(&commands, "help", "")
            .await
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
