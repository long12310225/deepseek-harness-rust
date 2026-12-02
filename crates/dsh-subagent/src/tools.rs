//! The model-facing subagent tools: delegation, discovery, messaging, waiting,
//! and interruption.
//!
//! Stable model-visible text — tool names, descriptions, parameter
//! descriptions, rendered results, and diagnostics — mirrors the oracle byte
//! for byte. Dynamic state (concurrency limits, names, depths) is interpolated
//! where the oracle interpolates it.

use crate::error::SubagentError;
use crate::manager::{
    ActivationSpec, DEFAULT_WAIT_TIMEOUT, Delivery, InterruptAuthority, SubagentManager,
    WaitOutcome,
};
use crate::names::ROOT_AGENT_NAME;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Guidance section every delegation tool shares.
pub const DELEGATION_SECTION: &str = "tool:subagent";

/// Retirement notice for the delegation guidance section.
pub const DELEGATION_RETIREMENT: &str =
    "The subagent delegation tools are no longer available. Their instructions no longer apply.";

/// Fresh-child tool description (a provider that does not inherit the conversation).
const FRESH_DESCRIPTION: &str = "Delegate a self-contained task to a subagent (a separate agent that works in its own context) \
     to offload focused, independent work — research, a scoped implementation, an analysis — so it \
     does not consume this conversation's context. The subagent returns its result, not its \
     intermediate steps.";

/// Inherited-child tool description (a provider seeded with the conversation).
const INHERITED_DESCRIPTION: &str = "Delegate a task to a subagent that inherits this conversation: a child agent seeded with all \
     completed turns so far (it does not see the current in-flight turn). Use this when the subtask \
     builds on this conversation's context — a follow-up analysis, a review, a continuation — \
     without consuming this conversation's context for the work itself. You receive its result, not \
     its intermediate steps.";

/// Common delegation-tool suffix, appended after the provider wording.
const DELEGATION_SUFFIX: &str = " This tool starts an independently managed subagent and immediately returns its name. If you \
     are still online when it finishes, the runtime automatically delivers its completion notice. \
     The notice includes the final answer unless the child sent you a message just before finishing.";

/// Follow-up wording for a continuable backend.
const CONTINUABLE_SUFFIX: &str =
    " Use `send_message` to steer it while running or continue its conversation after it finishes.";

/// Follow-up wording for a one-shot backend.
const NOT_CONTINUABLE_SUFFIX: &str = " This backend does not accept follow-up messages.";

/// The `prompt` parameter description for a fresh child.
const FRESH_PROMPT_DESCRIPTION: &str = "The complete, self-contained task for the subagent. It does not share this conversation's \
     context, so include everything it needs.";

/// The `prompt` parameter description for an inherited child.
const INHERITED_PROMPT_DESCRIPTION: &str = "The task for the subagent. It already sees this conversation's completed turns, so build on \
     them freely and state only what is new.";

/// The `description` parameter description.
pub const DESCRIPTION_PARAMETER: &str = "A short (3-5 word) description of the delegated task, for display. Use the language of the \
     user's current request.";

/// The `name` parameter description.
pub const NAME_PARAMETER: &str = "Optional short name for the subagent, unique among the subagents you create: lower-case \
     letters, digits, and hyphens, starting with a letter, at most 32 characters; lead is reserved \
     for the root agent. Omitted names default to agent-1, agent-2, and so on.";

/// The delegation scope statement every in-process child receives.
pub const SUBAGENT_DELEGATION_CONTEXT: &str = "You are a delegated subagent: your permission scope was fixed when you were started and cannot \
     be widened from inside this session — operations that require approval are rejected \
     automatically. When the task needs access beyond that scope, do not retry the denied \
     operation; state the limitation in your reply so the delegating agent can handle it. Messages \
     from other agents begin with \"Agent <name> sent a message:\". Other user messages come from \
     the human user, who reads this conversation directly. You can still message other agents to \
     coordinate, but answer the human user in your reply.";

