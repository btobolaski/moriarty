use std::collections::{BTreeMap, HashMap};
use std::fmt;
#[cfg(test)]
use std::path::Path;

use chrono::{DateTime, NaiveDate, Utc};
#[cfg(test)]
use miette::IntoDiagnostic;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap};
#[cfg(test)]
use tokio::fs::read_to_string;
use uuid::Uuid;

use crate::model::Model;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct QueueOperation {
    pub operation: String,
    pub timestamp: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<serde_json::Value>,
    pub session_id: String,
    /// Why the operation happened (only `absorbed_mid_turn` on a `remove` has been observed);
    /// kept a raw `String` for the same reason as `operation` above. Added in Claude Code 2.1.257+.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The queued command the operation acted on. Added in Claude Code 2.1.285+.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_uuid: Option<Uuid>,
    /// Links this record to the `queued_command` attachment it delivered, which carries the same id
    /// as snake_case `delivery_id`. Added in Claude Code 2.1.296+.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<DeliveryId>,
}

/// Progress events from Claude Code 2.1+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ProgressLogLine {
    pub parent_uuid: Uuid,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    /// Identifier for the agent/task that created this message. None for main conversation messages.
    pub agent_id: Option<String>,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub data: ProgressData,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    #[serde(rename = "parentToolUseID")]
    pub parent_tool_use_id: String,
    pub uuid: Uuid,
    pub timestamp: DateTime<Utc>,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
}

/// Progress event data types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum ProgressData {
    HookProgress(HookProgressData),
    McpProgress(McpProgressData),
    BashProgress(BashProgressData),
    AgentProgress(Box<AgentProgressData>),
    WaitingForTask(WaitingForTaskData),
    QueryUpdate(QueryUpdateData),
    SearchResultsReceived(SearchResultsReceivedData),
}

/// Hook progress event data for tracking hook execution.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookProgressData {
    pub hook_event: String,
    pub hook_name: String,
    pub command: String,
}

/// MCP progress event data for tracking MCP tool execution.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct McpProgressData {
    pub status: String,
    pub server_name: String,
    pub tool_name: String,
    /// Elapsed time in milliseconds (present when status is "completed").
    pub elapsed_time_ms: Option<u64>,
}

/// Bash command progress event data for tracking long-running shell commands.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct BashProgressData {
    pub output: String,
    pub full_output: String,
    pub elapsed_time_seconds: u64,
    pub total_lines: usize,
}

/// Agent progress event data for tracking sub-agent execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AgentProgressData {
    pub message: AgentProgressMessage,
    pub normalized_messages: Option<Vec<AgentProgressMessage>>,
    pub prompt: String,
    pub agent_id: String,
    /// Agent ID to resume from a previous execution.
    pub resume: Option<String>,
}

/// Message wrapper used in agent progress events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
pub enum AgentProgressMessage {
    #[serde(rename = "user")]
    #[serde(rename_all = "camelCase")]
    User {
        message: LogMessage,
        uuid: Uuid,
        timestamp: DateTime<Utc>,
        /// Tool use result data, present when this is a tool result message.
        tool_use_result: Option<serde_json::Value>,
    },
    #[serde(rename = "assistant")]
    #[serde(rename_all = "camelCase")]
    Assistant {
        message: Box<AssistantLogMessage>,
        request_id: String,
        uuid: Uuid,
        timestamp: DateTime<Utc>,
    },
    /// Progress message nested within agent progress.
    #[serde(rename = "progress")]
    #[serde(rename_all = "camelCase")]
    Progress {
        data: NestedProgressData,
        #[serde(rename = "toolUseID")]
        tool_use_id: String,
        #[serde(rename = "parentToolUseID")]
        parent_tool_use_id: String,
        uuid: Uuid,
        timestamp: DateTime<Utc>,
    },
    /// Attachment message containing hook execution results or failure details.
    /// Uses serde_json::Value because attachment schemas vary by hook type.
    #[serde(rename = "attachment")]
    #[serde(rename_all = "camelCase")]
    Attachment {
        attachment: serde_json::Value,
        uuid: Uuid,
        timestamp: DateTime<Utc>,
    },
}

/// Nested progress data within agent progress normalizedMessages.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum NestedProgressData {
    HookProgress(HookProgressData),
    McpProgress(McpProgressData),
    BashProgress(BashProgressData),
    QueryUpdate(QueryUpdateData),
    SearchResultsReceived(SearchResultsReceivedData),
}

/// Waiting for task progress data for tracking background task status.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct WaitingForTaskData {
    pub task_description: String,
    pub task_type: String,
}

/// Emitted by Claude Code during web searches when the search query is refined or updated.
/// Allows tracking query evolution during agent research phases.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct QueryUpdateData {
    pub query: String,
}

/// Emitted by Claude Code when web search results are received from the search backend.
/// Includes result count to track search effectiveness and query quality.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SearchResultsReceivedData {
    pub result_count: u32,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
pub enum LogLine {
    #[serde(rename = "user")]
    User(Box<UserLogLine>),
    #[serde(rename = "assistant")]
    Assistant(Box<AssistantLogLine>),
    #[serde(rename = "file-history-snapshot")]
    FileHistorySnapshot(FileHistorySnapshot),
    #[serde(rename = "file-history-delta")]
    FileHistoryDelta(FileHistoryDelta),
    #[serde(rename = "summary")]
    Summary(Summary),
    #[serde(rename = "system")]
    System(SystemLogLine),
    #[serde(rename = "queue-operation")]
    QueueOperation(QueueOperation),
    #[serde(rename = "progress")]
    Progress(ProgressLogLine),
    #[serde(rename = "custom-title")]
    CustomTitle(CustomTitle),
    #[serde(rename = "ai-title")]
    AiTitle(AiTitle),
    #[serde(rename = "agent-name")]
    AgentName(AgentName),
    #[serde(rename = "last-prompt")]
    LastPrompt(LastPrompt),
    #[serde(rename = "permission-mode")]
    PermissionModeChange(PermissionModeChange),
    #[serde(rename = "mode")]
    Mode(ModeLine),
    #[serde(rename = "attachment")]
    Attachment(Box<AttachmentLogLine>),
    #[serde(rename = "pr-link")]
    PrLink(PrLink),
    #[serde(rename = "fork-context-ref")]
    ForkContextRef(ForkContextRef),
    #[serde(rename = "atis-latch")]
    AtisLatch(AtisLatch),
    #[serde(rename = "frame-link")]
    FrameLink(FrameLink),
    #[serde(rename = "artifact-comment-monitor")]
    ArtifactCommentMonitor(ArtifactCommentMonitor),
    #[serde(rename = "artifact-autoreact-ledger")]
    ArtifactAutoreactLedger(ArtifactAutoreactLedger),
    #[serde(rename = "cost-state")]
    CostState(CostState),
    #[serde(rename = "api-request-shape")]
    ApiRequestShape(ApiRequestShape),
    #[serde(rename = "api-request-blob")]
    ApiRequestBlob(ApiRequestBlob),
    #[serde(rename = "api-request")]
    ApiRequest(Box<ApiRequest>),
    #[serde(rename = "session-owner")]
    SessionOwner(SessionOwner),
    #[serde(rename = "tools-used")]
    ToolsUsed(ToolsUsed),
}

/// Names of the tools the session has called. Added in Claude Code 2.1.322+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ToolsUsed {
    pub tools: Vec<String>,
    pub session_id: Uuid,
}

/// Names the account and organization that own the session. Added in Claude Code 2.1.322+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SessionOwner {
    pub account_uuid: Uuid,
    pub organization_uuid: Uuid,
    pub session_id: Uuid,
}

/// Session-scoped bookkeeping for the comment threads Claude Code has already reacted to on each
/// published artifact, keyed by artifact id. Added in Claude Code 2.1.238+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ArtifactAutoreactLedger {
    /// Schema version of the `artifacts` payload; only `1` has been observed.
    pub v: u32,
    pub session_id: Uuid,
    pub account_uuid: Uuid,
    pub artifacts: BTreeMap<Uuid, AutoreactedArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AutoreactedArtifact {
    pub saved_at: u64,
    /// Null until the session has stamped a thread. Unlike its millisecond `saved_at` sibling, this
    /// is an RFC 3339 string.
    pub stamp_high_water: Option<DateTime<Utc>>,
    pub ever_baselined: bool,
    pub ever_had_threads: bool,
    /// Only `true` has been observed; the key is absent otherwise. An explicit `false` would parse
    /// but serialize back as an absent key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    pub turn_timestamps: Vec<u64>,
    /// Only empty arrays have been observed, so the element shape is unknown; an empty strict
    /// struct surfaces the real shape as a parse error rather than silently discarding it.
    pub threads: Vec<AutoreactedThread>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoreactedThread {}

/// Session-scoped snapshot of which published artifacts Claude Code is watching for new comments,
/// keyed by artifact id. Added in Claude Code 2.1.238+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ArtifactCommentMonitor {
    /// Schema version of the `artifacts` payload; only `1` has been observed.
    pub v: u32,
    pub session_id: Uuid,
    pub artifacts: BTreeMap<Uuid, MonitoredArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct MonitoredArtifact {
    /// Kept as a `String` because the monitor's lifecycle vocabulary is undocumented and volatile
    /// (only `armed` has been observed) and nothing downstream reads it.
    pub state: String,
    pub written_at_ms: u64,
    pub title: String,
}

/// Associates a session with the artifact frame Claude Code opened for it. Added in Claude Code
/// 2.1.238+. `path`, `frameUrl`, and `title` describe the published artifact and are emitted
/// together, while records that only restate the session's frame carry none of them; the two
/// shapes are separate variants — like [`AutoModeExit`] — so a half-present payload the wire format
/// never produces is not representable.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FrameLink {
    Published(PublishedFrameLink),
    Bare(BareFrameLink),
}

impl FrameLink {
    pub fn session_id(&self) -> Uuid {
        match self {
            Self::Published(link) => link.session_id,
            Self::Bare(link) => link.session_id,
        }
    }

    pub fn timestamp(&self) -> DateTime<Utc> {
        match self {
            Self::Published(link) => link.timestamp,
            Self::Bare(link) => link.timestamp,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PublishedFrameLink {
    pub session_id: Uuid,
    pub artifact_count: u32,
    pub path: String,
    pub frame_url: String,
    pub title: String,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct BareFrameLink {
    pub session_id: Uuid,
    pub artifact_count: u32,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct CustomTitle {
    pub custom_title: String,
    pub session_id: Uuid,
}

/// Session-scoped record added in Claude Code 2.1.238+. `atis` is kept as an opaque `String`
/// because the field is undocumented and has only ever been observed empty, so there is no
/// vocabulary to model and nothing downstream reads it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AtisLatch {
    pub atis: String,
    pub session_id: Uuid,
}

/// Claude Code's own running tally of what the session has cost and how long it has spent, written
/// as a session-scoped snapshot rather than a per-turn record. Added in Claude Code 2.1.257+. This
/// is Claude Code's accounting, not an input to `cost_analyzer`'s: the analyzer prices assistant
/// turns itself, so these totals are parsed for completeness and deliberately not folded into any
/// report, where they would double-count.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct CostState {
    pub session_id: Uuid,
    #[serde(rename = "totalCostUSD")]
    pub total_cost_usd: f64,
    /// Durations are milliseconds; `startTime` is a Unix epoch timestamp in milliseconds.
    #[serde(rename = "totalAPIDuration")]
    pub total_api_duration: u64,
    #[serde(rename = "totalAPIDurationWithoutRetries")]
    pub total_api_duration_without_retries: u64,
    pub total_tool_duration: u64,
    pub total_duration: u64,
    pub start_time: u64,
    pub total_lines_added: u64,
    pub total_lines_removed: u64,
    /// Keyed by the raw wire id rather than a parsed [`Model`], whose equality skips `raw` and
    /// whose version parsing drops the `[1m]` suffix: `claude-opus-5` and `claude-opus-5[1m]` are
    /// one `Model` key, so keying on it would silently drop one of the two entries Claude Code
    /// records separately.
    pub model_usage: BTreeMap<String, CostStateModelUsage>,
    /// Set when Claude Code priced a model it has no rate for, so `total_cost_usd` understates the
    /// session.
    pub has_unknown_model_cost: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct CostStateModelUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Reasoning tokens, already counted inside `output_tokens` rather than added to it.
    pub thinking_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    /// Split of `cache_creation_input_tokens` by cache TTL. Added in Claude Code 2.1.322+.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_ephemeral_5m_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_ephemeral_1h_input_tokens: Option<u64>,
    pub web_search_requests: u64,
    #[serde(rename = "costUSD")]
    pub cost_usd: f64,
}

/// The system prompt and tool roster Claude Code sent with an API request, referenced from
/// [`ApiRequest::shape_hash`]. Added in Claude Code 2.1.302+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ApiRequestShape {
    pub session_id: Uuid,
    /// Absent on some main-session records and explicitly null on others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub shape_hash: ContentHash,
    pub timestamp: DateTime<Utc>,
    pub version: String,
    pub shape: RequestShape,
}

/// A SHA-256 hex digest by which the `api-request*` records reference one another. Validated so a
/// truncated or malformed reference fails to parse instead of silently dangling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ContentHash(String);

impl TryFrom<String> for ContentHash {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value))
        } else {
            Err(format!(
                "content hash must be 64 lowercase hex characters, got `{value}`"
            ))
        }
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Wire keys are snake_case, unlike the camelCase envelope, because this is the API request's own
/// shape carried through verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestShape {
    pub system: Vec<RequestSystemBlock>,
    pub tools: Vec<RequestShapeTool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum RequestSystemBlock {
    Text { text: String },
}

