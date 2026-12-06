//! Subagent manager: provider registry, child activations, model-facing names,
//! agent-to-agent messaging, discovery, and input waiting.
//!
//! One child turn runs through the existing [`LoopDependencies`] over the
//! child's own session. The manager owns admission, naming, result capture,
//! settlement notification, cancellation, and resource release; the agent loop
//! stays unchanged.

use crate::assistant_output::final_assistant_output;
use crate::catalog::{CatalogMode, catalog_entries, catalog_names};
use crate::descriptor::{descriptor_payload, snapshot_subagent_descriptor};
use crate::error::{SubagentError, SubagentErrorCode, SubagentOutcome};
use crate::messages::{
    StopReason, SubagentResult, agent_message_content, agent_message_source, settlement_message,
};
use crate::names::{
    ROOT_AGENT_NAME, SiblingNameReservations, agent_address, is_agent_name, join_agent_path, quote,
};
use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{LoopConfig, LoopDependencies, LoopError};
use dsh_session::{SessionEvent, SessionHandle, SessionHeader, SessionStore, now_millis};
use dsh_types::{FinishReason, SessionId};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Default simultaneous child activations per subagent tree.
pub const DEFAULT_MAX_ACTIVE_SUBAGENTS: usize = 8;
/// Default delegation-depth cap.
pub const DEFAULT_MAX_DEPTH: u64 = 1;
/// Default `wait_agent` wait.
pub const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// How a provider seeds a new child's conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeedPolicy {
    /// Fresh child with no inherited turns.
    Fresh,
    /// Child seeded with the parent's completed-turn prefix.
    CompletedTurnPrefix,
}

/// Start-time features a provider supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderCapabilities {
    /// Child provider/model/reasoning/token overrides are supported.
    pub agent_options: bool,
    /// An independent agent preset may be selected.
    pub agent_preset: bool,
    /// A structured output schema may be requested.
    pub output_schema: bool,
    /// The provider enforces a delegation-depth cap.
    pub depth_limit: bool,
}

impl Default for ProviderCapabilities {
    fn default() -> Self {
        Self {
            agent_options: true,
            agent_preset: true,
            output_schema: true,
            depth_limit: true,
        }
    }
}

/// One registered child transport.
#[derive(Clone, Debug)]
pub struct ProviderProfile {
    /// Registry name.
    pub name: String,
    /// Whether the child sees the parent's completed-turn prefix.
    pub inherits_parent_context: bool,
    /// Whether the child is a resumable conversation.
    pub continuable: bool,
    /// Capabilities the transport supports.
    pub capabilities: ProviderCapabilities,
    /// How the child's conversation is seeded.
    pub seed: SeedPolicy,
}

impl ProviderProfile {
    /// The in-process spawn provider: fresh context, continuable.
    #[must_use]
    pub fn spawn(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            inherits_parent_context: false,
            continuable: true,
            capabilities: ProviderCapabilities::default(),
            seed: SeedPolicy::Fresh,
        }
    }

    /// The in-process fork provider: seeded with the parent's completed turns.
    #[must_use]
    pub fn fork(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            inherits_parent_context: true,
            continuable: true,
            capabilities: ProviderCapabilities {
                agent_preset: false,
                ..ProviderCapabilities::default()
            },
            seed: SeedPolicy::CompletedTurnPrefix,
        }
    }
}

/// Where an activation's result is delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Notify the model through the parent's session.
    Parent,
    /// Only return the result to the caller.
    Caller,
}

/// One requested child activation.
#[derive(Clone, Debug)]
pub struct ActivationSpec {
    /// Registered provider name.
    pub provider: String,
    /// The delegating agent's identity.
    pub parent_id: String,
    /// The delegating agent's own session, used for the durable catalog and seed.
    pub parent_session: SessionHandle,
    /// Short task label retained in cataloged child membership.
    pub label: String,
    /// Requested name, unique among the parent's children.
    pub name: Option<String>,
    /// Initial task blocks.
    pub prompt: Vec<Value>,
    /// Optional absolute delegation-depth cap.
    pub max_depth: Option<u64>,
    /// Initial child directory; relative paths resolve against the manager's root.
    pub cwd: Option<PathBuf>,
    /// Cancellation before publication.
    pub signal: CancellationToken,
    /// Result delivery policy.
    pub delivery: Delivery,
}

/// Published identities of one accepted activation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationReceipt {
    /// The child's durable Session identity.
    pub child_id: String,
    /// The child's model-facing name.
    pub name: String,
    /// The accepted initial inbox message.
    pub message_id: String,
}

/// Occupied slots and the configured limit of one subagent tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubagentCapacity {
    /// Occupied slots; excludes the root.
    pub running: usize,
    /// Configured maximum.
    pub limit: usize,
}

/// Model-facing names of one tree member and its direct creator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberNames {
    /// `lead` for the root, the full path for a named descendant, else the id.
    pub self_name: String,
    /// The direct creator's name by the same rule; absent for the root.
    pub parent: Option<String>,
}

/// Authority under which a child control operation is admitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InterruptAuthority {
    /// A trusted host operation.
    User,
    /// An exact live ancestor in the target's creation ancestry.
    Ancestor {
        /// The ancestor agent's identity.
        agent_id: String,
    },
}