/// The shared delegation guidance section text.
#[must_use]
pub fn delegation_guidance_text(available: &[&str], max_active_subagents: usize) -> String {
    let names = available
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(" or ");
    format!(
        "Start independent delegations with {names} together in one assistant message and continue \
         useful work while they run. The concurrency limit of all the subagents is \
         {max_active_subagents}. When only waiting for their results remains, end your turn instead \
         of sleeping or polling; the next result starts a new turn. Collect the subagent results \
         required to complete the task before giving the user a final answer.\n\nBash, formatters, \
         code generators, and scripts can overwrite concurrent edits without conflict detection; \
         coordinate their changes explicitly. The agent integrating the work must review the final \
         diff and run relevant tests."
    )
}

/// The model-facing identity context for one live agent.
///
/// Team mode coordinates results through shared tasks, so only plain delegation
/// asks for a report.
#[must_use]
pub fn subagent_identity_text(
    self_name: &str,
    parent_name: Option<&str>,
    team_enabled: bool,
) -> String {
    let quote = |value: &str| Value::String(value.to_owned()).to_string();
    let mut identity = match parent_name {
        None => format!("You are the root agent. Your name is {}.", quote(self_name)),
        Some(parent) => format!(
            "You are a subagent delegated by agent {}.\nYour name is {}.\nThe root agent of your \
             collaboration tree is {}.",
            quote(parent),
            quote(self_name),
            quote(ROOT_AGENT_NAME)
        ),
    };
    let mut guidance = vec![
        "To message other agents, use send_message({ agent: \"<agent-name>\", message: \"...\" })."
            .to_owned(),
    ];
    if parent_name.is_some() && !team_enabled {
        guidance.push(
            "When you finish, use send_message to send a self-contained result to the agent that \
             delegated you. Message any agent as soon as a finding changes what it should do next; \
             sending a message does not end your turn."
                .to_owned(),
        );
    }
    guidance
        .push("Use list_agents({}) to find your collaborator agents and their names.".to_owned());
    identity.push_str("\n\n");
    identity.push_str(&guidance.join("\n"));
    identity
}

/// The depth context rendered once a member reaches its delegation cap.
#[must_use]
pub fn delegation_depth_text(tool_name: &str, depth: u64, max_depth: u64) -> Option<String> {
    if depth < max_depth {
        return None;
    }
    Some(format!(
        "Delegation depth for `{tool_name}`: current {depth}, maximum {max_depth}, remaining levels \
         0. Do not call `{tool_name}` at this depth; carry out the work directly."
    ))
}

fn output_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
        "required": required,
    })
}

fn object_parameters(properties: Value, required: &[&str]) -> Value {
    let mut schema = output_schema(properties, required);
    if let Some(object) = schema.as_object_mut() {
        object.remove("additionalProperties");
        if required.is_empty() {
            object.remove("required");
        }
    }
    schema
}

fn text(text: impl Into<String>) -> Value {
    json!({"type": "text", "text": text.into()})
}

fn tool_error(error: SubagentError) -> ToolError {
    ToolError::new(error.code.as_str(), error.message)
}

fn require_agent(context: &ToolContext, tool_name: &str) -> Result<String, ToolError> {
    context.agent_id.clone().ok_or_else(|| {
        ToolError::new(
            "TOOL_CONTEXT_UNAVAILABLE",
            format!("{tool_name} requires a calling agent (exec.agent was undefined)"),
        )
    })
}

/// Delegate one task to a child under a configured provider.
pub struct SubagentTool {
    manager: Arc<SubagentManager>,
    provider: String,
    tool_name: String,
    description: String,
    prompt_description: &'static str,
    max_depth: Option<u64>,
}

impl SubagentTool {
    /// Build one delegation tool for a registered provider.
    ///
    /// The provider's `inherits_parent_context` and continuation capability
    /// choose the wording; `max_depth` is the absolute recursion cap enforced
    /// at each start.
    #[must_use]
    pub fn new(
        manager: Arc<SubagentManager>,
        provider: impl Into<String>,
        tool_name: impl Into<String>,
        inherits_parent_context: bool,
        continuable: bool,
        max_depth: Option<u64>,
    ) -> Self {
        let mut description = String::from(if inherits_parent_context {
            INHERITED_DESCRIPTION
        } else {
            FRESH_DESCRIPTION
        });
        description.push_str(DELEGATION_SUFFIX);
        description.push_str(if continuable {
            CONTINUABLE_SUFFIX
        } else {
            NOT_CONTINUABLE_SUFFIX
        });
        Self {
            manager,
            provider: provider.into(),
            tool_name: tool_name.into(),
            description,
            prompt_description: if inherits_parent_context {
                INHERITED_PROMPT_DESCRIPTION
            } else {
                FRESH_PROMPT_DESCRIPTION
            },
            max_depth,
        }
    }