/// The roster's tool kinds share no discriminator, so they are matched structurally on their
/// differing required fields, as [`SystemErrorBody`] is: only deferred tools carry
/// `defer_loading` alongside a `description`, and only server tools carry `model`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestShapeTool {
    Deferred(DeferredToolSchema),
    Eager(PromptToolSchema),
    Server(RequestServerTool),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestServerTool {
    #[serde(rename = "type")]
    pub tool_type: ServerToolType,
    pub name: String,
    pub model: Model,
    pub defer_loading: bool,
}

/// Strict so a new server tool surfaces as a parse error; only the advisor has been observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ServerToolType {
    #[serde(rename = "advisor_20260301")]
    Advisor20260301,
}

/// One message of an API request, stored once per content hash so the request can be
/// reconstructed. Unlike [`ApiRequestShape`] it carries no timestamp. Added in Claude Code
/// 2.1.302+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ApiRequestBlob {
    pub session_id: Uuid,
    /// Absent on some main-session records and explicitly null on others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub hash: ContentHash,
    pub message: RequestBlobMessage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestBlobMessage {
    pub role: RequestBlobRole,
    pub content: RequestBlobContent,
    /// Present only on some `system` messages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_config: Option<RequestOutputConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestBlobRole {
    User,
    Assistant,
    System,
}

pub type RequestBlobContent = MessageContent<RequestBlobBlock>;

/// Request messages carry the same blocks as logged messages plus request-only ones. The
/// request-only blocks stay out of [`LogMessageTaggedContent`] so logged user and assistant
/// messages keep rejecting them. The cost of the untagged split is diagnostics: an unknown block
/// type reports that no variant matched rather than naming the tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestBlobBlock {
    Message(LogMessageTaggedContent),
    RequestOnly(RequestOnlyBlock),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum RequestOnlyBlock {
    /// Announces a tool that joined the roster mid-session.
    ToolAddition { tool: AddedTool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum AddedTool {
    ToolDefinition { definition: PromptToolSchema },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestOutputConfig {
    pub effort: ReasoningEffort,
}

/// One API request, recorded as a delta: the first `keep` messages of the `base` request followed
/// by the [`ApiRequestBlob`] hashes in `tail`, sent with the [`ApiRequestShape`] named by
/// `shape_hash`. Added in Claude Code 2.1.302+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ApiRequest {
    pub session_id: Uuid,
    /// Absent on some main-session records and explicitly null on others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub version: String,
    /// Free-form origin label (`repl_main_thread`, `agent:custom:<name>`), so kept as a `String`.
    pub query_source: String,
    pub shape_hash: ContentHash,
    pub params: RequestParams,
    /// Absent or null on a session's first request, which has no earlier request to build on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<Uuid>,
    /// `0` when `base` is absent. The pairing is not enforced because nothing reads either field.
    pub keep: u32,
    pub tail: Vec<ContentHash>,
    pub cache_control: Vec<CacheControlMarker>,
    pub request_digest: ContentHash,
    /// Absent before Claude Code 2.1.332.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<RequestThread>,
    /// Meaning not documented upstream; only observed `true`. Absent before Claude Code 2.1.332.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub echo_wire_tool_inputs: Option<bool>,
}

/// Whether the request starts a new server-side thread or continues one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum RequestThread {
    Create,
    /// `previous_message_id` is the API message id (`msg_…`) of the prior response.
    Continue {
        previous_message_id: String,
    },
}

/// Wire keys are snake_case for the same reason as [`RequestShape`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestParams {
    pub model: Model,
    /// Kept as strings: beta names are dated, change most releases, and nothing reads them.
    pub betas: Vec<String>,
    pub max_tokens: u32,
    pub thinking: RequestThinking,
    pub context_management: RequestContextManagement,
    /// Absent on some Claude Code 2.1.310 requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safeguards: Option<Vec<RequestSafeguard>>,
    pub output_config: RequestOutputConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestThinking {
    #[serde(rename = "type")]
    pub thinking_type: RequestThinkingType,
    pub display: ThinkingDisplay,
}

/// Strict so a new thinking mode surfaces as a parse error; only `adaptive` has been observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestThinkingType {
    Adaptive,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestContextManagement {
    pub edits: Vec<ContextEdit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type")]
#[serde(deny_unknown_fields)]
pub enum ContextEdit {
    #[serde(rename = "clear_thinking_20251015")]
    ClearThinking20251015 { keep: ClearThinkingKeep },
}

/// Strict so a bounded keep policy surfaces as a parse error; only `all` has been observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClearThinkingKeep {
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum RequestSafeguard {
    DangerousToolUse {
        /// Kept opaque: this is Claude Code's internal snapshot of permission rules, trusted
        /// directories, git state, and artifact session state for the safety classifier. It is
        /// keyed partly by local paths and artifact ids and reshapes between releases, and
        /// nothing downstream reads it.
        classifier_context: HashMap<String, serde_json::Value>,
    },
}

/// Marks where a `cache_control` breakpoint was placed in the reconstructed request.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheControlMarker {
    /// A JSON path into the request, such as `["messages", 4, "content"]`.
    pub path: Vec<RequestPathSegment>,
    pub value: CacheControl,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestPathSegment {
    Key(String),
    Index(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub cache_type: CacheControlType,
    /// Absent means the API's default five-minute TTL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl: Option<CacheTtl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<CacheScope>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheControlType {
    Ephemeral,
}

/// Strict so a new TTL surfaces as a parse error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CacheTtl {
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
}

/// Strict so a new scope surfaces as a parse error; only `global` has been observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheScope {
    Global,
}

/// AI-generated conversation title. Added in Claude Code 2.1.141+ alongside the existing
/// `custom-title` records to capture titles Claude Code derives automatically from the
/// conversation rather than ones the user provides.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AiTitle {
    pub ai_title: String,
    pub session_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AgentName {
    pub agent_name: String,
    pub session_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct LastPrompt {
    /// Optional starting in Claude Code 2.1.141+ — newer entries can identify the prompt via
    /// `leaf_uuid` alone without storing the prompt text.
    pub last_prompt: Option<String>,
    pub leaf_uuid: Option<Uuid>,
    /// Only observed `true`, alongside the nil `leaf_uuid` and no prompt text. Added in Claude Code
    /// 2.1.296+.
    pub explicit: Option<bool>,
    pub session_id: Uuid,
}

/// Permission mode change event. Added in Claude Code 2.1.104+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PermissionModeChange {
    pub permission_mode: PermissionMode,
    pub session_id: Uuid,
}

/// `mode` log line recording the session's operating mode. Added in Claude Code 2.1.158+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModeLine {
    pub mode: SessionMode,
    pub session_id: Uuid,
}

/// Carried by the `mode` log line; `normal` is the only value observed so far. Kept a closed enum
/// (no `#[serde(other)]` catch-all) so an unrecognized mode fails to parse instead of being silently
/// accepted, matching the strict-parse convention this crate uses for Claude Code protocol data: a
/// new mode surfaces as a parse error rather than passing unnoticed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionMode {
    Normal,
}

/// Associates the session with a GitHub pull request Claude Code opened or updated; a session can
/// emit several (one per PR it touches). Added in Claude Code 2.1.158+. `pr_number` is `u64` to
/// avoid ever rejecting a large upstream value, even though real PR numbers stay small.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PrLink {
    pub session_id: Uuid,
    pub pr_number: u64,
    pub pr_url: String,
    pub pr_repository: String,
    pub timestamp: DateTime<Utc>,
}

/// First line of a subagent's `subagents/agent-*.jsonl` file, recording where the subagent forked
/// from its parent conversation. Added in Claude Code 2.1.175+. `context_length` is the parent
/// context (token count) carried into the fork; it is `u64` to avoid ever rejecting a large value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ForkContextRef {
    pub agent_id: String,
    pub parent_session_id: Uuid,
    pub parent_last_uuid: Uuid,
    pub context_length: u64,
}

/// Attachment log line for deferred tools, hooks, and other metadata. Added in Claude Code 2.1.104+.
/// Deserializes through a strict wire shape because rendering keys are siblings on the wire but
/// must retain their co-occurrence invariant in the domain model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(try_from = "AttachmentLogLineWire")]
pub struct AttachmentLogLine {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    pub agent_id: Option<String>,
    pub attachment: AttachmentData,
    pub uuid: Uuid,
    pub timestamp: DateTime<Utc>,
    pub user_type: String,
    pub entrypoint: Option<String>,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    pub slug: Option<String>,
    #[serde(flatten)]
    pub rendering: Option<AttachmentRendering>,
    #[serde(rename = "session_id")]
    pub session_id_snake: Option<Uuid>,
    pub session_kind: Option<SessionKind>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AttachmentLogLineWire {
    parent_uuid: Option<Uuid>,
    is_sidechain: bool,
    agent_id: Option<String>,
    attachment: AttachmentData,
    uuid: Uuid,
    timestamp: DateTime<Utc>,
    user_type: String,
    entrypoint: Option<String>,
    cwd: String,
    session_id: Uuid,
    version: String,
    git_branch: String,
    slug: Option<String>,
    rendered: Option<Vec<RenderedAttachment>>,
    rendered_in_human_turn: Option<Vec<RenderedAttachment>>,
    rendered_role: Option<RenderedRole>,
    rendered_beside_tool_result: Option<bool>,
    #[serde(rename = "session_id")]
    session_id_snake: Option<Uuid>,
    session_kind: Option<SessionKind>,
}

impl TryFrom<AttachmentLogLineWire> for AttachmentLogLine {
    type Error = String;