/// Whether a discovered child is inside a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildActivity {
    /// A turn is executing.
    Running,
    /// No turn is executing.
    Inactive,
}

impl ChildActivity {
    /// Stable wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Inactive => "inactive",
        }
    }
}

/// Why one branch of a descendant listing could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticReason {
    /// The child catalog read found invalid or conflicting Session data.
    Corrupt,
    /// The child catalog could not be read.
    Unavailable,
    /// The parent catalog records an unknown child mode.
    Unsupported,
}

impl DiagnosticReason {
    /// Stable wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Corrupt => "corrupt",
            Self::Unavailable => "unavailable",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One discovered descendant row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DescendantEntry {
    /// The child's durable Session identity.
    pub id: String,
    /// The catalog parent that recorded this child.
    pub parent_id: String,
    /// Edge distance from the requested root; direct children are `1`.
    pub depth: u64,
    /// Slash-separated names from the root, absent when any link is unnamed.
    pub path: Option<String>,
    /// Recorded execution mode.
    pub mode: CatalogMode,
    /// Recorded creation label.
    pub label: Option<String>,
    /// Whether the child is inside a turn.
    pub activity: ChildActivity,
    /// Whether the child catalog contains a direct child.
    pub has_children: bool,
    /// Read failure for this branch, replacing the child row when present.
    pub diagnostic: Option<DiagnosticReason>,
}

/// Whether one input wait returned new input or timed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitOutcome {
    /// New input is pending.
    Input,
    /// The wait duration elapsed with no new input.
    TimedOut,
}

impl WaitOutcome {
    /// The model-facing result value.
    #[must_use]
    pub fn value(self) -> Value {
        json!({"timedOut": matches!(self, Self::TimedOut)})
    }
}

/// Observe-only lifecycle edge published for one child residency epoch.
#[derive(Clone, Debug, PartialEq)]
pub enum SubagentLifecycle {
    /// A child activation was published.
    Start {
        /// Identity shared with the pair's end edge.
        run_id: u64,
        /// Provider recorded when the child was created.
        provider: String,
        /// Durable direct creator.
        parent_session_id: String,
        /// The child's identity.
        id: String,
        /// Whether this activation owns a local Agent.
        local: bool,
    },
    /// A child activation settled.
    End {
        /// Identity shared with the pair's start edge.
        run_id: u64,
        /// Provider recorded when the child was created.
        provider: String,
        /// Durable direct creator.
        parent_session_id: String,
        /// The child's identity.
        id: String,
        /// Whether this activation owned a local Agent.
        local: bool,
        /// The terminal stop reason.
        stop_reason: StopReason,
        /// The child's final assistant output, when it produced one.
        last_assistant_message: Option<Vec<Value>>,
    },
}

/// Lifecycle observer installed on the manager.
pub type LifecycleSink = Arc<dyn Fn(SubagentLifecycle) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildStatus {
    Running,
    Idle,
}

#[derive(Debug)]
struct ChildInput {
    content: Vec<Value>,
    source: Value,
}

#[derive(Debug, Default)]
struct InboxState {
    pending: Vec<String>,
    version: u64,
    sender: Option<tokio::sync::watch::Sender<u64>>,
}

impl InboxState {
    fn sender(&mut self) -> tokio::sync::watch::Sender<u64> {
        self.sender
            .get_or_insert_with(|| tokio::sync::watch::channel(0).0)
            .clone()
    }

    fn insert(&mut self, id: &str) {
        self.pending.push(id.to_owned());
        self.version += 1;
        let version = self.version;
        self.sender().send_replace(version);
    }
}

#[derive(Clone, Debug)]
struct ReportedInput {
    root_call_id: String,
    ids: BTreeSet<String>,
}

/// The manager-owned fields of one resident child, without its run resources.
#[derive(Clone, Debug)]
struct ChildSummary {
    root_id: String,
    continuable: bool,
}

#[derive(Debug)]
struct ChildEntry {
    child_id: String,
    path: String,
    name: String,
    label: String,
    provider: String,
    parent_id: String,
    ancestors: Vec<String>,
    root_id: String,
    continuable: bool,
    status: ChildStatus,
    created_seq: u64,
    run_id: u64,
    session: SessionHandle,
    inbox: mpsc::UnboundedSender<ChildInput>,
    turn: Arc<Mutex<Option<CancellationToken>>>,
    join: Option<tokio::task::JoinHandle<()>>,
    omit_closing_text: bool,
}

impl ChildEntry {
    fn summary(&self) -> ChildSummary {
        ChildSummary {
            root_id: self.root_id.clone(),
            continuable: self.continuable,
        }
    }
}

#[derive(Default)]
struct ManagerState {
    providers: BTreeMap<String, ProviderProfile>,
    sessions: BTreeMap<String, SessionHandle>,
    children: BTreeMap<String, ChildEntry>,
    names: SiblingNameReservations,
    inboxes: BTreeMap<String, InboxState>,
    reported: BTreeMap<String, ReportedInput>,
    running_roots: BTreeSet<String>,
    created_seq: u64,
    next_run: u64,
    draining: bool,
}