    /// The configured absolute delegation cap.
    #[must_use]
    pub fn max_depth(&self) -> Option<u64> {
        self.max_depth
    }
}

#[async_trait::async_trait]
impl Tool for SubagentTool {
    fn name(&self) -> &str {
        &self.tool_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        object_parameters(
            json!({
                "description": {"type": "string", "description": DESCRIPTION_PARAMETER},
                "name": {"type": "string", "description": NAME_PARAMETER},
                "prompt": {"type": "string", "description": self.prompt_description},
            }),
            &["description", "prompt"],
        )
    }

    fn output_schema(&self) -> Value {
        output_schema(
            json!({
                "kind": {"type": "string", "const": "activation"},
                "name": {"type": "string"},
            }),
            &["kind", "name"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        // The diagnostic is pinned by the delegation tool, not parameterized by
        // its configured name.
        let parent = context.agent_id.clone().ok_or_else(|| {
            ToolError::new(
                "TOOL_CONTEXT_UNAVAILABLE",
                "subagent tool requires a calling agent (exec.agent was undefined)",
            )
        })?;
        let session = context.session.clone().ok_or_else(|| {
            ToolError::new(
                "TOOL_CONTEXT_UNAVAILABLE",
                format!("{} requires a calling agent session", self.tool_name),
            )
        })?;
        let prompt = arguments["prompt"].as_str().unwrap_or_default();
        let label = arguments["description"].as_str().unwrap_or_default();
        self.manager.attach_agent(&parent, session.clone());
        let receipt = self
            .manager
            .start_activation(ActivationSpec {
                provider: self.provider.clone(),
                parent_id: parent,
                parent_session: session,
                label: label.to_owned(),
                name: arguments["name"].as_str().map(str::to_owned),
                prompt: vec![text(prompt)],
                max_depth: self.max_depth,
                cwd: None,
                signal: context.signal.clone(),
                delivery: Delivery::Parent,
            })
            .await
            .map_err(tool_error)?;
        Ok(ToolOutput {
            value: json!({"kind": "activation", "name": receipt.name}),
            content: vec![text(format!("started subagent {}", receipt.name))],
            meta: Some(json!({"kind": "activation", "name": receipt.name})),
        })
    }
}

/// Discover the caller's entire subagent tree.
pub struct ListAgentsTool {
    manager: Arc<SubagentManager>,
}

impl ListAgentsTool {
    /// Build the discovery tool.
    #[must_use]
    pub fn new(manager: Arc<SubagentManager>) -> Self {
        Self { manager }
    }
}

#[async_trait::async_trait]
impl Tool for ListAgentsTool {
    fn name(&self) -> &str {
        "list_agents"
    }

    fn description(&self) -> &str {
        "List your entire subagent tree: the root agent and all reachable continuable descendants, \
         including yourself. Shared capacity reports running/limit; do not spawn more agents when \
         capacity is limited. Rows carry names, descriptions, and status. A descendant's name is its \
         path from the root, such as reviewer/checker. You can message any other agent in the \
         subagent tree. running means it is working; inactive means no turn is executing; it does \
         not indicate task completion, success, or failure. corrupt, unsupported, or unavailable \
         means this row's own descendants could not be read; the row itself is still a member you \
         can message. While you remain active, you will be notified when a direct child finishes; \
         there is no need to keep checking its status. Use send_message to continue the conversation."
    }

    fn parameters(&self) -> Value {
        object_parameters(json!({}), &[])
    }

    fn output_schema(&self) -> Value {
        output_schema(
            json!({
                "running": {"type": "integer"},
                "limit": {"type": "integer"},
                "agents": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "name": {"type": "string"},
                            "status": {
                                "type": "string",
                                "enum": ["running", "inactive", "corrupt", "unsupported", "unavailable"],
                            },
                            "description": {"type": "string"},
                        },
                        "required": ["name", "status"],
                    },
                },
            }),
            &["running", "limit", "agents"],
        )
    }

    async fn execute(
        &self,
        _arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let parent = require_agent(context, "list_agents")?;
        if let Some(session) = context.session.clone() {
            self.manager.attach_agent(&parent, session);
        }
        let root = self.manager.root_of(&parent).map_err(tool_error)?;
        let descendants = self.manager.list_descendants(&root).map_err(tool_error)?;
        let capacity = self.manager.capacity_of(&parent);
        let mut agents = vec![json!({
            "name": ROOT_AGENT_NAME,
            "status": self.manager.activity_of(&root).as_str(),
            "description": "root agent",
        })];
        for entry in &descendants {
            if let Some(reason) = entry.diagnostic {
                agents.push(json!({"name": entry.path.clone().unwrap_or_else(|| entry.id.clone()), "status": reason.as_str()}));
                continue;
            }
            let mut row = json!({
                "name": entry.path.clone().unwrap_or_else(|| entry.id.clone()),
                "status": entry.activity.as_str(),
            });
            if let Some(label) = &entry.label {
                row["description"] = json!(label);
            }
            agents.push(row);
        }
        let mut lines = vec![format!(
            "Subagent capacity: running={}, limit={}",
            capacity.running, capacity.limit
        )];
        for agent in &agents {
            let name = agent["name"].as_str().unwrap_or_default();
            let status = agent["status"].as_str().unwrap_or_default();
            match agent.get("description").and_then(Value::as_str) {
                Some(description) => lines.push(format!("{name} [{status}] — {description}")),
                None => lines.push(format!("{name} [{status}]")),
            }
        }
        Ok(ToolOutput {
            value: json!({
                "running": capacity.running,
                "limit": capacity.limit,
                "agents": agents,
            }),
            content: vec![text(lines.join("\n"))],
            meta: None,
        })
    }
}