    fn try_from(wire: AttachmentLogLineWire) -> Result<Self, Self::Error> {
        let rendering = match wire.rendered {
            Some(rendered) => Some(AttachmentRendering {
                rendered,
                rendered_in_human_turn: wire.rendered_in_human_turn,
                rendered_role: wire.rendered_role,
                rendered_beside_tool_result: wire.rendered_beside_tool_result,
            }),
            None if wire.rendered_in_human_turn.is_some() => {
                return Err("`renderedInHumanTurn` requires `rendered`".to_string());
            }
            None if wire.rendered_role.is_some() => {
                return Err("`renderedRole` requires `rendered`".to_string());
            }
            None if wire.rendered_beside_tool_result.is_some() => {
                return Err("`renderedBesideToolResult` requires `rendered`".to_string());
            }
            None => None,
        };
        Ok(Self {
            parent_uuid: wire.parent_uuid,
            is_sidechain: wire.is_sidechain,
            agent_id: wire.agent_id,
            attachment: wire.attachment,
            uuid: wire.uuid,
            timestamp: wire.timestamp,
            user_type: wire.user_type,
            entrypoint: wire.entrypoint,
            cwd: wire.cwd,
            session_id: wire.session_id,
            version: wire.version,
            git_branch: wire.git_branch,
            slug: wire.slug,
            rendering,
            session_id_snake: wire.session_id_snake,
            session_kind: wire.session_kind,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentRendering {
    pub rendered: Vec<RenderedAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rendered_in_human_turn: Option<Vec<RenderedAttachment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rendered_role: Option<RenderedRole>,
    /// Marks a rendering injected next to a tool result rather than as its own turn content.
    /// Added in Claude Code 2.1.296+.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rendered_beside_tool_result: Option<bool>,
}

/// The message role an attachment's rendering was injected under. Strict so a newly observed role
/// surfaces as a parse error rather than being silently misattributed. Added in Claude Code
/// 2.1.285+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RenderedRole {
    System,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct RenderedAttachment {
    pub content: String,
}

/// Attachment payload types. Added in Claude Code 2.1.104+.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum AttachmentData {
    AgentListingDelta(AgentListingDelta),
    /// A file the turn already had in context, re-stated rather than re-read. Shares
    /// `FileAttachment`'s wire shape exactly, so it reuses that struct.
    AlreadyReadFile(FileAttachment),
    AutoMode(AutoMode),
    AutoModeExit(AutoModeExit),
    BashOutputAudienceNote(BashOutputAudienceNote),
    BatchingReminderSent(BatchingReminderSent),
    CommandPermissions(CommandPermissions),
    CompactFileReference(CompactFileReference),
    ContextTip(ContextTip),
    CredentialOrg(CredentialOrg),
    Date(DateAttachment),
    DateChange(DateChange),
    DeferredToolsDelta(DeferredToolsDelta),
    DeferredToolsRecord(DeferredToolsRecord),
    Diagnostics(DiagnosticsAttachment),
    Directory(DirectoryAttachment),
    EditedTextFile(EditedTextFile),
    Environment(EnvironmentAttachment),
    File(FileAttachment),
    HookBlockingError(HookBlockingError),
    HookCancelled(HookCancelled),
    HookNonBlockingError(HookNonBlockingError),
    HookPermissionDecision(HookPermissionDecision),
    HookSuccess(HookSuccess),
    HookSystemMessage(HookSystemMessage),
    Instructions(InstructionsAttachment),
    InvokedSkills(InvokedSkills),
    McpInstructionsDelta(McpInstructionsDelta),
    Model(ModelAttachment),
    NestedMemory(NestedMemory),
    PlanFileReference(PlanFileReference),
    PlanMode(PlanModeAttachment),
    PlanModeExit(PlanModeExitAttachment),
    PlanModeReentry(PlanModeReentryAttachment),
    PromptSnapshot(PromptSnapshot),
    QueuedCommand(QueuedCommand),
    ReadTruncationNotice(ReadTruncationNotice),
    RemoteSessionChange(RemoteSessionChange),
    SessionContext(SessionContext),
    SilentTurnReminder(SilentTurnReminder),
    SkillListing(SkillListing),
    StructuredOutput(StructuredOutput),
    TaskReminder(TaskReminder),
    TaskStatus(TaskStatus),
    TotalTokensReminder(TotalTokensReminder),
}

/// The organization the session's credentials belong to. Added in Claude Code 2.1.285+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct CredentialOrg {
    pub organization_uuid: Uuid,
}

/// The agent (subagent) analogue of `deferred_tools_delta`. Added in Claude Code 2.1.175+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AgentListingDelta {
    pub added_types: Vec<String>,
    pub added_lines: Vec<String>,
    /// The agent types that ship with Claude Code rather than coming from user or project agent
    /// definitions; absent on older logs, hence `Option`. Added in Claude Code 2.1.285+.
    pub built_in_types: Option<Vec<String>>,
    /// Only ever observed empty, so the element type is assumed to match `built_in_types`. Added
    /// in Claude Code 2.1.310+.
    pub built_in_plugin_types: Option<Vec<String>>,
    pub removed_types: Vec<String>,
    pub is_initial: bool,
    pub show_concurrency_note: bool,
}

/// Two mutually exclusive `auto_mode` payloads: the original reminder, and the behavior flags
/// Claude Code 2.1.226 emits instead (never alongside `reminderType`). Untagged because the wire
/// shape carries no discriminator beyond which keys are present; each variant stays strict, so a
/// genuinely new third shape still fails to parse — as an untagged mismatch rather than the more
/// precise unknown-field error.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AutoMode {
    Reminder(AutoModeReminder),
    BehaviorFlags(AutoModeBehaviorFlags),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AutoModeReminder {
    pub reminder_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AutoModeBehaviorFlags {
    pub auto_mode_consent_flow: bool,
    pub bash_first: bool,
    pub steer_only: bool,
    /// How strictly bash-first is enforced (observed: `strict`). Kept a `String` because the
    /// vocabulary is undocumented and nothing downstream reads it, and `Option` because only some
    /// 2.1.270 payloads carry it. Added in Claude Code 2.1.270+.
    pub bash_first_steer: Option<String>,
    /// Added in Claude Code 2.1.238+; nullable so 2.1.226-era payloads without it still match this
    /// variant rather than falling through to an untagged mismatch.
    pub bypass: Option<bool>,
}

/// Claude Code 2.1.238+ echoes the behavior flags that were in effect when auto mode ended; every
/// earlier version emitted an empty object. Modeled as untagged variants for the same reason as
/// [`AutoMode`]: sibling `Option` fields could represent a half-present payload the wire format
/// never produces, and a genuinely new shape should fail to parse rather than be absorbed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AutoModeExit {
    Bare(AutoModeExitBare),
    BehaviorFlags(AutoModeExitBehaviorFlags),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoModeExitBare {}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AutoModeExitBehaviorFlags {
    pub bash_first: bool,
    pub steer_only: bool,
}

/// Note Claude Code injects after a `Bash` call to remind the model that the command's output was
/// shown to it and not to the user. Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct BashOutputAudienceNote {
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
}

/// Reminder Claude Code injects telling the model to batch independent tool calls into one
/// response; `model` records which model the reminder was aimed at. Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct BatchingReminderSent {
    pub text: String,
    pub model: Model,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct CommandPermissions {
    pub allowed_tools: Vec<String>,
}

/// File whose prior reference is carried across a compaction so the post-compaction context still
/// knows it was seen. Added in Claude Code 2.1.158+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct CompactFileReference {
    pub filename: String,
    pub display_path: String,
}

/// A contextual UI hint Claude Code surfaces to the user (e.g. suggesting `/add-dir` when searching
/// outside the working directory). The payload is nested under a `tip` object. Added in Claude Code
/// 2.1.197+. `action` is optional because a tip need not carry a suggested command.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ContextTip {
    pub tip: ContextTipBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ContextTipBody {
    pub tip: String,
    pub feature_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DateChange {
    pub new_date: NaiveDate,
}

/// The current date Claude Code states at the start of a turn's context. Distinct from
/// `date_change`, which marks the date rolling over mid-session. Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DateAttachment {
    pub date: NaiveDate,
    /// Whether the date changed since the last turn's context. Nullable because the earliest
    /// 2.1.257 records state the date without tracking rollover.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
}

/// `Hash`/`Ord` are not derived because [`Self::surfaced_definitions`] reaches
/// [`PromptToolSchema::input_schema`], an opaque map that implements neither.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DeferredToolsDelta {
    pub added_names: Vec<String>,
    pub added_lines: Vec<String>,
    pub removed_names: Vec<String>,
    #[serde(default)]
    pub readded_names: Vec<String>,
    #[serde(default)]
    pub pending_mcp_servers: Vec<String>,
    /// Unlike its bare-id siblings, each failed server arrives as an object. The bare-id element
    /// type this field previously carried was an unverified assumption copied from those siblings
    /// and has never been observed on the wire, so no string form is accepted.
    #[serde(default)]
    pub failed_mcp_servers: Vec<FailedMcpServer>,
    /// Servers which deferred tools require authentication for. The wire payload currently names
    /// only their server ids, so the element type matches the other server lists.
    #[serde(default)]
    pub needs_auth_mcp_servers: Vec<String>,
    /// Tools withheld from the wire schema; only ever observed empty, so the element type is
    /// assumed to match its `*_names` siblings.
    #[serde(default)]
    pub wire_hidden_names: Vec<String>,
    /// The subset of the delta actually named in the reminder shown to the model, which can be
    /// narrower than `added_names` when a tool is added without being announced.
    #[serde(default)]
    pub surfaced_names: Vec<String>,
    /// Full definitions of the tools in [`Self::surfaced_names`]. Every observed record names the
    /// same set in both, but they are not cross-checked because nothing downstream reads either.
    /// Added in Claude Code 2.1.285+.
    #[serde(default)]
    pub surfaced_definitions: Vec<SurfacedToolDefinition>,
}

/// Reuses [`PromptToolSchema`] rather than [`DeferredToolSchema`] because surfaced definitions
/// carry no `defer_loading` key. The wire repeats the tool name beside `definition`; deserializing
/// via `SurfacedToolDefinitionWire` rejects a mismatch and keeps only `definition.name`, as
/// [`PromptSnapshotTool::Defined`] does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "SurfacedToolDefinitionWire")]
pub struct SurfacedToolDefinition {
    /// An opaque hex digest identifying the listing entry the definition was surfaced from.
    pub listing: String,
    pub definition: PromptToolSchema,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SurfacedToolDefinitionWire {
    name: String,
    listing: String,
    definition: PromptToolSchema,
}

impl TryFrom<SurfacedToolDefinitionWire> for SurfacedToolDefinition {
    type Error = String;

    fn try_from(wire: SurfacedToolDefinitionWire) -> Result<Self, Self::Error> {
        if wire.name != wire.definition.name {
            return Err("surfaced tool definition must match its name".to_string());
        }
        Ok(Self {
            listing: wire.listing,
            definition: wire.definition,
        })
    }
}

/// A server whose connection failed, carried as an object rather than a bare id so Claude Code can
/// attach failure detail to it; strict so further additions surface instead of being dropped.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FailedMcpServer {
    pub name: String,
    /// Machine-readable failure code (e.g. `UNABLE_TO_GET_ISSUER_CERT_LOCALLY`); kept as a string
    /// because it mirrors arbitrary Node/OpenSSL error codes. Added in Claude Code 2.1.310+.
    pub error_code: Option<String>,
    /// Human-readable failure message. Added in Claude Code 2.1.310+.
    pub error: Option<String>,
}

/// The full definitions of the deferred tools whose schemas were loaded into the turn, the
/// counterpart to [`DeferredToolsDelta`]'s name-only bookkeeping. Added in Claude Code 2.1.270+.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DeferredToolsRecord {
    pub entries: Vec<DeferredToolSchema>,
    /// Absent on older logs, hence `Option`. Added in Claude Code 2.1.285+.
    pub tool_input_copies: Option<Vec<ToolInputCopy>>,
}

/// Which copy of the input was recorded for the `tool_use` call named by `id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInputCopy {
    pub id: String,
    pub copy: ToolInputCopyKind,
}

/// Strict so a new kind of copy surfaces as a parse error; only `wire` has been observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolInputCopyKind {
    Wire,
}

/// Editor diagnostics Claude Code attaches after a file changed, so the model sees the errors its
/// edit introduced or fixed. `isNew` distinguishes freshly reported diagnostics from a restatement
/// of ones already surfaced. Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsAttachment {
    pub files: Vec<DiagnosticsFile>,
    pub is_new: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsFile {
    pub uri: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub message: String,
    pub severity: DiagnosticSeverity,
    pub range: DiagnosticRange,
    /// The reporting tool (e.g. `rustc`).
    pub source: String,
    /// The tool's own diagnostic code (e.g. `E0425`). LSP also permits a numeric code, but Claude
    /// Code has only ever been observed emitting it as a string.
    pub code: String,
}

/// LSP's documented closed severity set, so a value outside it surfaces as a parse error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Information,
    Hint,
}

/// Zero-based line/character span, matching LSP rather than the one-based numbering Claude Code
/// shows the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticRange {
    pub start: DiagnosticPosition,
    pub end: DiagnosticPosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticPosition {
    pub line: u32,
    pub character: u32,
}

/// Nudge Claude Code injects when a turn has run long without the model saying anything to the
/// user. Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SilentTurnReminder {
    pub text: String,
}

/// A record of the system prompt (as its constituent blocks) and tool roster a turn was sent with.
/// `tools` is absent on turns whose snapshot predates the tool roster being captured, hence
/// `Option`. Added in Claude Code 2.1.257+.
/// `Hash`/`Ord` are deliberately not derived here or on [`PromptSnapshotTool`]: the tool roster
/// reaches [`PromptToolSchema::input_schema`], an opaque map that implements neither.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PromptSnapshot {
    /// The identity line that precedes [`Self::system_prompt`]'s blocks. Added in Claude Code
    /// 2.1.270+.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_prefix: Option<String>,
    pub system_prompt: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<PromptSnapshotTool>>,
    // Prompt-shaping flags added in Claude Code 2.1.285+. They stay independent `Option`s rather
    // than one grouped struct because snapshots carry different subsets: every observed 2.1.285
    // snapshot has `reminderFold`/`echoWireToolInputs`/`contextRendering`, but only some have
    // `systemTurns`/`keptReminders` and fewer still `toolChangeHeader`/`inlineTools`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reminder_fold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_turns: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_change_header: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept_reminders: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub echo_wire_tool_inputs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_rendering: Option<ContextRendering>,
}

/// How injected context is rendered. Strict so a new mode surfaces as a parse error; only
/// `announced` has been observed. Added in Claude Code 2.1.285+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextRendering {
    Announced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptSnapshotTool {
    Bare {
        name: String,
        description: String,
        server: Option<String>,
    },
    Defined {
        schema: PromptToolSchema,
        server: Option<String>,
    },
}

impl Serialize for PromptSnapshotTool {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let (name, description, schema, server) = match self {
            Self::Bare {
                name,
                description,
                server,
            } => (name, description, None, server),
            Self::Defined { schema, server } => {
                (&schema.name, &schema.description, Some(schema), server)
            }
        };
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("name", name)?;
        map.serialize_entry("description", description)?;
        if let Some(schema) = schema {
            map.serialize_entry("schema", schema)?;
        }
        if let Some(server) = server {
            map.serialize_entry("server", server)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for PromptSnapshotTool {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let object = value
            .as_object()
            .ok_or_else(|| de::Error::custom("prompt snapshot tool must be an object"))?;
        for field in object.keys() {
            if !["name", "description", "schema", "server"].contains(&field.as_str()) {
                return Err(de::Error::unknown_field(
                    field,
                    &["name", "description", "schema", "server"],
                ));
            }
        }
        let name = serde_json::from_value(
            object
                .get("name")
                .cloned()
                .ok_or_else(|| de::Error::missing_field("name"))?,
        )
        .map_err(de::Error::custom)?;
        let description = serde_json::from_value(
            object
                .get("description")
                .cloned()
                .ok_or_else(|| de::Error::missing_field("description"))?,
        )
        .map_err(de::Error::custom)?;
        let schema: Option<PromptToolSchema> = object
            .get("schema")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::from_value(value.clone()).map_err(de::Error::custom))
            .transpose()?;
        let server: Option<String> = object
            .get("server")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::from_value(value.clone()).map_err(de::Error::custom))
            .transpose()?;

        match schema {
            Some(schema) if schema.name == name && schema.description == description => {
                Ok(Self::Defined { schema, server })
            }
            Some(_) => Err(de::Error::custom(
                "prompt snapshot tool schema must match its name and description",
            )),
            None => Ok(Self::Bare {
                name,
                description,
                server,
            }),
        }
    }
}

/// A tool definition as sent to the API, shared by `prompt_snapshot`'s tool roster,
/// `deferred_tools_delta`'s surfaced definitions, and the eagerly loaded tools of an
/// [`ApiRequestShape`] and [`AddedTool`]. Wire keys are snake_case here, unlike the camelCase log
/// envelope around them, because this is the API's own tool shape carried through verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptToolSchema {
    pub name: String,
    pub description: String,
    pub eager_input_streaming: bool,
    /// JSON Schema for the tool's input, kept opaque for the same reason as
    /// [`LogMessageTaggedContent::ToolUse`]'s `input`: the shape belongs to the tool, not to Claude Code.
    pub input_schema: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferredToolSchema {
    pub name: String,
    pub description: String,
    /// Optional because some [`ApiRequestShape`] deferred tools omit it; the schema is shared with
    /// `deferred_tools_delta`, so its absence is accepted there too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eager_input_streaming: Option<bool>,
    pub input_schema: HashMap<String, serde_json::Value>,
    pub defer_loading: bool,
}

/// The model-identity blurb Claude Code injects into a turn, alongside the structured identity it
/// was rendered from. Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModelAttachment {
    pub identity: ModelIdentity,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModelIdentity {
    pub model_id: Model,
    pub marketing_name: String,
    pub knowledge_cutoff: String,
}