/// Owns subagent providers, activations, names, messaging, and discovery.
pub struct SubagentManager {
    inner: Mutex<ManagerState>,
    deps: LoopDependencies,
    loop_template: LoopConfig,
    max_active: usize,
    lifecycle: Mutex<Option<LifecycleSink>>,
    settled: tokio::sync::Notify,
}

impl std::fmt::Debug for SubagentManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SubagentManager")
            .field("max_active", &self.max_active)
            .finish()
    }
}

impl SubagentManager {
    /// Build one manager over process-lifetime loop dependencies.
    #[must_use]
    pub fn new(deps: LoopDependencies, loop_template: LoopConfig, max_active: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ManagerState::default()),
            deps,
            loop_template,
            max_active,
            lifecycle: Mutex::new(None),
            settled: tokio::sync::Notify::new(),
        })
    }

    /// Maximum simultaneous child activations in one tree.
    #[must_use]
    pub fn max_active_subagents(&self) -> usize {
        self.max_active
    }

    /// Install the lifecycle observer, replacing any previous one.
    pub fn set_lifecycle_sink(&self, sink: LifecycleSink) {
        *lock(&self.lifecycle) = Some(sink);
    }

    /// Register one child transport.
    pub fn register_provider(&self, profile: ProviderProfile) -> SubagentOutcome<()> {
        let mut state = lock(&self.inner);
        if state.providers.contains_key(&profile.name) {
            return Err(SubagentError::new(
                SubagentErrorCode::DuplicateProvider,
                format!("subagent provider {:?} is already registered", profile.name),
            ));
        }
        state.providers.insert(profile.name.clone(), profile);
        Ok(())
    }

    /// The registered profile for one provider name.
    #[must_use]
    pub fn provider(&self, name: &str) -> Option<ProviderProfile> {
        lock(&self.inner).providers.get(name).cloned()
    }

    /// Record the live Agent behind one identity and its session.
    ///
    /// Tools call this before every operation because the manager addresses
    /// tree members by identity.
    pub fn attach_agent(&self, agent_id: &str, session: SessionHandle) {
        lock(&self.inner)
            .sessions
            .insert(agent_id.to_owned(), session);
    }

    /// The live child's session, when the child is resident.
    #[must_use]
    pub fn child_session(&self, child_id: &str) -> Option<SessionHandle> {
        lock(&self.inner)
            .children
            .get(child_id)
            .map(|child| child.session.clone())
    }

    /// The live child's model-facing name, when the child is resident.
    #[must_use]
    pub fn child_name(&self, child_id: &str) -> Option<String> {
        lock(&self.inner)
            .children
            .get(child_id)
            .map(|child| child.name.clone())
    }

    /// Whether any descendant of `agent_id` is still running a turn.
    #[must_use]
    pub fn subtree_running(&self, agent_id: &str) -> bool {
        fn busy(state: &ManagerState, parent: &str) -> bool {
            state.children.values().any(|child| {
                child.parent_id == parent
                    && (child.status == ChildStatus::Running || busy(state, &child.child_id))
            })
        }
        busy(&lock(&self.inner), agent_id)
    }

    /// Wait until no descendant of `agent_id` is running.
    ///
    /// # Errors
    /// [`SubagentErrorCode::Cancelled`] when the caller stops waiting.
    pub async fn wait_for_subtree_settlement(
        &self,
        agent_id: &str,
        signal: &CancellationToken,
    ) -> SubagentOutcome<()> {
        loop {
            if !self.subtree_running(agent_id) {
                return Ok(());
            }
            tokio::select! {
                () = self.settled.notified() => {}
                () = signal.cancelled() => {
                    return Err(SubagentError::new(
                        SubagentErrorCode::Cancelled,
                        "caller stopped waiting for the subagent tree",
                    ));
                }
            }
        }
    }

    /// Record whether one live agent is currently inside a turn.
    ///
    /// The host drives root turns, so the manager cannot infer them; discovery
    /// reports the value recorded here.
    pub fn set_agent_running(&self, agent_id: &str, running: bool) {
        let mut state = lock(&self.inner);
        if running {
            state.running_roots.insert(agent_id.to_owned());
        } else {
            state.running_roots.remove(agent_id);
        }
    }

    /// Whether one known agent is inside a turn.
    #[must_use]
    pub fn activity_of(&self, agent_id: &str) -> ChildActivity {
        let state = lock(&self.inner);
        if let Some(child) = state.children.get(agent_id) {
            return if child.status == ChildStatus::Running {
                ChildActivity::Running
            } else {
                ChildActivity::Inactive
            };
        }
        if state.running_roots.contains(agent_id) {
            ChildActivity::Running
        } else {
            ChildActivity::Inactive
        }
    }

    /// Resolve the live subagent tree root of one live member.
    pub fn root_of(&self, caller: &str) -> SubagentOutcome<String> {
        let state = lock(&self.inner);
        if let Some(root) = root_of_locked(&state, caller) {
            Ok(root)
        } else if state.children.contains_key(caller) {
            Err(SubagentError::new(
                SubagentErrorCode::Unauthorized,
                "agent has no active runtime owner",
            ))
        } else {
            Err(SubagentError::new(
                SubagentErrorCode::Unauthorized,
                "subagent tree access requires the exact live caller",
            ))
        }
    }

    /// Observe the shared capacity of the caller's subagent tree.
    #[must_use]
    pub fn capacity_of(&self, caller: &str) -> SubagentCapacity {
        let state = lock(&self.inner);
        let running = root_of_locked(&state, caller).map_or(0, |root| {
            state
                .children
                .values()
                .filter(|child| child.root_id == root && child.status == ChildStatus::Running)
                .count()
        });
        SubagentCapacity {
            running,
            limit: self.max_active,
        }
    }

    /// Report the model-facing names of a live member and its direct creator.
    pub fn names_of(&self, agent: &str) -> SubagentOutcome<MemberNames> {
        let state = lock(&self.inner);
        let root = root_of_locked(&state, agent).ok_or_else(|| {
            SubagentError::new(
                SubagentErrorCode::Unauthorized,
                "subagent tree access requires the exact live caller",
            )
        })?;
        if root == agent {
            return Ok(MemberNames {
                self_name: ROOT_AGENT_NAME.to_owned(),
                parent: None,
            });
        }
        let Some(child) = state.children.get(agent) else {
            return Err(SubagentError::new(
                SubagentErrorCode::Unauthorized,
                "agent has no active runtime owner",
            ));
        };
        let parent_id = child
            .ancestors
            .last()
            .cloned()
            .unwrap_or_else(|| child.parent_id.clone());
        let parent_path = if parent_id == root {
            Some(String::new())
        } else {
            state
                .children
                .get(&parent_id)
                .map(|parent| parent.path.clone())
        };
        Ok(MemberNames {
            self_name: child.name.clone(),
            parent: Some(agent_address(parent_path.as_deref(), &parent_id)),
        })
    }

    /// Resolve a model-supplied agent reference within the caller's tree.
    pub async fn resolve_name(
        &self,
        caller: &str,
        name: &str,
        signal: &CancellationToken,
    ) -> SubagentOutcome<String> {
        let root = self.root_of(caller)?;
        if name == ROOT_AGENT_NAME {
            return Ok(root);
        }
        if let Some(resolved) = self.resolve_agent_path(&root, name, signal).await? {
            return Ok(resolved);
        }
        if name.contains('/') {
            return Err(SubagentError::new(
                SubagentErrorCode::AgentNameNotFound,
                format!(
                    "agent name {} was not found in this subagent tree; use list_agents to see the names",
                    quote(name)
                ),
            ));
        }
        Ok(name.to_owned())
    }

    async fn resolve_agent_path(
        &self,
        root: &str,
        name: &str,
        signal: &CancellationToken,
    ) -> SubagentOutcome<Option<String>> {
        let segments: Vec<&str> = name.split('/').collect();
        if segments.is_empty() || !segments.iter().all(|segment| is_agent_name(segment)) {
            return Ok(None);
        }
        let mut current = root.to_owned();
        for (index, segment) in segments.iter().enumerate() {
            if signal.is_cancelled() {
                return Err(SubagentError::new(
                    SubagentErrorCode::Cancelled,
                    "subagent listing was cancelled",
                ));
            }
            let found = {
                let state = lock(&self.inner);
                state
                    .children
                    .values()
                    .find(|child| {
                        child.parent_id == current
                            && (child.name == *segment
                                || child.path.rsplit('/').next() == Some(*segment))
                    })
                    .map(|child| (child.child_id.clone(), child.continuable))
            };
            let Some((child_id, continuable)) = found else {
                return Ok(None);
            };
            let last = index + 1 == segments.len();
            if !last && !continuable {
                return Ok(None);
            }
            current = child_id;
        }
        Ok(Some(current))
    }

    /// Start one child activation under a reserved identity and name.
    pub async fn start_activation(
        self: &Arc<Self>,
        spec: ActivationSpec,
    ) -> SubagentOutcome<ActivationReceipt> {
        let profile = self.provider(&spec.provider).ok_or_else(|| {
            SubagentError::new(
                SubagentErrorCode::NoProvider,
                format!("no subagent provider registered for {:?}", spec.provider),
            )
        })?;
        crate::depth::assert_subagent_max_depth(spec.max_depth)
            .map_err(|message| SubagentError::new(SubagentErrorCode::InvalidDepth, message))?;
        if spec.signal.is_cancelled() {
            return Err(SubagentError::new(
                SubagentErrorCode::Cancelled,
                "the delegation was cancelled",
            ));
        }
        self.attach_agent(&spec.parent_id, spec.parent_session.clone());
        let root_id = self.root_of(&spec.parent_id)?;
        let (ancestors, parent_path) = {
            let state = lock(&self.inner);
            let mut ancestors = state
                .children
                .get(&spec.parent_id)
                .map(|parent| parent.ancestors.clone())
                .unwrap_or_default();
            let parent_path = if root_id == spec.parent_id {
                Some(String::new())
            } else {
                state
                    .children
                    .get(&spec.parent_id)
                    .map(|parent| parent.path.clone())
            };
            ancestors.push(spec.parent_id.clone());
            (ancestors, parent_path)
        };
        let committed: BTreeSet<String> =
            catalog_names(&catalog_entries(&spec.parent_session.snapshot().events));
        let name = {
            let mut state = lock(&self.inner);
            state
                .names
                .reserve(&spec.parent_id, &committed, spec.name.as_deref())?
        };
        let parent_id = spec.parent_id.clone();
        let result = self
            .start_named(spec, profile, root_id, ancestors, parent_path, &name)
            .await;
        lock(&self.inner).names.release(&parent_id, &name);
        result
    }

    async fn start_named(
        self: &Arc<Self>,
        spec: ActivationSpec,
        profile: ProviderProfile,
        root_id: String,
        ancestors: Vec<String>,
        parent_path: Option<String>,
        name: &str,
    ) -> SubagentOutcome<ActivationReceipt> {
        let path =
            join_agent_path(parent_path.as_deref(), Some(name)).unwrap_or_else(|| name.to_owned());
        let (created_seq, run_id) = {
            let mut state = lock(&self.inner);
            if state.draining {
                return Err(SubagentError::new(
                    SubagentErrorCode::Draining,
                    "subagents are draining; the operation was not admitted",
                ));
            }
            let running = state
                .children
                .values()
                .filter(|child| child.root_id == root_id && child.status == ChildStatus::Running)
                .count();
            if running >= self.max_active {
                return Err(SubagentError::new(
                    SubagentErrorCode::ActivationLimitReached,
                    format!(
                        "subagent limit reached (active child limit: {}); wait for an existing child to \
                         finish or complete this work with the current agents",
                        self.max_active
                    ),
                ));
            }
            state.created_seq += 1;
            state.next_run += 1;
            (state.created_seq, state.next_run)
        };
        let parent_header = spec.parent_session.header();
        let child_depth =
            crate::depth::resolve_child_depth(parent_header.delegation_depth, spec.max_depth)?;
        let child_id = uuid::Uuid::new_v4().to_string();
        let seed = match profile.seed {
            SeedPolicy::Fresh => None,
            SeedPolicy::CompletedTurnPrefix => completed_turn_prefix(&spec.parent_session),
        };
        let store = build_child_session(
            &parent_header,
            &child_id,
            child_depth,
            &profile.name,
            &spec.label,
            seed.as_deref(),
        )?;
        let child_header = store.artifact().header.clone();
        let session = SessionHandle::new(store);
        let (inbox, receiver) = mpsc::unbounded_channel();
        let turn = Arc::new(Mutex::new(None));
        let child_name = agent_address(Some(&path), &child_id);
        let parent_name = agent_address(parent_path.as_deref(), &spec.parent_id);
        let mut prompt = agent_message_content(&parent_name, &spec.prompt);
        if spec.delivery == Delivery::Parent {
            prompt = crate::messages::with_result_delivery_guidance(prompt);
        }
        let message_id = uuid::Uuid::new_v4().to_string();
        let first_input = ChildInput {
            content: prompt,
            source: agent_message_source(&spec.parent_id),
        };
        {
            let mut state = lock(&self.inner);
            if state.children.contains_key(&child_id) {
                return Err(SubagentError::new(
                    SubagentErrorCode::DuplicateChild,
                    format!("subagent {child_id:?} already exists"),
                ));
            }
            state.sessions.insert(child_id.clone(), session.clone());
            state.children.insert(
                child_id.clone(),
                ChildEntry {
                    child_id: child_id.clone(),
                    path,
                    name: child_name.clone(),
                    label: spec.label.clone(),
                    provider: profile.name.clone(),
                    parent_id: spec.parent_id.clone(),
                    ancestors,
                    root_id: root_id.clone(),
                    continuable: profile.continuable,
                    status: ChildStatus::Idle,
                    created_seq,
                    run_id,
                    session: session.clone(),
                    inbox,
                    turn: turn.clone(),
                    join: None,
                    omit_closing_text: false,
                },
            );
        }
        crate::catalog::establish_catalog_child(
            &spec.parent_session,
            &child_header,
            &spec.label,
            name,
        )
        .map_err(|error| {
            SubagentError::new(SubagentErrorCode::PersistenceUnavailable, error.to_string())
        })?;
        let mut loop_template = self.loop_template.clone();
        if let Some(cwd) = &spec.cwd {
            loop_template.working_dir = if cwd.is_absolute() {
                cwd.clone()
            } else {
                loop_template.working_dir.join(cwd)
            };
        } else if let Some(cwd) = &child_header.cwd {
            loop_template.working_dir = PathBuf::from(cwd);
        }
        let agent = Agent::new(AgentId::new(child_id.clone()), session);
        let manager = Arc::clone(self);
        let run_child_id = child_id.clone();
        let handle = tokio::spawn(run_child(
            manager,
            run_child_id,
            agent,
            receiver,
            loop_template,
            turn,
        ));
        {
            let mut state = lock(&self.inner);
            if let Some(child) = state.children.get_mut(&child_id) {
                child.join = Some(handle);
            }
        }
        self.emit(SubagentLifecycle::Start {
            run_id,
            provider: profile.name.clone(),
            parent_session_id: spec.parent_id.clone(),
            id: child_id.clone(),
            local: true,
        });
        {
            let state = lock(&self.inner);
            if let Some(child) = state.children.get(&child_id) {
                let _ = child.inbox.send(first_input);
            }
        }
        Ok(ActivationReceipt {
            child_id,
            name: child_name,
            message_id,
        })
    }

    /// Deliver one model-authored message to another member of the tree.
    pub async fn send_message(
        &self,
        sender: &str,
        target_id: &str,
        content: Vec<Value>,
    ) -> SubagentOutcome<String> {
        if sender == target_id {
            return Err(SubagentError::new(
                SubagentErrorCode::Unauthorized,
                "send_message requires another agent in the subagent tree",
            ));
        }
        let root = self.root_of(sender)?;
        if self.draining() {
            return Err(SubagentError::new(
                SubagentErrorCode::Draining,
                "subagents are draining; the operation was not admitted",
            ));
        }
        let sender_name = self.names_of(sender)?.self_name;
        let blocks = agent_message_content(&sender_name, &content);
        let source = agent_message_source(sender);
        let message_id = uuid::Uuid::new_v4().to_string();
        if target_id == root {
            let session = lock(&self.inner).sessions.get(target_id).cloned();
            let Some(session) = session else {
                return Err(SubagentError::new(
                    SubagentErrorCode::NotResumable,
                    format!("subagent {target_id:?} is unavailable"),
                ));
            };
            session
                .append_user_message(message_id.clone(), blocks, source)
                .map_err(|error| {
                    SubagentError::new(SubagentErrorCode::PersistenceUnavailable, error.to_string())
                })?;
            self.record_input(target_id, &message_id);
            return Ok(message_id);
        }
        let target = {
            let state = lock(&self.inner);
            state.children.get(target_id).map(ChildEntry::summary)
        };
        let Some(target) = target else {
            return Err(SubagentError::new(
                SubagentErrorCode::NotResumable,
                format!("subagent {target_id:?} is unavailable"),
            ));
        };
        if target.root_id != root {
            return Err(SubagentError::new(
                SubagentErrorCode::Unauthorized,
                "target belongs to another subagent tree",
            ));
        }
        if !target.continuable {
            return Err(SubagentError::new(
                SubagentErrorCode::NotContinuable,
                format!("subagent {target_id:?} does not accept follow-up input"),
            ));
        }
        let sender_is_child_of_target = {
            let state = lock(&self.inner);
            state
                .children
                .get(sender)
                .is_some_and(|child| child.parent_id == target_id)
        };
        {
            let state = lock(&self.inner);
            let Some(entry) = state.children.get(target_id) else {
                return Err(SubagentError::new(
                    SubagentErrorCode::NotResumable,
                    format!("subagent {target_id:?} is unavailable"),
                ));
            };
            entry
                .inbox
                .send(ChildInput {
                    content: blocks,
                    source,
                })
                .map_err(|_| {
                    SubagentError::new(
                        SubagentErrorCode::ActivationClosing,
                        "subagent activation is being disposed; the message was not accepted",
                    )
                })?;
        }
        if sender_is_child_of_target {
            let mut state = lock(&self.inner);
            if let Some(child) = state.children.get_mut(sender) {
                child.omit_closing_text = true;
            }
        }
        self.record_input(target_id, &message_id);
        Ok(message_id)
    }

    /// Interrupt one live child's current turn under the supplied authority.
    pub fn interrupt(
        &self,
        target_id: &str,
        authority: &InterruptAuthority,
    ) -> SubagentOutcome<()> {
        let state = lock(&self.inner);
        let caller = match authority {
            InterruptAuthority::User => None,
            InterruptAuthority::Ancestor { agent_id } => Some(agent_id.clone()),
        };
        if let Some(caller) = &caller {
            if !state.sessions.contains_key(caller) {
                return Err(SubagentError::new(
                    SubagentErrorCode::Unauthorized,
                    format!(
                        "interrupting {} requires the exact live ancestor agent",
                        quote(target_id)
                    ),
                ));
            }
            if caller == target_id {
                return Err(SubagentError::new(
                    SubagentErrorCode::Unauthorized,
                    format!("agent {} cannot interrupt itself", quote(target_id)),
                ));
            }
        }
        let Some(entry) = state.children.get(target_id) else {
            return Ok(());
        };
        if let Some(caller) = &caller {
            let owned = entry.root_id == *caller || entry.ancestors.iter().any(|id| id == caller);
            if !owned {
                return Err(SubagentError::new(
                    SubagentErrorCode::Unauthorized,
                    format!(
                        "subagent {} is not a live descendant of agent {}",
                        quote(target_id),
                        quote(caller)
                    ),
                ));
            }
        }
        let token = lock(&entry.turn).clone();
        if let Some(token) = token {
            token.cancel();
        }
        Ok(())
    }

    /// List reachable descendants of one tree root in stable creation order.
    pub fn list_descendants(&self, root_id: &str) -> SubagentOutcome<Vec<DescendantEntry>> {
        let state = lock(&self.inner);
        if !state.sessions.contains_key(root_id) {
            return Err(SubagentError::new(
                SubagentErrorCode::SubagentControlSessionStoreUnavailable,
                "listing subagents requires the session store (load @deepseek-ai/dsh-session)",
            ));
        }
        let mut rows: Vec<&ChildEntry> = state
            .children
            .values()
            .filter(|child| child.root_id == root_id)
            .collect();
        rows.sort_by_key(|child| child.created_seq);
        Ok(rows
            .into_iter()
            .map(|child| DescendantEntry {
                id: child.child_id.clone(),
                parent_id: child.parent_id.clone(),
                depth: child.ancestors.len() as u64,
                path: Some(child.path.clone()),
                mode: CatalogMode::Continuable,
                label: Some(child.label.clone()),
                activity: if child.status == ChildStatus::Running {
                    ChildActivity::Running
                } else {
                    ChildActivity::Inactive
                },
                has_children: state
                    .children
                    .values()
                    .any(|candidate| candidate.parent_id == child.child_id),
                diagnostic: None,
            })
            .collect())
    }

    /// Wait for input at the agent's next step without consuming it.
    ///
    /// Pending input that an earlier wait in the same model tool call already
    /// reported does not end this wait, so a waiting loop cannot spin on input
    /// that reaches the model only after the call finishes.
    pub async fn wait_for_input(
        &self,
        agent_id: &str,
        timeout: Duration,
        signal: &CancellationToken,
        root_call_id: &str,
    ) -> SubagentOutcome<WaitOutcome> {
        if !lock(&self.inner).sessions.contains_key(agent_id) {
            return Err(SubagentError::new(
                SubagentErrorCode::Unauthorized,
                "wait_agent requires the exact live calling agent",
            ));
        }
        let mut receiver = {
            let mut state = lock(&self.inner);
            state
                .inboxes
                .entry(agent_id.to_owned())
                .or_default()
                .sender()
                .subscribe()
        };
        let seen = {
            let state = lock(&self.inner);
            state
                .reported
                .get(agent_id)
                .filter(|reported| reported.root_call_id == root_call_id)
                .map(|reported| reported.ids.clone())
        };
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.take_pending(agent_id, root_call_id, seen.as_ref()) {
                return Ok(WaitOutcome::Input);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Ok(WaitOutcome::TimedOut);
            }
            tokio::select! {
                () = signal.cancelled() => {
                    return Err(SubagentError::new(SubagentErrorCode::Cancelled, "caller stopped waiting"));
                }
                changed = receiver.changed() => {
                    if changed.is_err() {
                        return Ok(WaitOutcome::TimedOut);
                    }
                }
                () = tokio::time::sleep(remaining) => {}
            }
        }
    }

    fn take_pending(
        &self,
        agent_id: &str,
        root_call_id: &str,
        seen: Option<&BTreeSet<String>>,
    ) -> bool {
        let mut state = lock(&self.inner);
        let Some(inbox) = state.inboxes.get(agent_id) else {
            return false;
        };
        let fresh = inbox
            .pending
            .iter()
            .any(|pending| seen.is_none_or(|seen| !seen.contains(pending)));
        if !fresh {
            return false;
        }
        let ids: BTreeSet<String> = inbox.pending.iter().cloned().collect();
        state.reported.insert(
            agent_id.to_owned(),
            ReportedInput {
                root_call_id: root_call_id.to_owned(),
                ids,
            },
        );
        true
    }

    fn record_input(&self, agent_id: &str, message_id: &str) {
        let mut state = lock(&self.inner);
        state
            .inboxes
            .entry(agent_id.to_owned())
            .or_default()
            .insert(message_id);
    }

    /// Cancel every live child and await its runner.
    pub async fn drain(&self) {
        let mut joins = Vec::new();
        {
            let mut state = lock(&self.inner);
            state.draining = true;
            let drained = std::mem::take(&mut state.children);
            for (_, mut child) in drained {
                if let Some(token) = lock(&child.turn).clone() {
                    token.cancel();
                }
                if let Some(join) = child.join.take() {
                    joins.push(join);
                }
            }
        }
        for join in joins {
            let _ = join.await;
        }
    }

    /// Stop one child and await its runner.
    pub async fn dispose_child(&self, child_id: &str) {
        let join = {
            let mut state = lock(&self.inner);
            state.children.remove(child_id).and_then(|child| {
                if let Some(token) = lock(&child.turn).clone() {
                    token.cancel();
                }
                child.join
            })
        };
        if let Some(join) = join {
            let _ = join.await;
        }
    }

    fn draining(&self) -> bool {
        lock(&self.inner).draining
    }

    fn emit(&self, lifecycle: SubagentLifecycle) {
        let sink = lock(&self.lifecycle).clone();
        if let Some(sink) = sink {
            sink(lifecycle);
        }
    }

    fn settle(&self, child_id: &str, result: SubagentResult) {
        let snapshot = {
            let mut state = lock(&self.inner);
            let Some(child) = state.children.get_mut(child_id) else {
                return;
            };
            child.status = ChildStatus::Idle;
            (
                child.parent_id.clone(),
                child.name.clone(),
                child.continuable,
                child.run_id,
                child.provider.clone(),
                child.omit_closing_text,
            )
        };
        let (parent_id, name, continuable, run_id, provider, omit_closing_text) = snapshot;
        let parent_session = lock(&self.inner).sessions.get(&parent_id).cloned();
        if let Some(session) = parent_session {
            let (content, source) =
                settlement_message(child_id, &name, &result, continuable, omit_closing_text);
            let message_id = uuid::Uuid::new_v4().to_string();
            if session
                .append_user_message(message_id.clone(), content, source)
                .is_ok()
            {
                self.record_input(&parent_id, &message_id);
            }
        }
        self.emit(SubagentLifecycle::End {
            run_id,
            provider,
            parent_session_id: parent_id,
            id: child_id.to_owned(),
            local: true,
            stop_reason: result.stop_reason,
            last_assistant_message: if result.output.is_empty() {
                None
            } else {
                Some(result.output.clone())
            },
        });
        self.settled.notify_waiters();
    }

    fn capture_result(
        &self,
        child_id: &str,
        start_seq: u64,
        outcome: Result<dsh_agent_loop::TurnOutcome, LoopError>,
        cancelled: bool,
    ) -> SubagentResult {
        let events: Vec<SessionEvent> = {
            let state = lock(&self.inner);
            let Some(child) = state.children.get(child_id) else {
                return SubagentResult::error();
            };
            child
                .session
                .snapshot()
                .events
                .into_iter()
                .filter(|event| event.seq.get() >= start_seq)
                .collect()
        };
        let output = final_assistant_output(&events);
        if cancelled {
            return SubagentResult {
                output,
                structured: None,
                diagnostic: None,
                stop_reason: StopReason::Aborted,
            };
        }
        match outcome {
            Ok(turn) => SubagentResult {
                output,
                structured: None,
                diagnostic: None,
                stop_reason: if turn.finish == FinishReason::MaxTokens {
                    StopReason::MaxTokens
                } else {
                    StopReason::Completed
                },
            },
            Err(error) => SubagentResult {
                output,
                structured: None,
                diagnostic: Some(bound_diagnostic(&error.to_string())),
                stop_reason: StopReason::Error,
            },
        }
    }
}