/// Send one message to another agent in the caller's tree.
pub struct SendMessageTool {
    manager: Arc<SubagentManager>,
}

impl SendMessageTool {
    /// Build the messaging tool.
    #[must_use]
    pub fn new(manager: Arc<SubagentManager>) -> Self {
        Self { manager }
    }
}

#[async_trait::async_trait]
impl Tool for SendMessageTool {
    fn name(&self) -> &str {
        "send_message"
    }

    fn description(&self) -> &str {
        "Send a message to an agent. A working agent receives it at its next step; an idle agent \
         starts a new turn with it. Returns delivery confirmation."
    }

    fn parameters(&self) -> Value {
        object_parameters(
            json!({
                "agent": {
                    "type": "string",
                    "description": "The name of another agent in your subagent tree, as shown by list_agents.",
                },
                "message": {"type": "string", "description": "The message to deliver to the agent."},
            }),
            &["agent", "message"],
        )
    }

    fn output_schema(&self) -> Value {
        output_schema(json!({"messageId": {"type": "string"}}), &["messageId"])
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let sender = require_agent(context, "send_message")?;
        if let Some(session) = context.session.clone() {
            self.manager.attach_agent(&sender, session);
        }
        let target = arguments["agent"].as_str().unwrap_or_default();
        let message = arguments["message"].as_str().unwrap_or_default();
        let target_id = self
            .manager
            .resolve_name(&sender, target, &context.signal)
            .await
            .map_err(tool_error)?;
        let message_id = self
            .manager
            .send_message(&sender, &target_id, vec![text(message)])
            .await
            .map_err(tool_error)?;
        Ok(ToolOutput {
            value: json!({"messageId": message_id}),
            content: vec![text(format!("message delivered to agent {target}"))],
            meta: None,
        })
    }
}

/// Wait for input at the caller's next step.
pub struct WaitAgentTool {
    manager: Arc<SubagentManager>,
}

impl WaitAgentTool {
    /// Build the input-wait tool.
    #[must_use]
    pub fn new(manager: Arc<SubagentManager>) -> Self {
        Self { manager }
    }
}

#[async_trait::async_trait]
impl Tool for WaitAgentTool {
    fn name(&self) -> &str {
        "wait_agent"
    }

    fn description(&self) -> &str {
        "Wait for input at your next step, including agent messages, completion notifications, and \
         user steering. Returns immediately if new input is pending. `timedOut: false` means new \
         input is pending. Pending input is delivered to the model after code execution finishes."
    }