/// Whether an attachment's content was (re)loaded and why (e.g. `session_start`); a later Claude
/// Code build added this pair of fields to both `session_context` and `instructions`. `changed` and
/// `reason` are always emitted together on the wire, so this pairs them into one type rather than
/// sibling `Option` fields, which would make a half-present payload representable. `reason` stays a
/// `String` rather than a strict enum because its vocabulary is undocumented and only one value
/// (`session_start`) has been observed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ContextReload {
    pub changed: bool,
    pub reason: String,
}

/// The session-level context Claude Code injects into a turn, each entry already rendered as the
/// prose the model sees rather than as structured data. Added in Claude Code 2.1.257+. `reload` is
/// `None` on logs from before a later build added the `changed`/`reason` pair. Deserializes via
/// `SessionContextWire` because `changed`/`reason` are wire-level siblings of `context` rather than
/// a nested object: `#[serde(flatten)]` cannot be combined with `#[serde(deny_unknown_fields)]` on
/// this struct directly, so the strict field set is checked on the intermediate wire struct instead
/// — see [`ContextReload`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(try_from = "SessionContextWire")]
pub struct SessionContext {
    pub context: SessionContextEntries,
    #[serde(flatten)]
    pub reload: Option<ContextReload>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
struct SessionContextWire {
    context: SessionContextEntries,
    #[serde(default)]
    changed: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
}

impl TryFrom<SessionContextWire> for SessionContext {
    type Error = String;