async fn run_child(
    manager: Arc<SubagentManager>,
    child_id: String,
    mut agent: Agent,
    mut inbox: mpsc::UnboundedReceiver<ChildInput>,
    template: LoopConfig,
    turn_slot: Arc<Mutex<Option<CancellationToken>>>,
) {
    while let Some(input) = inbox.recv().await {
        if manager.draining() {
            break;
        }
        let token = CancellationToken::new();
        let start_seq = {
            let mut state = lock(&manager.inner);
            let Some(child) = state.children.get_mut(&child_id) else {
                break;
            };
            child.status = ChildStatus::Running;
            child.session.next_seq().get()
        };
        *lock(&turn_slot) = Some(token.clone());
        let outcome = manager
            .deps
            .run_turn(
                &mut agent,
                template.clone(),
                input.content,
                input.source,
                token.clone(),
            )
            .await;
        let cancelled = token.is_cancelled();
        let result = manager.capture_result(&child_id, start_seq, outcome, cancelled);
        *lock(&turn_slot) = None;
        manager.settle(&child_id, result);
        if manager.draining() {
            break;
        }
    }
    lock(&manager.inner).children.remove(&child_id);
}

fn completed_turn_prefix(parent: &SessionHandle) -> Option<Vec<SessionEvent>> {
    let events = parent.snapshot().events;
    let last = events
        .iter()
        .rposition(|event| event.event_type == "turn/end")?;
    Some(events.into_iter().take(last + 1).collect())
}