    fn parameters(&self) -> Value {
        object_parameters(
            json!({
                "timeout_ms": {
                    "type": "integer",
                    "description": "Wait duration in milliseconds, from 10000 through 3600000. Defaults to 30000.",
                },
            }),
            &[],
        )
    }

    fn output_schema(&self) -> Value {
        output_schema(json!({"timedOut": {"type": "boolean"}}), &["timedOut"])
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let timeout_ms =
            validate_wait_timeout(arguments.get("timeout_ms").and_then(Value::as_u64))?;
        let Some(agent) = context.agent_id.clone() else {
            return Err(ToolError::new(
                "WAIT_UNAVAILABLE",
                "wait_agent requires a calling agent",
            ));
        };
        if let Some(session) = context.session.clone() {
            self.manager.attach_agent(&agent, session);
        }
        let outcome = self
            .manager
            .wait_for_input(
                &agent,
                Duration::from_millis(timeout_ms),
                &context.signal,
                &context.call_id,
            )
            .await
            .map_err(tool_error)?;
        let value = outcome.value();
        Ok(ToolOutput {
            value: value.clone(),
            content: vec![text(value.to_string())],
            meta: None,
        })
    }
}

/// Ask a subagent to stop its current work.
pub struct InterruptAgentTool {
    manager: Arc<SubagentManager>,
}

impl InterruptAgentTool {
    /// Build the interruption tool.
    #[must_use]
    pub fn new(manager: Arc<SubagentManager>) -> Self {
        Self { manager }
    }
}

#[async_trait::async_trait]
impl Tool for InterruptAgentTool {
    fn name(&self) -> &str {
        "interrupt_agent"
    }

    fn description(&self) -> &str {
        "Ask a subagent to stop its current work. This call returns without waiting for it to stop. \
         You can continue a local subagent's conversation later with send_message. External \
         executions stop permanently and cannot receive follow-ups. Subagents it started will keep \
         running."
    }

    fn parameters(&self) -> Value {
        object_parameters(
            json!({
                "agent": {
                    "type": "string",
                    "description": "The name of an agent created under you: your direct child or a deeper descendant.",
                },
            }),
            &["agent"],
        )
    }

    fn output_schema(&self) -> Value {
        output_schema(json!({"accepted": {"type": "boolean"}}), &["accepted"])
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = require_agent(context, "interrupt_agent")?;
        if let Some(session) = context.session.clone() {
            self.manager.attach_agent(&caller, session);
        }
        let target = arguments["agent"].as_str().unwrap_or_default();
        let target_id = self
            .manager
            .resolve_name(&caller, target, &context.signal)
            .await
            .map_err(tool_error)?;
        self.manager
            .interrupt(
                &target_id,
                &InterruptAuthority::Ancestor { agent_id: caller },
            )
            .map_err(tool_error)?;
        Ok(ToolOutput {
            value: json!({"accepted": true}),
            content: vec![text(format!("interrupt requested for agent {target}"))],
            meta: None,
        })
    }
}

/// Configuration for one delegation-tool instance.
#[derive(Clone, Debug)]
pub struct DelegationToolConfig {
    /// Registered provider the tool delegates to.
    pub provider: String,
    /// Model-facing tool name (`subagent`, `subagent_fork`, ...).
    pub tool_name: String,
    /// Whether the provider seeds the child with the conversation.
    pub inherits_parent_context: bool,
    /// Whether the child accepts follow-up messages.
    pub continuable: bool,
    /// Absolute delegation-depth cap; `None` leaves the cap to the provider.
    pub max_depth: Option<u64>,
}

impl DelegationToolConfig {
    /// The bundle's spawn instance: `subagent`, depth 1.
    #[must_use]
    pub fn spawn() -> Self {
        Self {
            provider: "spawn".to_owned(),
            tool_name: "subagent".to_owned(),
            inherits_parent_context: false,
            continuable: true,
            max_depth: Some(crate::manager::DEFAULT_MAX_DEPTH),
        }
    }

    /// The bundle's fork instance: `subagent_fork`, depth 1.
    #[must_use]
    pub fn fork() -> Self {
        Self {
            provider: "fork".to_owned(),
            tool_name: "subagent_fork".to_owned(),
            inherits_parent_context: true,
            continuable: true,
            max_depth: Some(crate::manager::DEFAULT_MAX_DEPTH),
        }
    }
}