    fn try_from(wire: SessionContextWire) -> Result<Self, Self::Error> {
        Ok(Self {
            context: wire.context,
            reload: context_reload_from_wire(wire.changed, wire.reason)?,
        })
    }
}

/// Shared by [`SessionContext`] and [`InstructionsAttachment`]'s `TryFrom` conversions: requires
/// `changed`/`reason` to both be present or both be absent.
fn context_reload_from_wire(
    changed: Option<bool>,
    reason: Option<String>,
) -> Result<Option<ContextReload>, String> {
    match (changed, reason) {
        (Some(changed), Some(reason)) => Ok(Some(ContextReload { changed, reason })),
        (None, None) => Ok(None),
        _ => Err("`changed` and `reason` must both be present or both be absent".to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SessionContextEntries {
    /// Absent from Claude Code 2.1.322 workflow subagent transcripts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_email: Option<String>,
    /// Absent when Claude Code injects the session context without a git blurb, which it does even
    /// inside a git working copy, so its presence cannot be inferred from the record's `gitBranch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_status: Option<String>,
}

/// Directory contents attached to a turn (e.g. via an `@dir` reference); `content` is a
/// newline-separated listing of the directory's immediate entries. Added in Claude Code 2.1.158+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DirectoryAttachment {
    pub path: String,
    pub content: String,
    pub display_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct EditedTextFile {
    pub filename: String,
    pub snippet: String,
    /// Added in Claude Code 2.1.201+, hence `Option` so older records still parse.
    pub display_path: Option<String>,
    /// Added in Claude Code 2.1.322+.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reread_entry: Option<RereadEntry>,
}

/// Fingerprint of the file content Claude Code re-read after detecting the edit.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct RereadEntry {
    /// Unix epoch milliseconds.
    pub timestamp: u64,
    pub content_hash: String,
    pub content_length: u64,
}

/// The environment description Claude Code injects into a turn (working directory, platform, shell,
/// scratchpad). Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct EnvironmentAttachment {
    pub snapshot: EnvironmentSnapshot,
    /// Which snapshot fields moved since the previous injection; absent on the first snapshot of a
    /// session, which establishes the environment rather than reporting a change to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<EnvironmentChange>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct EnvironmentChange {
    /// Names a key of `EnvironmentSnapshot`, but kept a `String` because a field added upstream
    /// would already surface as an unknown-field error on the snapshot itself.
    pub field: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct EnvironmentSnapshot {
    pub working_directory: String,
    pub is_worktree: bool,
    pub is_git_repo: bool,
    pub additional_working_directories: Vec<String>,
    pub platform: String,
    pub shell: String,
    pub os_version: String,
    /// Claude Code 2.1.270 emits snapshots both with and without this key, so it cannot be inferred
    /// from the record's version.
    pub scratchpad_directory: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FileAttachment {
    pub filename: String,
    pub content: FileAttachmentContent,
    pub display_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum FileAttachmentContent {
    Text {
        file: FileAttachmentTextBody,
    },
    /// An `@`-referenced image file. Unlike the `image` content block inside
    /// messages (which uses the API's base64 `source` envelope), attachments
    /// carry Claude Code's own `file` envelope with size and render
    /// dimensions. Observed in Claude Code 2.1.170 logs.
    Image {
        file: FileAttachmentImageBody,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FileAttachmentImageBody {
    pub base64: String,
    /// MIME type (e.g. "image/png"); the wire key is literally `type`.
    pub r#type: String,
    pub original_size: u64,
    pub dimensions: ImageDimensions,
}

/// Original vs display sizes are recorded separately because Claude Code may
/// downscale large images before sending them to the model.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ImageDimensions {
    pub original_width: u32,
    pub original_height: u32,
    pub display_width: u32,
    pub display_height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FileAttachmentTextBody {
    pub file_path: String,
    pub content: String,
    pub num_lines: u32,
    pub start_line: u32,
    pub total_lines: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookBlockingError {
    pub hook_name: String,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    pub hook_event: String,
    pub blocking_error: BlockingErrorDetails,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct BlockingErrorDetails {
    pub blocking_error: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookCancelled {
    pub hook_name: String,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    pub hook_event: String,
    pub command: String,
    pub duration_ms: u64,
    /// Whether the hook was cancelled because it hit its timeout (vs. cancelled for another
    /// reason). Added in Claude Code 2.1.201+, hence `Option` so older records still parse.
    pub timed_out: Option<bool>,
    /// The hook's configured timeout in milliseconds. Added in Claude Code 2.1.201+, hence
    /// `Option` so older records still parse.
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookNonBlockingError {
    pub hook_name: String,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    pub hook_event: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub command: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookPermissionDecision {
    pub decision: PermissionDecisionKind,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    pub hook_event: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionDecisionKind {
    Allow,
    Deny,
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookSuccess {
    pub hook_name: String,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    pub hook_event: String,
    pub content: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub command: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookSystemMessage {
    pub content: String,
    pub hook_name: String,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    pub hook_event: String,
}

/// The instruction files Claude Code loaded into a turn's context (CLAUDE.md files and the auto
/// memory index). Added in Claude Code 2.1.257+. `reload` is `None` on logs from before a later
/// build added the `changed`/`reason` pair. Deserializes via `InstructionsAttachmentWire` for the
/// same reason as [`SessionContext`]: `changed`/`reason` are wire-level siblings of `files` rather
/// than a nested object, so the strict field set is checked on the intermediate wire struct — see
/// [`ContextReload`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(try_from = "InstructionsAttachmentWire")]
pub struct InstructionsAttachment {
    pub files: Vec<InstructionsFile>,
    #[serde(flatten)]
    pub reload: Option<ContextReload>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
struct InstructionsAttachmentWire {
    files: Vec<InstructionsFile>,
    #[serde(default)]
    changed: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
}

impl TryFrom<InstructionsAttachmentWire> for InstructionsAttachment {
    type Error = String;

    fn try_from(wire: InstructionsAttachmentWire) -> Result<Self, Self::Error> {
        Ok(Self {
            files: wire.files,
            reload: context_reload_from_wire(wire.changed, wire.reason)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct InstructionsFile {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: InstructionsFileKind,
    pub content: String,
}

/// Where an instruction file was loaded from. A strict enum — like [`ReasoningEffort`] — so a scope
/// Claude Code adds later surfaces as a parse error rather than being silently misclassified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum InstructionsFileKind {
    User,
    Project,
    AutoMem,
}

/// Skills invoked during a turn (e.g. a `/code-review` slash command), each carrying the loaded
/// skill instructions. Added in Claude Code 2.1.179+. Distinct from `skill_listing`, which only
/// advertises available skills; this records the ones actually run.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct InvokedSkills {
    pub skills: Vec<InvokedSkill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct InvokedSkill {
    pub name: String,
    /// Scope-qualified identifier in `{scope}:{name}` form (e.g. `userSettings:code-review`),
    /// recording where the skill definition was loaded from.
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct McpInstructionsDelta {
    pub added_names: Vec<String>,
    pub added_blocks: Vec<String>,
    pub removed_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct NestedMemory {
    pub path: String,
    pub content: NestedMemoryContent,
    pub display_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct NestedMemoryContent {
    pub path: String,
    pub r#type: String,
    pub content: String,
    pub content_differs_from_disk: bool,
    // Claude Code only populates this when content_differs_from_disk is true;
    // it holds the unprocessed on-disk text before template/diff handling. The
    // type does not enforce that pairing — it is an upstream protocol invariant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_content: Option<String>,
    /// The memory file whose import pulled this one in (observed: a `CLAUDE.md` importing an
    /// `AGENTS.md`); absent for files loaded directly. Added in Claude Code 2.1.285+.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// Plan file surfaced into the conversation with its full text inlined in `plan_content`; the
/// `plan_mode*` reminders identify their plan only by path. Added in Claude Code 2.1.158+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PlanFileReference {
    pub plan_file_path: String,
    pub plan_content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PlanModeAttachment {
    pub reminder_type: String,
    pub is_sub_agent: bool,
    pub plan_file_path: String,
    pub plan_exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PlanModeExitAttachment {
    pub plan_file_path: String,
    pub plan_exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PlanModeReentryAttachment {
    pub plan_file_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct QueuedCommand {
    pub prompt: String,
    /// The message this queued command originated from. Added in Claude Code 2.1.238+, and emitted
    /// as snake_case unlike its camelCase siblings, so the rename is spelled out here.
    #[serde(rename = "source_uuid")]
    pub source_uuid: Option<Uuid>,
    /// Links this attachment to the `queue-operation` record that delivered it, which carries the
    /// same id as camelCase `deliveryId`. Added in Claude Code 2.1.296+, snake_case like
    /// `source_uuid`.
    #[serde(rename = "delivery_id")]
    pub delivery_id: Option<DeliveryId>,
    pub command_mode: String,
    /// Who queued the command (e.g. `{"kind":"human"}`); absent in logs before Claude Code
    /// 2.1.197. Reuses [`MessageOrigin`] since both carry the same `kind` discriminator.
    pub origin: Option<MessageOrigin>,
    /// When the command was queued; absent in logs before Claude Code 2.1.197.
    pub timestamp: Option<DateTime<Utc>>,
    /// Undocumented flag first observed (as `true`, on a human-originated `prompt` command) in
    /// Claude Code 2.1.280; its meaning relative to `origin` is unknown. `Option` because earlier
    /// logs omit it.
    pub human_turn: Option<bool>,
    /// Resource totals of the background task a `task-notification` command reports on. Observed
    /// in Claude Code 2.1.280+; other command modes omit it.
    pub usage: Option<QueuedCommandUsage>,
    /// Observed (as `true`) on a peer hand-back command, which is injected as a system reminder
    /// rather than typed by the user. Added in Claude Code 2.1.285+.
    pub is_meta: Option<bool>,
    /// The id of the `<system-reminder id=...>` frame the command was rendered into, linking it to
    /// the attachment line's rendered text. Added in Claude Code 2.1.285+.
    pub reminder_id: Option<String>,
    /// The background task run a `task-notification` command reports on, matching
    /// [`MessageOrigin::run_id`]. Added in Claude Code 2.1.296+.
    pub run_id: Option<RunId>,
    /// Observed in Claude Code 2.1.332+.
    pub row_source: Option<RowSource>,
}

/// Which component wrote a user or queued-command row. A strict enum so a new source surfaces as
/// a parse error. Added in Claude Code 2.1.332+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowSource {
    /// Rows Claude Code injects itself, e.g. local-command caveats.
    Harness,
    /// Rows from local input, e.g. `!` bash-mode output.
    Local,
    /// Rows a hook queued, e.g. task notifications.
    Hook,
    /// Rows replayed into a transcript, e.g. a subagent's opening prompt.
    Recorded,
}

/// Why Claude Code did not treat an MCP call as read-only. A strict enum so a new reason surfaces
/// as a parse error. Added in Claude Code 2.1.332+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpCallNotReadOnly {
    /// The tool does not declare a `readOnlyHint` annotation.
    NoHint,
}

/// What produced an assistant turn. A strict enum so a new producer surfaces as a parse error.
/// Added in Claude Code 2.1.332+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MadeBy {
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct QueuedCommandUsage {
    pub total_tokens: u64,
    pub tool_uses: u64,
    pub duration_ms: u64,
}

/// Preserves the warning Claude Code emits when `Read` returns only part of an oversized result,
/// so transcript consumers do not mistake that page for the complete tool output. Observed in
/// Claude Code 2.1.206+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ReadTruncationNotice {
    pub banner: String,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
}

/// The schema-conforming result a tool (e.g. a workflow subagent) returned. `data` is kept opaque
/// because its shape is whatever schema the caller asked for, not a Claude Code protocol type.
/// Added in Claude Code 2.1.270+.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct StructuredOutput {
    pub data: HashMap<String, serde_json::Value>,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
}

/// The remote-session settings Claude Code injects into a turn: the attribution lines to append to
/// commits and pull requests, the session's remote URL, and whether Claude Code manages each of
/// them. Added in Claude Code 2.1.270+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct RemoteSessionChange {
    /// Only ever observed null, but emitted on every payload.
    #[serde(deserialize_with = "deserialize_required_nullable_string")]
    pub url: Option<String>,
    pub commit: String,
    pub pr: String,
    pub send_user_file_hint: bool,
    pub managed_commit: bool,
    pub managed_pr: bool,
}

fn deserialize_required_nullable_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SkillListing {
    pub content: String,
    pub skill_count: u32,
    pub is_initial: bool,
    /// Skill names summarized in `content`; absent in older Claude Code logs that listed only
    /// `content`. Added in Claude Code 2.1.158+.
    pub names: Option<Vec<String>>,
    /// Opaque 16-hex-digit digests; nothing downstream reads them. Added in Claude Code 2.1.310+.
    pub digests: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct TaskReminder {
    pub content: Vec<TaskReminderItem>,
    pub item_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct TaskReminderItem {
    pub id: String,
    pub subject: String,
    pub description: String,
    pub active_form: Option<String>,
    pub status: String,
    pub blocks: Vec<String>,
    pub blocked_by: Vec<String>,
}

/// Progress record for a background agent Claude Code spawned (e.g. a subagent task). Added in
/// Claude Code 2.1.214+. `task_type` and `status` are `String` rather than strict enums because
/// their runtime-lifecycle vocabularies are undocumented and volatile (a still-running agent's
/// `status` becomes another value once it finishes), and nothing downstream reads them — mirroring
/// the `String`-typed `status` on `TaskReminderItem`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct TaskStatus {
    pub task_id: String,
    pub task_type: String,
    pub description: String,
    pub status: String,
    pub delta_summary: String,
    pub output_file_path: String,
}

/// The `<total_tokens>` budget reminder Claude Code injects into a turn. Added in Claude Code
/// 2.1.226+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct TotalTokensReminder {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "subtype")]
#[serde(rename_all = "snake_case")]
pub enum SystemLogLine {
    Error(SystemLogError),
    CompactBoundary(CompactBoundary),
    MicrocompactBoundary(MicrocompactBoundary),
    Informational(SystemLogInformational),
    ApiError(SystemLogError),
    LocalCommand(LocalCommandLog),
    ScheduledTaskFire(ScheduledTaskFire),
    StopHookSummary(StopHookSummary),
    TurnDuration(TurnDuration),
    ModelRefusalFallback(ModelRefusalFallback),
    ModelRefusalNoFallback(ModelRefusalNoFallback),
    ModelConsentFallback(ModelConsentFallback),
    AwaySummary(AwaySummary),
    AgentsKilled(AgentsKilled),
}

/// Records that Claude Code terminated the session's still-running background agents. Shaped like
/// [`AwaySummary`] minus its `content` because the event carries no message of its own. Added in
/// Claude Code 2.1.238+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AgentsKilled {
    pub parent_uuid: Uuid,
    pub is_sidechain: bool,
    pub git_branch: Option<String>,
    pub slug: Option<String>,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub is_meta: bool,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    pub entrypoint: Option<String>,
}

/// The recap Claude Code writes while the user is away from the session (suppressible via
/// `/config`). Like [`SystemLogInformational`] but without `level`, with a required `parentUuid`,
/// and with `sessionKind`. Added in Claude Code 2.1.238+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AwaySummary {
    pub parent_uuid: Uuid,
    pub is_sidechain: bool,
    pub git_branch: Option<String>,
    pub slug: Option<String>,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub content: String,
    pub is_meta: bool,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    pub entrypoint: Option<String>,
    pub session_kind: Option<SessionKind>,
}

/// Records Claude Code's session-level fallback when the selected model requires usage-credit
/// consent that is unavailable. This is distinct from `ModelRefusalFallback`: no request was
/// refused and no assistant messages were retracted. Added in Claude Code 2.1.206+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModelConsentFallback {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    pub content: String,
    pub level: String,
    /// Kept raw because consent handling may add choices beyond the observed `switch_default`.
    pub choice: String,
    pub original_model: Model,
    pub fallback_model: Model,
    pub persisted_as_default: bool,
    pub is_meta: bool,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    /// Claude Code writes both session-id spellings on this record; separate fields avoid serde's
    /// duplicate-field rejection while preserving the exact wire shape.
    #[serde(rename = "session_id")]
    pub session_id_snake: Uuid,
    pub user_type: String,
    pub entrypoint: Option<String>,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    pub slug: Option<String>,
}

/// Emitted when a model's safety measures refuse a request and Claude Code retries it on a
/// fallback model (e.g. Fable 5 → Opus 4.8); the refused assistant turns are listed in
/// `retracted_message_uuids`. Added in Claude Code 2.1.170+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModelRefusalFallback {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub content: String,
    pub level: String,
    /// Only `"retry"` has been observed (the refused request replays on
    /// `fallback_model`); kept as a raw `String` because Claude Code may add
    /// other recovery directives and a strict enum would break parsing.
    pub direction: String,
    /// Only `"refusal"` has been observed; raw `String` for the same
    /// forward-compatibility reason as `direction`.
    pub trigger: String,
    /// How far the fallback applies (observed: `"session"`); raw `String` for the same
    /// forward-compatibility reason as `direction`, and `Option` because pre-2.1.270 records
    /// omit it. Added in Claude Code 2.1.270+.
    pub scope: Option<String>,
    pub original_model: Model,
    pub fallback_model: Model,
    pub request_id: String,
    /// Structured refusal category from the API's `stop_details` (e.g. "cyber", "bio");
    /// `null` when the API supplied none.
    pub api_refusal_category: Option<String>,
    /// See `api_refusal_category`: the API's free-text refusal explanation, when present.
    pub api_refusal_explanation: Option<String>,
    pub is_meta: bool,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    /// Assistant turns retracted because they came from the refused request.
    pub retracted_message_uuids: Vec<Uuid>,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
    /// The user message whose request was refused; `null` when Claude Code recorded none.
    /// Added in Claude Code 2.1.201+.
    pub refused_user_message_uuid: Option<Uuid>,
}

/// Records a refusal when Claude Code has no fallback model to retry with. Its distinct subtype
/// carries no retry direction, fallback model, or retracted-turn list. Added in Claude Code 2.1.270+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModelRefusalNoFallback {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    pub content: String,
    pub level: String,
    pub original_model: Model,
    pub request_id: String,
    pub api_refusal_category: Option<String>,
    pub api_refusal_explanation: Option<String>,
    pub refused_user_message_uuid: Option<Uuid>,
    pub is_meta: bool,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    pub entrypoint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct LocalCommandLog {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub content: String,
    pub level: String,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    pub is_meta: bool,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
    /// The slash command whose output `content` records, structured rather than parsed out of the
    /// rendered text. Added in Claude Code 2.1.296+.
    pub command_run: Option<LocalCommandRun>,
}

/// Observed with `command` lacking its leading slash (e.g. `rename`) and `args` as the raw,
/// unsplit argument string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalCommandRun {
    pub command: String,
    pub args: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct StopHookSummary {
    pub parent_uuid: Uuid,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub hook_count: usize,
    pub hook_infos: Vec<HookInfo>,
    pub hook_errors: Vec<HookError>,
    /// Only ever observed as an empty array. The `()` element type rejects a populated payload for
    /// the same reason as `hook_additional_context`. Added in Claude Code 2.1.332+.
    pub failed_hook_error_indexes: Option<Vec<()>>,
    /// Only ever observed as an empty array, and absent before Claude Code 2.1.170. The
    /// element type is `()` (which only deserializes from JSON null) so a future populated
    /// payload fails to parse, surfacing as a partial-failure warning that forces us to
    /// model its real shape.
    pub hook_additional_context: Option<Vec<()>>,
    pub prevented_continuation: bool,
    pub stop_reason: String,
    pub has_output: bool,
    pub level: String,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    #[serde(rename = "toolUseID")]
    pub tool_use_id: String,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
    /// Claude Code 2.1.206+ repeats the session id under the snake_case key `session_id` alongside
    /// the camelCase `sessionId` (`session_id` above); the two always carry the same value. Modeled
    /// as its own field rather than a `#[serde(alias)]` on `session_id` because both keys appear at
    /// once, which serde would reject as a duplicate. `Option` so pre-2.1.206 lines still parse.
    /// The duplication is variant-specific, so this stays here rather than on a shared system
    /// envelope; `model_consent_fallback` models its own duplicate the same way.
    #[serde(rename = "session_id")]
    pub session_id_snake: Option<Uuid>,
    pub session_kind: Option<SessionKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookInfo {
    pub command: String,
    pub duration_ms: Option<u64>,
}

/// Hook errors from Claude Code, supporting both legacy and current formats to maintain
/// backward compatibility when parsing logs from different Claude Code versions. Uses untagged
/// serde to automatically deserialize either format without requiring version detection logic.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HookError {
    /// String-only format introduced in Claude Code 2.0.47 to simplify error reporting
    /// when command and exit_code details aren't available or relevant
    String(String),
    /// Structured format used in earlier versions to provide additional debugging context
    /// about which hook failed and how
    Structured(HookErrorDetails),
}

// Accessors that preserve a uniform interface across the legacy string-only and
// structured hook error formats. Keep these available in normal builds so
// downstream crates can inspect parsed hook errors without matching variants.
impl HookError {
    pub fn message(&self) -> &str {
        match self {
            HookError::String(s) => s,
            HookError::Structured(details) => &details.message,
        }
    }

    pub fn command(&self) -> Option<&str> {
        match self {
            HookError::String(_) => None,
            HookError::Structured(details) => details.command.as_deref(),
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        match self {
            HookError::String(_) => None,
            HookError::Structured(details) => details.exit_code,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct HookErrorDetails {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SystemLogError {
    pub parent_uuid: Uuid,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: String,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub level: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<serde_json::Value>,
    pub error: SystemErrorBody,
    pub retry_in_ms: f64,
    pub retry_attempt: usize,
    pub max_retries: usize,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
}

/// The `error` payload of a system `error`/`api_error` line arrives in two distinct
/// envelopes with no discriminator field, so they are matched structurally. `Client`
/// is listed first because its required `message`/`formatted` fields are absent from
/// the SDK envelope; this makes disambiguation depend on differing *required* fields
/// rather than on `deny_unknown_fields` being honored inside `#[serde(untagged)]`,
/// which serde does not guarantee.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SystemErrorBody {
    /// Claude Code's networking-layer error wrapper (seen from Claude Code 2.1.158):
    /// a human-formatted message plus connection / rate-limit diagnostics.
    Client(SystemLogClientError),
    /// Anthropic SDK `APIError` shape: HTTP status with optional headers/requestID/cause.
    Sdk(SystemLogErrorError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SystemLogClientError {
    pub message: String,
    /// Absent when the failure happens before an HTTP response exists (e.g. a request
    /// timeout), so no status code or request id was ever assigned. Unlike `connection` /
    /// `rate_limits` below (always present, as explicit null or a payload), these keys are
    /// omitted from the wire entirely on such failures, so serialization skips `None` to
    /// round-trip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// See `status`: absent on pre-response failures such as timeouts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub formatted: String,
    /// Always present on the wire (so serialized as explicit null rather than skipped):
    /// null for HTTP-level failures, populated with socket diagnostics for
    /// connection-level failures (e.g. ECONNRESET; seen from Claude Code 2.1.170).
    pub connection: Option<SystemErrorConnection>,
    pub is_network_down: bool,
    /// Only ever observed as JSON null, but always present on the wire, so it is
    /// serialized as explicit null rather than skipped. Typed as `Option<()>` rather than
    /// a guessed struct or `serde_json::Value` so any future populated payload fails to
    /// parse, surfacing as a partial-failure warning that forces us to model its real shape.
    pub rate_limits: Option<()>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SystemErrorConnection {
    pub code: String,
    pub message: String,
    /// The wire key is `isSSLError`, which `rename_all = "camelCase"` would expect as
    /// `isSslError`, so the exact upstream capitalization is pinned explicitly.
    #[serde(rename = "isSSLError")]
    pub is_ssl_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SystemLogErrorError {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<HashMap<String, String>>,
    /// This envelope's wire key is `requestID` (capital D), intentionally distinct from
    /// `SystemLogClientError`'s `requestId` — they are different upstream shapes, so do not
    /// "normalize" the capitalization or one of the two envelopes will stop parsing.
    #[serde(rename = "requestID")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<serde_json::Value>,
}

macro_rules! define_boundary_log {
    (
        $(#[$struct_meta:meta])*
        $name:ident,
        parent_uuid: $parent_uuid:ty,
        $(logical_parent_uuid: $logical_parent_uuid:ty,)?
        metadata: $metadata_field:ident => $metadata_ty:ty,
        derives: [$($derive:tt)+]
    ) => {
        $(#[$struct_meta])*
        #[derive($($derive)+)]
        #[serde(rename_all = "camelCase")]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            pub parent_uuid: $parent_uuid,
            $(pub logical_parent_uuid: $logical_parent_uuid,)?
            pub is_sidechain: bool,
            pub user_type: String,
            pub cwd: String,
            pub session_id: Uuid,
            pub version: String,
            pub git_branch: String,
            /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
            pub slug: Option<String>,
            pub content: String,
            /// Optional because Claude Code 2.1.214 stopped emitting `isMeta` on `compact_boundary`
            /// records; older records still carry it and it is only read for schema completeness.
            /// `MicrocompactBoundary` shares this field via the macro, so its `isMeta` is optional
            /// too as a byproduct rather than an independently observed omission.
            pub is_meta: Option<bool>,
            pub timestamp: DateTime<Utc>,
            pub uuid: Uuid,
            pub level: String,
            pub $metadata_field: $metadata_ty,
            /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
            pub entrypoint: Option<String>,
            pub session_kind: Option<SessionKind>,
        }
    };
}

define_boundary_log! {
    CompactBoundary,
    parent_uuid: Option<Uuid>,
    logical_parent_uuid: Uuid,
    metadata: compact_metadata => CompactMetadata,
    derives: [Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize]
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SystemLogInformational {
    /// `null` when the notice is written before any conversation message exists (e.g. a plugin
    /// hook-skip notice at session start). Observed in Claude Code 2.1.310.
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    pub git_branch: Option<String>,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub content: String,
    pub is_meta: bool,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    pub level: String,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
}

/// `trigger` and `pre_tokens` are the only fields present before Claude Code 2.1.158; the
/// preserved-segment fields arrived in 2.1.158, `cumulative_dropped_tokens` in 2.1.197,
/// `messages_summarized` in 2.1.214, and `pre_compact_artifact_read_versions` in 2.1.302. All stay
/// `Option` so older records still parse.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct CompactMetadata {
    pub trigger: String,
    pub pre_tokens: usize,
    pub post_tokens: Option<usize>,
    pub duration_ms: Option<u64>,
    pub pre_compact_discovered_tools: Option<Vec<String>>,
    pub preserved_segment: Option<PreservedSegment>,
    pub preserved_messages: Option<PreservedMessages>,
    /// Running total of tokens dropped across all compactions in the session. Added in Claude
    /// Code 2.1.197+.
    pub cumulative_dropped_tokens: Option<usize>,
    /// Count of messages folded into the summary by this compaction. Added in Claude Code 2.1.214+.
    pub messages_summarized: Option<usize>,
    /// Added in Claude Code 2.1.302+.
    pub pre_compact_artifact_read_versions: Option<Vec<ArtifactReadVersion>>,
}

/// `ver` is an opaque version token (e.g. `1792695947-e6cc`), so it stays a raw string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactReadVersion {
    pub slug: String,
    pub ver: String,
}

/// Added in Claude Code 2.1.158+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PreservedSegment {
    pub head_uuid: Uuid,
    pub anchor_uuid: Uuid,
    pub tail_uuid: Uuid,
}

/// Added in Claude Code 2.1.158+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PreservedMessages {
    pub anchor_uuid: Uuid,
    pub uuids: Vec<Uuid>,
    pub all_uuids: Vec<Uuid>,
}

define_boundary_log! {
    /// Microcompact boundary event from Claude Code 2.1.12+. Unlike full compaction,
    /// microcompaction selectively removes tool use content to reduce context size while
    /// preserving conversation flow.
    MicrocompactBoundary,
    parent_uuid: Uuid,
    metadata: microcompact_metadata => MicrocompactMetadata,
    derives: [Debug, Clone, PartialEq, Eq, Serialize, Deserialize]
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct MicrocompactMetadata {
    pub trigger: String,
    pub pre_tokens: usize,
    pub tokens_saved: usize,
    pub compacted_tool_ids: Vec<String>,
    #[serde(rename = "clearedAttachmentUUIDs")]
    pub cleared_attachment_uuids: Vec<Uuid>,
}

/// Shared by [`ScheduledTaskInfo`] and [`UserLogLine::scheduled_task_id`] so the link from a
/// scheduled turn back to the task that fired it is visible in the types.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScheduledTaskId(pub String);

/// Shared by [`MessageOrigin::run_id`] and [`QueuedCommand::run_id`] so the link between a
/// task-notification turn and the queued command that delivered it is visible in the types.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub String);

/// Shared by [`QueueOperation::delivery_id`] and [`QueuedCommand::delivery_id`] so the link between
/// a queue removal and the attachment it delivered is visible in the types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeliveryId(pub Uuid);

/// `taskId`/`cron`/`prompt`/`taskKind`/`cronKind` are always emitted together on the wire (first
/// observed in Claude Code 2.1.280; older records omit all of them), so they are grouped into one
/// type rather than sibling `Option` fields, which would make a half-present payload
/// representable.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ScheduledTaskInfo {
    pub task_id: ScheduledTaskId,
    pub cron: String,
    pub prompt: String,
    pub task_kind: ScheduledTaskKind,
    pub cron_kind: ScheduledTaskKind,
}

/// Kind of scheduled task (`taskKind`) and of its schedule (`cronKind`); both carry the same
/// vocabulary on the wire. Only `loop` has been observed, but it is a strict enum (like
/// [`SessionKind`]) so a new kind surfaces as a parse error rather than being accepted silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScheduledTaskKind {
    Loop,
}

/// Deserializes via `ScheduledTaskFireWire` because the [`ScheduledTaskInfo`] fields are wire-level
/// siblings of the envelope rather than a nested object, and `#[serde(flatten)]` cannot be combined
/// with `#[serde(deny_unknown_fields)]` on this struct directly.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(try_from = "ScheduledTaskFireWire")]
pub struct ScheduledTaskFire {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    pub is_meta: bool,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
    #[serde(flatten)]
    pub task: Option<ScheduledTaskInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
struct ScheduledTaskFireWire {
    parent_uuid: Option<Uuid>,
    is_sidechain: bool,
    user_type: String,
    cwd: String,
    session_id: Uuid,
    version: String,
    git_branch: String,
    slug: Option<String>,
    content: String,
    timestamp: DateTime<Utc>,
    uuid: Uuid,
    is_meta: bool,
    entrypoint: Option<String>,
    task_id: Option<ScheduledTaskId>,
    cron: Option<String>,
    prompt: Option<String>,
    task_kind: Option<ScheduledTaskKind>,
    cron_kind: Option<ScheduledTaskKind>,
}

impl TryFrom<ScheduledTaskFireWire> for ScheduledTaskFire {
    type Error = String;

    fn try_from(wire: ScheduledTaskFireWire) -> Result<Self, Self::Error> {
        let task = match (
            wire.task_id,
            wire.cron,
            wire.prompt,
            wire.task_kind,
            wire.cron_kind,
        ) {
            (Some(task_id), Some(cron), Some(prompt), Some(task_kind), Some(cron_kind)) => {
                Some(ScheduledTaskInfo {
                    task_id,
                    cron,
                    prompt,
                    task_kind,
                    cron_kind,
                })
            }
            (None, None, None, None, None) => None,
            _ => {
                return Err(
                    "`taskId`, `cron`, `prompt`, `taskKind`, and `cronKind` must all be present \
                     or all be absent"
                        .to_string(),
                );
            }
        };
        Ok(Self {
            parent_uuid: wire.parent_uuid,
            is_sidechain: wire.is_sidechain,
            user_type: wire.user_type,
            cwd: wire.cwd,
            session_id: wire.session_id,
            version: wire.version,
            git_branch: wire.git_branch,
            slug: wire.slug,
            content: wire.content,
            timestamp: wire.timestamp,
            uuid: wire.uuid,
            is_meta: wire.is_meta,
            entrypoint: wire.entrypoint,
            task,
        })
    }
}

/// Duration of a single turn (user message → assistant response cycle).
/// Added in Claude Code 2.0.51+ for performance tracking.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct TurnDuration {
    pub parent_uuid: Uuid,
    pub is_sidechain: bool,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub duration_ms: u64,
    pub timestamp: DateTime<Utc>,
    pub uuid: Uuid,
    pub is_meta: bool,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
    /// Number of messages in the turn. Added in Claude Code 2.1.104+.
    pub message_count: Option<u32>,
    /// Background agents still running when the turn completed. Added in Claude Code 2.1.170+.
    pub pending_background_agent_count: Option<u32>,
    /// Optional because only workflow-enabled turns emit this count. Observed in Claude Code
    /// 2.1.206+.
    pub pending_workflow_count: Option<u32>,
    pub session_kind: Option<SessionKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FileHistorySnapshot {
    pub message_id: Uuid,
    pub snapshot: FileHistorySnapshotSnapshot,
    pub is_snapshot_update: bool,
}

/// Incremental file-history record noting a single tracked file's backup, emitted between the full
/// `file-history-snapshot` records rather than re-emitting the whole snapshot. Added in Claude Code
/// 2.1.214+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FileHistoryDelta {
    pub message_id: Uuid,
    pub snapshot_message_id: Uuid,
    pub tracking_path: String,
    pub backup: FileHistoryBackup,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FileHistoryBackup {
    /// Null when Claude Code records the backup before the backup file itself exists (observed on
    /// deltas for newly tracked files).
    pub backup_file_name: Option<String>,
    pub version: u32,
    pub backup_time: DateTime<Utc>,
    /// Optional because otherwise valid observed records may omit `realParentDir`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub real_parent_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct Summary {
    pub summary: String,
    pub leaf_uuid: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct FileHistorySnapshotSnapshot {
    pub message_id: Uuid,
    pub tracked_file_backups: HashMap<String, serde_json::Value>,
    pub timestamp: DateTime<Utc>,
    /// Marks a snapshot taken before a checkpoint rather than as part of ordinary file tracking.
    /// Optional because Claude Code only emits it on checkpoint snapshots.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_checkpoint: Option<bool>,
}

/// Task execution state tracked in Claude Code's todo system. These states enable Claude Code
/// to persist task progress across session restarts and provide status visibility in the UI.
/// The linear progression (Pending → InProgress → Completed) ensures only one task is active
/// at a time, preventing execution chaos from parallel task attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// Task item from Claude Code's todo tracking system. Todos are persisted in log files to enable
/// session recovery after crashes or disconnections - Claude Code can resume incomplete work by
/// reading the last todo state from logs. Storing both imperative and continuous forms avoids
/// complex string transformations and ensures consistent UI messaging across different task states.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub struct Todo {
    /// Task description in imperative form (e.g., "Run tests")
    pub content: String,
    /// Task status
    pub status: TodoStatus,
    /// Present continuous form for display during execution (e.g., "Running tests")
    pub active_form: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct UserLogLine {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    /// Identifier for the agent/task that created this message. None for main conversation messages.
    pub agent_id: Option<String>,
    pub user_type: String,
    pub cwd: String,
    pub session_id: Uuid,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub message: LogMessage,
    pub is_meta: Option<bool>,
    pub uuid: Uuid,
    pub timestamp: DateTime<Utc>,
    pub tool_use_result: Option<ToolUseResult>,
    pub thinking_metadata: Option<ThinkingMetadata>,
    pub is_visible_in_transcript_only: Option<bool>,
    pub is_compact_summary: Option<bool>,
    /// Metadata about the summarization that produced this compact-summary turn; present only
    /// alongside `is_compact_summary`, hence `Option`. Added in Claude Code 2.1.214+.
    pub summarize_metadata: Option<SummarizeMetadata>,
    /// Todo list from Claude Code 2.0.47+. Contains tasks being tracked in the conversation.
    pub todos: Option<Vec<Todo>>,
    /// Whether the tool call this result answers ran in Claude Code's sandbox. Added in Claude
    /// Code 2.1.310+.
    pub sandboxed: Option<bool>,
    /// UUID of the assistant message that triggered the tool use. Added in Claude Code 2.0.51+.
    #[serde(rename = "sourceToolAssistantUUID")]
    pub source_tool_assistant_uuid: Option<Uuid>,
    /// Id of the `tool_use` block this turn responds to (an Anthropic `toolu_…` id,
    /// not a UUID). Added in Claude Code 2.1.170+.
    #[serde(rename = "sourceToolUseID")]
    pub source_tool_use_id: Option<String>,
    /// Optional because ordinary user turns and non-terminal tool results omit this workflow
    /// control flag. Observed in Claude Code 2.1.206+.
    pub tool_ends_turn: Option<bool>,
    /// Prompt identifier for tracking prompt lineage. Added in Claude Code 2.1.77+.
    pub prompt_id: Option<Uuid>,
    /// How the prompt was submitted (e.g., "typed"). Added in Claude Code 2.1.170+.
    pub prompt_source: Option<String>,
    /// Observed in Claude Code 2.1.332+.
    pub row_source: Option<RowSource>,
    /// Unix epoch milliseconds when the prompt was sent. Observed in Claude Code 2.1.332+.
    pub sent_at_ms: Option<u64>,
    /// Marks a row that carries hook output, such as stop-hook feedback. Observed in Claude Code
    /// 2.1.332+.
    pub hook_text: Option<bool>,
    /// The framing text Claude Code puts before the hook output. Observed in Claude Code 2.1.332+.
    pub hook_text_lead: Option<String>,
    /// Whether the turn originated from a human or another source; preserved because strict
    /// deserialization would otherwise discard the entire conversation record. Added in 2.1.278+.
    pub turn_origin: Option<String>,
    /// `promptId` of the prompt that started this turn. Observed in Claude Code 2.1.332+.
    pub turn_prompt_id: Option<Uuid>,
    /// Where this turn sits in the session's prompt/turn sequence. Added in Claude Code 2.1.285+.
    pub turn_position: Option<TurnPosition>,
    /// The scheduled task that produced this turn. Present only on scheduled turns. Observed in
    /// Claude Code 2.1.280+.
    pub scheduled_task_id: Option<ScheduledTaskId>,
    /// The `uuid` of the `scheduled_task_fire` record that produced this turn. Present only on
    /// scheduled turns. Observed in Claude Code 2.1.280+.
    pub scheduled_fire_id: Option<Uuid>,
    /// Current permission mode. Added in Claude Code 2.1.77+.
    pub permission_mode: Option<PermissionMode>,
    /// Plan content when in plan mode. Added in Claude Code 2.1.77+.
    pub plan_content: Option<String>,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
    /// Origin of the message (e.g., task-notification). Added in Claude Code 2.1.104+.
    pub origin: Option<MessageOrigin>,
    /// Set when this user turn interrupted a streaming assistant message; holds that message's id
    /// (an Anthropic `msg_…` id, not a UUID). Can be `null` in the log, hence `Option`.
    /// Added in Claude Code 2.1.158+.
    pub interrupted_message_id: Option<String>,
    /// Present only on user turns that deliver an MCP tool result; absent on ordinary turns and on
    /// built-in (non-MCP) tool results, hence `Option`. Added in Claude Code 2.1.158+.
    pub mcp_meta: Option<McpMeta>,
    /// Present only on MCP tool results. Observed in Claude Code 2.1.332+.
    pub mcp_call_not_read_only: Option<McpCallNotReadOnly>,
    /// Why the tool call this turn responds to produced no normal result (a denial or an
    /// interruption); present only on the user turn carrying that call's error `tool_result`,
    /// absent otherwise, hence `Option`. Added in Claude Code 2.1.201+.
    pub tool_denial_kind: Option<ToolDenialKind>,
    /// Preserved despite not driving analysis so a feedback-bearing denial does not make strict
    /// deserialization discard the whole turn. Added in Claude Code 2.1.219+.
    pub user_feedback: Option<String>,
    /// Scheduling priority for a queued prompt (e.g. `later`); present only on turns that were
    /// queued rather than sent immediately, hence `Option`. Added in Claude Code 2.1.201+.
    pub queue_priority: Option<QueuePriority>,
    /// Marks a turn that was queued without the attachments Claude Code would normally inject
    /// alongside it (observed on injected task notifications). Only `true` has been observed, so
    /// `Option` doubles as the absent/false case. Added in Claude Code 2.1.257+.
    pub queue_skip_attachments: Option<bool>,
    /// Marks a queued turn recorded only in the transcript (observed on a task notification
    /// replayed after a restart). Only `true` has been observed, so `Option` doubles as the
    /// absent/false case. Added in Claude Code 2.1.296+.
    pub queue_transcript_only: Option<bool>,
    /// Marks a meta turn that accompanies the turn it was injected alongside (e.g. a skill's
    /// instructions carried with the prompt that invoked it) rather than standing on its own.
    /// Added in Claude Code 2.1.238+.
    pub turn_companion: Option<bool>,
    /// Context Claude Code hands its auto-mode safety classifier, logged as an embedded JSON
    /// *string* (newline-terminated) rather than a nested object. Kept opaque because the payload is
    /// the classifier's own undocumented, volatile schema and nothing downstream reads it; parsing it
    /// into typed fields would make every classifier-side addition a parse failure here.
    /// Added in Claude Code 2.1.238+.
    pub classifier_meta_lines: Option<String>,
    /// Claude Code 2.1.206+ repeats the session id under the snake_case key `session_id` alongside
    /// the camelCase `sessionId` (`session_id` above); the two always carry the same value. Modeled
    /// as its own field rather than a `#[serde(alias)]` on `session_id` because both keys appear at
    /// once, which serde would reject as a duplicate. `Option` so pre-2.1.206 lines still parse.
    #[serde(rename = "session_id")]
    pub session_id_snake: Option<Uuid>,
    pub session_kind: Option<SessionKind>,
    /// Ids of the images pasted into this turn, matching the `[Image #N]` placeholders in its text
    /// and the `image` content blocks carrying the data. Logged as `null` on turns with no paste, so
    /// `Option` covers both the null and the absent case. Added in Claude Code 2.1.257+.
    pub image_paste_ids: Option<Vec<u32>>,
    /// Structured environment context Claude Code sends alongside the request for server-side
    /// classification, the object-shaped counterpart of `classifier_meta_lines`. Absent on older
    /// lines, hence `Option`. Added in Claude Code 2.1.278+.
    pub server_classifier_context: Option<ServerClassifierContext>,
    /// How the tool call this turn's result answers was permitted; present only on tool-result
    /// turns. Added in Claude Code 2.1.296+.
    pub permission_decision: Option<PermissionDecision>,
}

/// The string fields stay `String` rather than strict enums because their vocabularies are
/// undocumented and nothing downstream reads them; see [`RuleSource`] for the exception.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct PermissionDecision {
    pub decision: String,
    pub source: String,
    /// Present on hook decisions and some config ones, absent on user decisions.
    pub reason_type: Option<String>,
    /// How long the grant lasts (observed: `once`). Added in Claude Code 2.1.310+.
    pub grant_scope: Option<String>,
    /// Observed only as `unknown`. Added in Claude Code 2.1.310+.
    pub reason_code: Option<String>,
    /// Settings scope that supplied the matching rule. Added in Claude Code 2.1.322+.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_source: Option<RuleSource>,
}

/// Strict, unlike its sibling [`PermissionDecision`] fields, so an unseen settings scope surfaces
/// as a parse error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleSource {
    LocalSettings,
    CliArg,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerClassifierContext {
    pub request: Uuid,
    pub context: ClassifierEnvironment,
}

/// Wire keys are snake_case, unlike the camelCase log envelope around them.
///
/// `platform` stays a `String` because its vocabulary (observed: `macos`) is undocumented and
/// nothing downstream reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifierEnvironment {
    pub git_state: ClassifierGitState,
    pub live_cwd: String,
    pub platform: String,
}

/// Untagged over the two shapes Claude Code emits, for the same reason as [`AutoModeExit`]: sibling
/// `Option` fields could represent a half-collected snapshot the wire format never produces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClassifierGitState {
    Collected(Box<CollectedGitState>),
    Pending(PendingGitState),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectedGitState {
    pub cwd: String,
    pub root: String,
    pub branch: String,
    pub default_branch: Option<String>,
    /// Observed `null` in Claude Code 2.1.332 for a jj workspace on a detached `HEAD`.
    pub status: Option<ClassifierGitStatus>,
    pub visibility: ClassifierGitVisibility,
}

/// Logged while Claude Code is still collecting git state: the collected keys are present but
/// always `null`, so they are `()` fields (serde reads `null` into `()`) that reject any value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingGitState {
    pub cwd: String,
    pub root: (),
    pub branch: (),
    pub default_branch: (),
    pub status: (),
    pub visibility: (),
    pub error: GitStateError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitStateError {
    Pending,
}

/// Only `null` has been observed for `porcelain`, so it is `()` like [`PendingGitState`]'s null
/// keys: the first non-null payload fails to parse and exposes the real shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifierGitStatus {
    pub clean: bool,
    pub counts: ClassifierGitCounts,
    pub porcelain: (),
    pub truncated: bool,
}

/// `untracked` has only been observed `null` alongside a populated `untracked_normal`, so it is
/// `Option` while its sibling counts are required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifierGitCounts {
    pub staged: u64,
    pub modified: u64,
    pub untracked: Option<u64>,
    pub untracked_normal: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifierGitVisibility {
    /// `null` in a repository with no remotes.
    pub origin: Option<ClassifierRemoteVisibility>,
    pub push_remote: Option<String>,
    pub remotes: Vec<ClassifierNamedRemote>,
    pub visibility_cache: Vec<ClassifierRemoteVisibility>,
}

/// `visibility` stays a `String` because its vocabulary (observed: `private`, `unknown`) is
/// undocumented and nothing downstream reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifierRemoteVisibility {
    pub host: String,
    pub remote: String,
    pub visibility: String,
}

/// Repeats [`ClassifierRemoteVisibility`]'s fields rather than flattening it because
/// `serde(flatten)` cannot be combined with `deny_unknown_fields`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifierNamedRemote {
    pub name: String,
    pub host: String,
    pub remote: String,
    pub visibility: String,
}

/// Summarization metadata on a compact-summary user turn. Added in Claude Code 2.1.214+.
///
/// `direction` is kept a `String` rather than a strict enum because its vocabulary (observed:
/// `"from"`) is undocumented and nothing downstream reads it, matching the parser's treatment of
/// other undocumented volatile vocabularies (e.g. [`TaskStatus`]'s `status`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct SummarizeMetadata {
    pub messages_summarized: usize,
    pub direction: String,
}

/// Strict envelope mirroring Claude Code's `mcpMeta` object. Kept `deny_unknown_fields` so a future
/// sibling key (which would be Claude Code protocol) surfaces as a parse error rather than being
/// silently dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct McpMeta {
    /// MCP `structuredContent`, whose shape is defined by the responding MCP server rather than by
    /// Claude Code; it therefore reuses the tool-defined [`ToolUseResult`] representation (as the
    /// sibling `tool_use_result` does) instead of a fixed schema. `None` when the server returns no
    /// structured content: the MCP spec makes it optional, and the untagged `ToolUseResult` cannot
    /// itself represent a JSON `null`.
    pub structured_content: Option<ToolUseResult>,
    /// MCP's reserved `_meta` object, carried through verbatim from the responding server's result
    /// (observed: `encoding`/`type`/`version` on a search-results payload). The MCP spec defines it
    /// as an open string-keyed object whose contents belong to the server, so unlike the rest of this
    /// envelope its keys are not Claude Code protocol and must not be validated; it is kept as an
    /// opaque map for the same reason [`ToolUseResult::Map`] is.
    #[serde(rename = "_meta")]
    pub meta: Option<HashMap<String, serde_json::Value>>,
}

/// Strict so a new producer surfaces as a parse error; only `session-task` (on a task
/// notification) has been observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageProducer {
    SessionTask,
}

/// Observed with `promptIndex` 0 on a system-injected task notification and 1 on the first typed
/// prompt, so a zero index does not mean "first prompt". Added in Claude Code 2.1.285+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct TurnPosition {
    pub prompt_index: u32,
    pub turn_index: u32,
}

/// Origin metadata for a message. Added in Claude Code 2.1.104+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct MessageOrigin {
    pub kind: String,
    /// What produced the message; absent on origins without a producer, hence `Option`. Added in
    /// Claude Code 2.1.285+.
    pub producer: Option<MessageProducer>,
    /// The remaining fields are observed only on `peer` origins (a message from another agent in the
    /// same session, e.g. a subagent hand-back). They stay independent `Option`s because only the
    /// hand-back shape has been observed, so which of them a plain peer message carries is unknown.
    /// Added in Claude Code 2.1.285+.
    ///
    /// The sending agent's address, as used in the `<agent-message from=...>` frame.
    pub from: Option<String>,
    pub sender_task_id: Option<String>,
    /// The sending agent's type (e.g. `openspec-verifier`), unlike `from`, which is its instance
    /// address. Added in Claude Code 2.1.296+.
    #[serde(rename = "name")]
    pub sender_agent_type: Option<String>,
    /// The peer's message text, without the system-reminder framing the prompt wraps it in.
    pub body: Option<String>,
    /// Marks the message as a subagent's final report to the agent that delegated to it.
    pub handback: Option<bool>,
    /// The background task run that a `task-notification` origin reports on. Added in Claude Code
    /// 2.1.296+.
    pub run_id: Option<RunId>,
    /// The kind of background task a `task-notification` origin reports on. Added in Claude Code
    /// 2.1.332+.
    pub task_kind: Option<TaskKind>,
}

/// Strict so a new task kind surfaces as a parse error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskKind {
    /// A background MCP tool call.
    McpTask,
}

/// Why a tool call produced no normal result: one of several denials, or (despite the wire name)
/// an interruption. Modeled as a strict enum (not a free `String`) so a new kind surfaces as a
/// parse error to be handled, matching the parser's fail-on-unknown stance. Added in Claude Code
/// 2.1.201+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolDenialKind {
    PermissionRule,
    /// The user manually rejected the tool call at the permission prompt. Added in Claude Code
    /// 2.1.201+.
    UserRejected,
    /// Auto mode could not classify the tool call because the safety classifier model was
    /// temporarily unavailable, so the call was denied rather than approved. Added in Claude Code
    /// 2.1.201+.
    AutomodeUnavailable,
    /// The session ended before the tool call's result was recorded, so its outcome is unknown.
    /// Added in Claude Code 2.1.296+.
    Interrupted,
}

/// Scheduling priority for a prompt queued while Claude Code was busy. Modeled as a strict enum
/// (not a free `String`) so a new priority surfaces as a parse error to be handled, matching the
/// parser's fail-on-unknown stance. Added in Claude Code 2.1.201+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QueuePriority {
    Later,
}

/// Kind of session a record belongs to. Only backgrounded sessions carry the field; ordinary
/// foreground sessions omit it entirely, so every site holds it as an `Option`. Modeled as a strict
/// enum (not a free `String`) so a new kind surfaces as a parse error to be handled, matching the
/// parser's fail-on-unknown stance. Added in Claude Code 2.1.238+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionKind {
    Bg,
}

/// Reasoning-effort level the assistant turn was generated at. Modeled as a strict enum (not a free
/// `String`) so a genuinely new level surfaces as a parse error to be handled, matching the parser's
/// fail-on-unknown stance; the variants are Claude Code's documented closed set. Added in Claude
/// Code 2.1.214+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// Permission mode for the conversation. Added in Claude Code 2.1.77+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    Default,
    Plan,
    AcceptEdits,
    Auto,
    BypassPermissions,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThinkingMetadata {
    pub level: String,
    pub disabled: bool,
    pub triggers: Vec<ThinkingTrigger>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThinkingTrigger {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolUseResult {
    String(String),
    Map(HashMap<String, serde_json::Value>),
    Vec(Vec<ToolUseResult>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct LogMessage {
    pub role: String,
    pub content: LogMessageContent,
}

pub type LogMessageContent = MessageContent<LogMessageTaggedContent>;

/// Message content is either a bare string or a list of blocks; generic over the block type so
/// logged messages and [`RequestBlobMessage`] share the envelope while accepting different blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(untagged)]
pub enum MessageContent<B> {
    String(String),
    Vec(Vec<B>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum LogMessageTaggedContent {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
        signature: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: HashMap<String, serde_json::Value>,
        /// Caller information for tool invocation tracking. Added in Claude Code 2.1.12+.
        caller: Option<ToolUseCaller>,
    },
    ToolResult(ToolResult),
    Document {
        source: DocumentSource,
    },
    /// An inline image block, observed inside tool_result content when a tool
    /// returns a screenshot (e.g. a subagent reading an image file). The wire
    /// `source` envelope is identical to `document`'s, so it reuses
    /// [`DocumentSource`].
    Image {
        source: DocumentSource,
    },
    ToolReference {
        tool_name: String,
    },
    /// Records that the request fell back from one model to another (e.g.
    /// Fable 5 → Opus 4.8 under load). The message-level `model` field carries
    /// the model that actually served the response (`to`). Added in Claude
    /// Code 2.1.170+.
    Fallback {
        from: FallbackModelRef,
        to: FallbackModelRef,
    },
}

/// Wire envelope for the `from`/`to` ends of a `fallback` content block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallbackModelRef {
    pub model: Model,
}

/// Caller information for tool use tracking. Added in Claude Code 2.1.12+.
/// Indicates how the tool was invoked (directly by the agent or through another mechanism).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolUseCaller {
    pub r#type: String,
}

/// Wire envelope for the binary payload of a `document` or `image` content
/// block; both block types share this exact shape on disk, so one struct
/// serves both variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentSource {
    /// Type of data encoding (currently only "base64" is used by Claude Code)
    pub r#type: String,
    /// MIME type of the document (e.g., "application/pdf", "image/png", "text/plain")
    pub media_type: String,
    /// The document data as a string. When `type` is "base64", this contains base64-encoded
    /// binary data. The parser accepts any string without validation.
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(untagged)]
pub enum ToolResult {
    Current {
        content: LogMessageContent,
        is_error: Option<bool>,
        tool_use_id: String,
    },
    V1 {
        tool_use_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct AssistantLogLine {
    pub parent_uuid: Option<Uuid>,
    pub is_sidechain: bool,
    /// Identifier for the agent/task that created this message. None for main conversation messages.
    pub agent_id: Option<String>,
    pub user_type: String,
    pub cwd: String,
    pub session_id: String,
    pub version: String,
    pub git_branch: String,
    /// Session slug identifier (e.g., "noble-floating-lemon"). Added in Claude Code 2.0.51.
    pub slug: Option<String>,
    pub message: AssistantLogMessage,
    pub request_id: Option<String>,
    /// The [`ApiRequest::id`] of the recorded request that produced this turn. Added in Claude Code
    /// 2.1.302+.
    pub request_ref: Option<Uuid>,
    /// Opaque identifiers/metadata that do not affect usage attribution.
    pub server_classifier_request: Option<String>,
    pub advisor_model: Option<String>,
    pub uuid: Uuid,
    pub timestamp: DateTime<Utc>,
    pub is_api_error_message: Option<bool>,
    /// Error type when this is an API error message (e.g., "invalid_request").
    pub error: Option<String>,
    /// Upstream HTTP status for an API-error message (e.g. 529), set alongside
    /// `is_api_error_message`/`error` on synthetic error turns. Added in Claude Code 2.1.158+.
    pub api_error_status: Option<u16>,
    /// Raw upstream error body for an API-error message (e.g. the full `429 {...}` JSON string
    /// returned by the API), set alongside `error`/`api_error_status`. Kept as the verbatim string
    /// Claude Code logged rather than a parsed struct because it is the provider's opaque payload.
    /// Added in Claude Code 2.1.201+.
    pub error_details: Option<String>,
    /// Client-side failure category for an API-error message (e.g. `tls_untrusted_ca`), more
    /// specific than `error`. Added in Claude Code 2.1.310+.
    pub api_error: Option<String>,
    /// Entry point that started the session (e.g., "cli"). Added in Claude Code 2.1.104+.
    pub entrypoint: Option<String>,
    /// Named subagent attributed with producing this message (e.g., "code-quality-reviewer").
    /// Present on subagent transcripts to associate the assistant turn with the spawning
    /// agent type. Added in Claude Code 2.1.141+.
    pub attribution_agent: Option<String>,
    /// Named skill attributed with producing this message (e.g., "plannotator-review").
    /// Present when the assistant turn was driven by a skill invocation.
    /// Added in Claude Code 2.1.141+.
    pub attribution_skill: Option<String>,
    /// MCP server and tool attributed with producing this message (e.g. server `project-tools`,
    /// tool `run_tests`). Set together when the assistant turn was driven by an MCP tool call,
    /// paralleling `attribution_agent`/`attribution_skill` above. Added in Claude Code 2.1.158+.
    pub attribution_mcp_server: Option<String>,
    pub attribution_mcp_tool: Option<String>,
    /// Claude Code 2.1.206+ repeats the session id under the snake_case key `session_id` alongside
    /// the camelCase `sessionId` (`session_id` above); the two always carry the same value. Modeled
    /// as its own field rather than a `#[serde(alias)]` on `session_id` because both keys appear at
    /// once, which serde would reject as a duplicate. `Option` so pre-2.1.206 lines still parse.
    /// Mirrors `session_id`'s `String` type here since assistant session ids are not parsed as UUIDs.
    #[serde(rename = "session_id")]
    pub session_id_snake: Option<String>,
    /// Kept separate from the message stop reason because interrupted responses can still have
    /// billable usage and must remain analyzable. Added in Claude Code 2.1.219+.
    pub is_aborted_mid_stream: Option<bool>,
    /// Marks a synthetic error turn that Claude Code recorded after the upstream response was cut
    /// off partway through streaming output, distinct from [`Self::is_aborted_mid_stream`], which
    /// records a response the client stopped. Added in Claude Code 2.1.257+.
    pub truncated_after_output: Option<bool>,
    /// Reasoning-effort level the turn was generated at (e.g. "xhigh"). `Option` so pre-2.1.214
    /// lines still parse. Added in Claude Code 2.1.214+.
    pub effort: Option<ReasoningEffort>,
    /// Effort requested for this turn alone, overriding the session's [`Self::effort`] (which then
    /// reports the raised level too). Null whenever the turn ran at the session level. Added in
    /// Claude Code 2.1.270+.
    pub per_turn_effort: Option<ReasoningEffort>,
    /// Observed in Claude Code 2.1.332+.
    pub made_by: Option<MadeBy>,
    /// Whether this block is kept if the rest of the reply is cut off. Observed in Claude Code
    /// 2.1.332+.
    pub stays_if_reply_is_cut: Option<bool>,
    pub session_kind: Option<SessionKind>,
    /// 0-based position of this line's content block within the API response it came from: Claude
    /// Code logs one assistant line per content block, so the lines sharing a `request_id` are
    /// distinguished by this index and it restarts at 0 for each response. `Option` so pre-2.1.257
    /// lines still parse. Added in Claude Code 2.1.257+.
    pub api_block_index: Option<u32>,
    /// Mirrors [`UserLogLine::image_paste_ids`]; only ever observed `null` on assistant turns, but
    /// Claude Code emits the key on both roles so the field is required for strict parsing to
    /// succeed. Added in Claude Code 2.1.257+.
    pub image_paste_ids: Option<Vec<u32>>,
    /// Quota state reported alongside a rate-limit error turn. `Option` because ordinary turns omit
    /// the key entirely. Added in Claude Code 2.1.257+.
    pub quota_limits: Option<QuotaLimits>,
    /// The tool inputs as they arrived on the wire, keyed by tool_use id. Kept opaque for the same
    /// reason as [`LogMessageTaggedContent::ToolUse`]'s `input`: the shape belongs to whichever tool was
    /// called. Added in Claude Code 2.1.270+.
    pub wire_tool_inputs: Option<HashMap<String, HashMap<String, serde_json::Value>>>,
    /// The working directory each tool call was issued against, keyed by tool_use id like
    /// [`Self::wire_tool_inputs`]. Added in Claude Code 2.1.270+.
    pub wire_ingest_context: Option<HashMap<String, WireIngestContext>>,
    /// Assistant turns this one replaces, e.g. the refused turns listed in the preceding
    /// [`ModelRefusalFallback`]'s `retracted_message_uuids` when the request was retried on the
    /// fallback model. Added in Claude Code 2.1.270+.
    pub supersedes_uuids: Option<Vec<Uuid>>,
    /// Added in Claude Code 2.1.296+, together with `thinking_display`.
    pub thinking_duration_ms: Option<u64>,
    /// Added in Claude Code 2.1.296+.
    pub thinking_display: Option<ThinkingDisplay>,
    /// The model id the user selected, which can differ from `message.model` by a capability
    /// decoration such as `[1m]`. Pricing keeps reading `message.model`, the model that actually
    /// served the turn. Added in Claude Code 2.1.296+.
    pub requested_model: Option<Model>,
    /// The prompt-cache TTL Claude Code requested for this turn. Added in Claude Code 2.1.322+.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_requested: Option<CacheTtl>,
    /// Milliseconds spent streaming this turn's tool inputs; absent on turns without tool calls.
    /// Added in Claude Code 2.1.322+.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_input_stream_ms: Option<u64>,
}

/// How thinking blocks were returned to the client. A strict enum because the API documents a
/// closed set (`summarized`/`omitted`), so a new mode surfaces as a parse error. Added in Claude
/// Code 2.1.296+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThinkingDisplay {
    Summarized,
    Omitted,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct WireIngestContext {
    pub cwd: String,
}

/// Quota/rate-limit state the API returned with a refused request, carried on the synthetic
/// assistant error turn Claude Code logs in its place. The `status`, `rate_limit_type`,
/// `overage_status`, `overage_disabled_reason`, and `upgrade_paths` vocabularies are undocumented
/// billing-side strings, so they stay `String` rather than strict enums; nothing downstream reads
/// them, and pricing comes from the turn's usage instead. Every observed payload carries all nine
/// keys, including the overage ones, so each field is required and a narrower shape surfaces as a
/// parse error rather than being silently accepted. Added in Claude Code 2.1.257+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct QuotaLimits {
    pub status: String,
    /// Unix epoch seconds, kept as the raw integer Claude Code logged rather than a `DateTime`
    /// because the field is recorded for schema completeness only.
    pub resets_at: i64,
    pub unified_rate_limit_fallback_available: bool,
    pub rate_limit_type: String,
    pub overage_status: String,
    pub overage_resets_at: i64,
    pub overage_disabled_reason: String,
    pub upgrade_paths: Vec<String>,
    pub is_using_overage: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantLogMessage {
    pub id: String,
    pub r#type: String,
    pub role: String,
    pub model: Model,
    pub container: Option<String>,
    pub content: LogMessageContent,
    pub stop_reason: Option<String>,
    pub stop_sequence: Option<String>,
    pub stop_details: Option<StopDetails>,
    pub usage: AssistantUsage,
    pub context_management: Option<serde_json::Value>,
    /// Diagnostic details from Claude Code about the request (e.g., cache miss reason).
    /// Added in Claude Code 2.1.141+.
    pub diagnostics: Option<Diagnostics>,
    /// Provider-managed data is unused by reports and can evolve independently.
    pub input_transformations: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostics {
    pub cache_miss_reason: Option<CacheMissReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum CacheMissReason {
    PreviousMessageNotFound,
    ToolsChanged {
        cache_missed_input_tokens: usize,
    },
    MessagesChanged {
        cache_missed_input_tokens: usize,
    },
    SystemChanged {
        cache_missed_input_tokens: usize,
    },
    /// The request was served by a different model than the cached prefix
    /// (caches are model-scoped), e.g. after a `fallback` content block.
    /// Added in Claude Code 2.1.170+.
    ModelChanged {
        cache_missed_input_tokens: usize,
    },
    Unavailable,
}

/// Stop details from the Anthropic Messages API. Added in Claude Code 2.1.77+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum StopDetails {
    EndTurn {
        stop_sequence: Option<String>,
    },
    StopSequence {
        stop_sequence: Option<String>,
    },
    MaxTokens {
        stop_sequence: Option<String>,
    },
    Refusal {
        category: String,
        explanation: String,
        fallback_has_prefill_claim: bool,
        recommended_model: Option<Model>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantUsage {
    pub input_tokens: usize,
    pub cache_creation_input_tokens: usize,
    pub cache_read_input_tokens: usize,
    pub cache_creation: AssistantCacheCreation,
    pub output_tokens: usize,
    /// Breakdown of `output_tokens`, not an addition to it. Added in Claude Code 2.1.238+.
    pub output_tokens_details: Option<OutputTokensDetails>,
    pub service_tier: Option<String>,
    pub server_tool_use: Option<ServerToolUse>,
    /// Geographic region where inference was performed. Added in Claude Code 2.1.12+.
    pub inference_geo: Option<String>,
    /// Iteration data for responses. Added in Claude Code 2.1.77+.
    pub iterations: Option<Vec<Iteration>>,
    /// Speed setting for the response. Added in Claude Code 2.1.77+.
    pub speed: Option<Speed>,
    /// Only ever observed `null`. Typed as `Option<()>` so any populated payload fails to parse:
    /// a credit could change what a response costs, so its real shape must be modeled rather than
    /// silently discarded. Added in Claude Code 2.1.285+.
    pub fallback_credit: Option<()>,
}

/// Added in Claude Code 2.1.238+. `thinking_tokens` is required because every observed payload
/// carries it, so a future breakdown that omits it surfaces as a parse error rather than a
/// silently-empty struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputTokensDetails {
    pub thinking_tokens: usize,
}

/// Iteration data from Claude Code's response. Added in Claude Code 2.1.77+ as empty objects,
/// populated with token counts in 2.1.104+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Iteration {
    pub input_tokens: Option<usize>,
    pub output_tokens: Option<usize>,
    pub cache_read_input_tokens: Option<usize>,
    pub cache_creation_input_tokens: Option<usize>,
    pub cache_creation: Option<AssistantCacheCreation>,
    pub r#type: Option<String>,
    /// Model that served this iteration; differs across iterations when the
    /// request fell back to another model (`type: "fallback_message"`).
    /// Added in Claude Code 2.1.170+.
    pub model: Option<Model>,
}

/// Speed setting for inference. Added in Claude Code 2.1.77+.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub enum Speed {
    Standard,
    Fast,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerToolUse {
    pub web_search_requests: usize,
    pub web_fetch_requests: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantCacheCreation {
    pub ephemeral_5m_input_tokens: usize,
    pub ephemeral_1h_input_tokens: usize,
}

#[cfg(test)]
pub async fn read_file(file: impl AsRef<Path>) -> miette::Result<Vec<LogLine>> {
    let string_contents = read_to_string(file).await.into_diagnostic()?;

    // Parse lines sequentially (each file is processed in parallel via rayon at a higher level)
    let log_lines: Result<Vec<LogLine>, _> = string_contents
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            serde_json::from_str::<LogLine>(line).inspect_err(|_| {
                println!("{line}");
            })
        })
        .collect();

    log_lines.into_diagnostic()
}
