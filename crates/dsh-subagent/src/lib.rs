//! Subagent creation, child execution, control, and model-facing tools.
//!
//! The crate owns the Service Definition side of the subagent seam: a named
//! provider registry, a manager that runs each child as a real agent turn on its
//! own session, durable parent/child linkage (`subagent/descriptor` and
//! `subagent/catalog` session events), model-facing agent names and paths,
//! agent-to-agent messaging, discovery, input waiting, and cancellation.
//!
//! Child turns execute through [`dsh_agent_loop::LoopDependencies`] over the
//! existing [`dsh_agent_loop::AgentLoop`]; the loop itself is unchanged.
//!
//! # Wiring
//!
//! `dsh-cli::wiring` mounts the service: both providers
//! ([`ProviderProfile::spawn`] as `spawn`, [`ProviderProfile::fork`] as `fork`),
//! both delegation tools ([`DelegationToolConfig::spawn`] /
//! [`DelegationToolConfig::fork`]), and the shared control tools. The manager's
//! [`dsh_agent_loop::LoopDependencies`] are built over a
//! [`dsh_agent_loop::ToolRegistrySlot`] that the host publishes after
//! registering those tools, so children run over the same registry as the root
//! agent instead of a snapshot taken before they existed.

#![forbid(unsafe_code)]

mod assistant_output;
mod catalog;
mod depth;
mod descriptor;
mod error;
mod manager;
mod messages;
mod names;
mod tools;

pub use assistant_output::{
    AssistantOutputFold, final_assistant_output, join_assistant_stream_text,
};
pub use catalog::{
    CatalogMode, SUBAGENT_CATALOG_VERSION, SubagentCatalogEntry, catalog_entries, catalog_names,
    establish_catalog_child, establish_external_catalog_child,
};
pub use depth::{assert_subagent_max_depth, delegation_depth_of, resolve_child_depth};
pub use descriptor::{
    SUBAGENT_DESCRIPTOR_VERSION, SubagentDescriptor, SubagentDescriptorMode, descriptor_payload,
    fold_subagent_descriptor, snapshot_subagent_descriptor,
};
pub use error::{SubagentError, SubagentErrorCode, SubagentOutcome};
pub use manager::{
    ActivationReceipt, ActivationSpec, ChildActivity, DEFAULT_MAX_ACTIVE_SUBAGENTS,
    DEFAULT_MAX_DEPTH, DEFAULT_WAIT_TIMEOUT, Delivery, DescendantEntry, DiagnosticReason,
    InterruptAuthority, LifecycleSink, MemberNames, ProviderCapabilities, ProviderProfile,
    SeedPolicy, SubagentCapacity, SubagentLifecycle, SubagentManager, WaitOutcome,
};
pub use messages::{
    RESULT_DELIVERY_GUIDANCE, StopReason, SubagentResult, agent_message_content,
    agent_message_source, settlement_message, settlement_summary, with_result_delivery_guidance,
};
pub use names::{
    ROOT_AGENT_NAME, SiblingNameReservations, agent_address, is_agent_name, join_agent_path,
    parent_agent_path, quote,
};
pub use tools::{
    DELEGATION_RETIREMENT, DELEGATION_SECTION, DESCRIPTION_PARAMETER, DelegationToolConfig,
    InterruptAgentTool, ListAgentsTool, NAME_PARAMETER, SUBAGENT_DELEGATION_CONTEXT,
    SendMessageTool, SubagentTool, WaitAgentTool, delegation_depth_text, delegation_guidance_text,
    register_control_tools, register_delegation_tool, subagent_identity_text,
    validate_wait_timeout, wait_value,
};

/// Fork a child session seeded from a parent log prefix.
///
/// The child header records `parentSession`, `isSeeded`, and `seedLength`; the
/// next event is the inherited cut marker `session/end-seed {inherited:true}`.
pub fn fork_session(
    parent: &dsh_session::SessionArtifact,
    child_id: dsh_types::SessionId,
    inherited_event_count: Option<u64>,
) -> Result<dsh_session::SessionStore, dsh_session::SessionFormatError> {
    let total = parent.events.len() as u64;
    let cut = inherited_event_count.unwrap_or(total).min(total);
    let time = dsh_session::now_millis();
    let mut header = dsh_session::SessionHeader::new(child_id, time);
    header.parent_session = Some(parent.header.id.clone());
    header.is_seeded = true;
    header.seed_length = Some(cut);
    header.delegation_depth = parent.header.delegation_depth.saturating_add(1);
    header.cwd = parent.header.cwd.clone();
    header.origin = parent.header.origin.clone();
    header.agent_preset = parent.header.agent_preset.clone();
    let mut store = dsh_session::SessionStore::new(header);
    for event in parent.events.iter().take(cut as usize) {
        store.append_at(
            event.event_type.clone(),
            event.time,
            event.data.clone(),
            event.surface_op,
            event.source_event_seqs.clone(),
        )?;
    }
    store.append_at(
        "session/end-seed",
        time,
        serde_json::json!({"inherited": true}),
        None,
        Vec::new(),
    )?;
    Ok(store)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionArtifact;
    use std::fs;

    fn fixture() -> SessionArtifact {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../compat/fixtures/sessions/text-turn/session.v1.jsonl");
        let text = fs::read_to_string(path).expect("fixture");
        SessionArtifact::read_jsonl(&text).expect("reads")
    }

    #[test]
    fn forks_a_seeded_child() {
        let parent = fixture();
        let cut = 3u64;
        let child =
            fork_session(&parent, dsh_types::SessionId::new("child"), Some(cut)).expect("fork");
        let artifact = child.artifact();
        assert_eq!(
            artifact.header.parent_session.as_ref().unwrap().as_str(),
            parent.header.id.as_str()
        );
        assert!(artifact.header.is_seeded);
        assert_eq!(artifact.header.seed_length, Some(cut));
        assert_eq!(
            artifact.header.delegation_depth,
            parent.header.delegation_depth + 1
        );
        assert_eq!(artifact.events[cut as usize].event_type, "session/end-seed");
        assert_eq!(artifact.events[cut as usize].data["inherited"], true);
    }
}