/// Register one delegation tool instance.
pub fn register_delegation_tool(
    registry: &mut dsh_tools::ToolRegistry,
    manager: Arc<SubagentManager>,
    config: &DelegationToolConfig,
) -> Result<(), String> {
    registry.register(Arc::new(SubagentTool::new(
        manager,
        config.provider.clone(),
        config.tool_name.clone(),
        config.inherits_parent_context,
        config.continuable,
        config.max_depth,
    )))
}

/// Register the shared control tools: discovery, messaging, waiting, and
/// optionally interruption.
pub fn register_control_tools(
    registry: &mut dsh_tools::ToolRegistry,
    manager: Arc<SubagentManager>,
    interrupt: bool,
) -> Result<(), String> {
    registry.register(Arc::new(ListAgentsTool::new(manager.clone())))?;
    registry.register(Arc::new(SendMessageTool::new(manager.clone())))?;
    registry.register(Arc::new(WaitAgentTool::new(manager.clone())))?;
    if interrupt {
        registry.register(Arc::new(InterruptAgentTool::new(manager)))?;
    }
    Ok(())
}

/// Validate one `wait_agent` value the way the oracle's argument check does.
pub fn validate_wait_timeout(timeout_ms: Option<u64>) -> Result<u64, ToolError> {
    let timeout_ms = timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT.as_millis() as u64);
    if !(10_000..=3_600_000).contains(&timeout_ms) {
        return Err(ToolError::new(
            "WAIT_INVALID_TIMEOUT",
            "timeout_ms must be an integer from 10000 through 3600000",
        ));
    }
    Ok(timeout_ms)
}

/// The model-facing value of one wait outcome.
pub fn wait_value(outcome: WaitOutcome) -> Value {
    outcome.value()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_are_pinned() {
        let fresh = format!("{FRESH_DESCRIPTION}{DELEGATION_SUFFIX}{CONTINUABLE_SUFFIX}");
        assert!(fresh.starts_with(
            "Delegate a self-contained task to a subagent (a separate agent that works in its own context) to offload"
        ));
        assert!(
            fresh.contains(
                "— research, a scoped implementation, an analysis — so it does not consume"
            )
        );
        assert!(fresh.contains("immediately returns its name."));
        assert!(fresh.contains("just before finishing. Use `send_message` to steer it"));
        assert!(
            INHERITED_DESCRIPTION
                .starts_with("Delegate a task to a subagent that inherits this conversation")
        );
        assert_eq!(
            NOT_CONTINUABLE_SUFFIX,
            " This backend does not accept follow-up messages."
        );
    }

    #[test]
    fn delegation_guidance_names_each_tool() {
        let text = delegation_guidance_text(&["subagent", "subagent_fork"], 8);
        assert!(text.starts_with(
            "Start independent delegations with `subagent` or `subagent_fork` together in one assistant message"
        ));
        assert!(text.contains("The concurrency limit of all the subagents is 8."));
        assert!(text.contains("end your turn instead of sleeping or polling"));
    }

    #[test]
    fn identity_text_covers_root_and_child() {
        assert_eq!(
            subagent_identity_text("lead", None, false),
            "You are the root agent. Your name is \"lead\".\n\nTo message other agents, use \
             send_message({ agent: \"<agent-name>\", message: \"...\" }).\nUse list_agents({}) to \
             find your collaborator agents and their names."
        );
        let child = subagent_identity_text("agent-1", Some("lead"), false);
        assert!(child.starts_with(
            "You are a subagent delegated by agent \"lead\".\nYour name is \"agent-1\".\nThe root agent of your collaboration tree is \"lead\"."
        ));
        assert!(child.contains("When you finish, use send_message"));
        let team = subagent_identity_text("agent-1", Some("lead"), true);
        assert!(!team.contains("When you finish, use send_message"));
    }

    #[test]
    fn depth_text_appears_only_at_the_cap() {
        assert_eq!(delegation_depth_text("subagent", 0, 1), None);
        assert_eq!(
            delegation_depth_text("subagent", 1, 1).as_deref(),
            Some(
                "Delegation depth for `subagent`: current 1, maximum 1, remaining levels 0. Do not \
                 call `subagent` at this depth; carry out the work directly."
            )
        );
    }
}