fn bound_diagnostic(message: &str) -> String {
    const LIMIT: usize = 4096;
    if message.len() <= LIMIT {
        return message.to_owned();
    }
    let mut end = LIMIT;
    while end > 0 && !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].to_owned()
}

fn build_child_session(
    parent: &SessionHeader,
    child_id: &str,
    depth: u64,
    provider: &str,
    label: &str,
    seed: Option<&[SessionEvent]>,
) -> SubagentOutcome<SessionStore> {
    let time = now_millis();
    let mut header = SessionHeader::new(SessionId::new(child_id.to_owned()), time);
    header.cwd = parent.cwd.clone();
    header.parent_session = Some(parent.id.clone());
    header.is_seeded = seed.is_some();
    header.seed_length = seed.map(|seed| seed.len() as u64);
    header.origin = Some("subagent".to_owned());
    header.delegation_depth = depth;
    header.agent_preset = parent.agent_preset.clone();
    let mut store = SessionStore::new(header);
    if let Some(seed) = seed {
        for event in seed {
            store
                .append_at(
                    event.event_type.clone(),
                    event.time,
                    event.data.clone(),
                    event.surface_op,
                    event.source_event_seqs.clone(),
                )
                .map_err(|error| {
                    SubagentError::new(SubagentErrorCode::PersistenceUnavailable, error.to_string())
                })?;
        }
        store
            .append_at(
                "session/end-seed",
                time,
                json!({"inherited": true}),
                None,
                Vec::new(),
            )
            .map_err(|error| {
                SubagentError::new(SubagentErrorCode::PersistenceUnavailable, error.to_string())
            })?;
    }
    let descriptor = snapshot_subagent_descriptor(provider, label);
    store
        .append_at(
            "subagent/descriptor",
            time,
            descriptor_payload(&descriptor),
            None,
            Vec::new(),
        )
        .map_err(|error| {
            SubagentError::new(SubagentErrorCode::PersistenceUnavailable, error.to_string())
        })?;
    Ok(store)
}

fn root_of_locked(state: &ManagerState, caller: &str) -> Option<String> {
    if let Some(child) = state.children.get(caller) {
        if state.sessions.contains_key(&child.root_id) {
            return Some(child.root_id.clone());
        }
        return None;
    }
    if state.sessions.contains_key(caller) {
        return Some(caller.to_owned());
    }
    None
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
