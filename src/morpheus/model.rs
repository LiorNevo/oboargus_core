//! Morpheus conversation, turn, action, and approval records.
//!
//! Mirrors `specs/032-morpheus-agent-chat/data-model.md`. Statuses are stored as
//! text so the projection can be queried without custom SQL types; the enums
//! provide the only accepted values.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

/// Author of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    /// The user's turn.
    User,
    /// Morpheus's answer.
    Agent,
}

impl MessageRole {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
        }
    }

    /// Parses a stored role.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::User),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

/// Delivery/production state of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    /// Waiting for its turn to start.
    Queued,
    /// Content is being produced.
    Streaming,
    /// Finished successfully.
    Complete,
    /// Stopped by the user or a limit.
    Stopped,
    /// Failed.
    Failed,
}

impl MessageStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Streaming => "streaming",
            Self::Complete => "complete",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }
}

/// Lifecycle of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    /// Enqueued behind another turn.
    Queued,
    /// Actively calling the provider or a tool.
    Running,
    /// Waiting for an approval decision.
    AwaitingApproval,
    /// Waiting for a screen observation.
    AwaitingObservation,
    /// Waiting for a UI action result.
    AwaitingActionResult,
    /// Waiting for the browser to provide a requested skill body.
    AwaitingSkill,
    /// Finished successfully.
    Completed,
    /// Stopped by the user or a limit.
    Stopped,
    /// Failed.
    Failed,
}

impl TurnStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::AwaitingApproval => "awaiting_approval",
            Self::AwaitingObservation => "awaiting_observation",
            Self::AwaitingActionResult => "awaiting_action_result",
            Self::AwaitingSkill => "awaiting_skill",
            Self::Completed => "completed",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    /// True when no further work will occur.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Stopped | Self::Failed)
    }
}

/// Kind of activity step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// Reasoning summary (never hidden chain-of-thought).
    Reasoning,
    /// Tool invocation.
    Tool,
    /// Interface action.
    UiAction,
    /// Screen observation.
    Observation,
    /// Final answer.
    Answer,
    /// User-facing notice.
    Notice,
    /// A rendered interactive surface.
    Surface,
    /// Context compaction.
    Compaction,
    /// Skill load or attachment.
    Skill,
}

impl StepKind {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reasoning => "reasoning",
            Self::Tool => "tool",
            Self::UiAction => "ui_action",
            Self::Observation => "observation",
            Self::Answer => "answer",
            Self::Notice => "notice",
            Self::Surface => "surface",
            Self::Compaction => "compaction",
            Self::Skill => "skill",
        }
    }
}

/// Why a compaction was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    /// Context threshold reached automatically.
    Automatic,
    /// Requested by `/compact`.
    Manual,
    /// Provider rejected the request as too long.
    Overflow,
}

impl CompactionTrigger {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Manual => "manual",
            Self::Overflow => "overflow",
        }
    }
}

/// Lifecycle of a compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStatus {
    /// Waiting for a worker.
    Queued,
    /// Summary generation in progress.
    Running,
    /// Checkpoint is usable.
    Completed,
    /// Compaction failed; original history remains authoritative.
    Failed,
    /// Stopped by the user.
    Cancelled,
}

impl CompactionStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A durable compaction checkpoint.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct CompactionRecord {
    /// Compaction id.
    pub id: Uuid,
    /// Conversation id.
    pub conversation_id: Uuid,
    /// Turn that triggered an automatic/overflow compaction.
    pub turn_id: Option<Uuid>,
    /// Manual idempotency key.
    pub client_compaction_id: Option<String>,
    /// Trigger kind.
    pub trigger: String,
    /// Lifecycle state.
    pub status: String,
    /// Summary model.
    pub model: String,
    /// Structured summary.
    pub summary: Option<String>,
    /// Summary size guard.
    pub summary_bytes: i32,
    /// First user message retained verbatim.
    pub boundary_seq: Option<i64>,
    /// Last message covered by the summary.
    pub covered_through_seq: Option<i64>,
    /// Estimated request size before compaction.
    pub estimated_tokens_before: Option<i32>,
    /// Estimated request size after compaction.
    pub estimated_tokens_after: Option<i32>,
    /// Summary input tokens.
    pub provider_input_tokens: Option<i32>,
    /// Summary output tokens.
    pub provider_output_tokens: Option<i32>,
    /// Failure code.
    pub error_code: Option<String>,
    /// User-safe failure message.
    pub error_message: Option<String>,
    /// Start instant.
    pub started_at: Option<DateTime<Utc>>,
    /// Completion instant.
    pub completed_at: Option<DateTime<Utc>>,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Last update.
    pub updated_at: DateTime<Utc>,
}

/// One provider-call usage record.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct UsageRecord {
    /// Usage id.
    pub id: Uuid,
    /// Conversation id.
    pub conversation_id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Agent message id.
    pub message_id: Uuid,
    /// One-based provider call index within the turn.
    pub provider_call_index: i32,
    /// Model reported or configured.
    pub model: String,
    /// Input tokens.
    pub input_tokens: i32,
    /// Cached input tokens.
    pub cached_tokens: i32,
    /// Output tokens.
    pub output_tokens: i32,
    /// Reasoning tokens.
    pub reasoning_tokens: i32,
    /// Reported total.
    pub total_tokens: i32,
    /// Raw usage object.
    pub raw: Value,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
}

/// One enabled skill entry in the per-turn catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCatalogEntry {
    /// Client skill id.
    pub id: String,
    /// Lowercase hyphenated name.
    pub name: String,
    /// Selection description.
    pub description: String,
    /// Body fingerprint.
    pub fingerprint: String,
}

/// An explicitly attached skill with its body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedSkill {
    /// Client skill id.
    pub id: String,
    /// Lowercase hyphenated name.
    pub name: String,
    /// Body fingerprint.
    pub fingerprint: String,
    /// Skill body, sent only when explicitly attached.
    pub body: String,
}

/// A turn-skill metadata snapshot row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct TurnSkillRecord {
    /// Snapshot id.
    pub id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Lowercase hyphenated name.
    pub skill_name: String,
    /// Catalog description.
    pub description: String,
    /// Body fingerprint.
    pub fingerprint: String,
    /// Explicitly attached.
    pub attached: bool,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
}

/// One turn-scoped skill load.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SkillLoadRecord {
    /// Load id.
    pub id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Provider tool-call id.
    pub provider_call_id: String,
    /// Skill name.
    pub skill_name: String,
    /// Expected body fingerprint.
    pub fingerprint: String,
    /// `automatic` or `attached`.
    pub trigger: String,
    /// Lifecycle state.
    pub status: String,
    /// Turn-scoped body.
    pub content: Option<String>,
    /// Body byte count.
    pub content_bytes: i32,
    /// Failure code.
    pub error_code: Option<String>,
    /// User-safe failure.
    pub error_message: Option<String>,
    /// Request instant.
    pub requested_at: DateTime<Utc>,
    /// Response instant.
    pub responded_at: Option<DateTime<Utc>>,
    /// Completion instant.
    pub completed_at: Option<DateTime<Utc>>,
    /// Request expiry.
    pub expires_at: DateTime<Utc>,
}

/// Status of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// In progress.
    Started,
    /// Succeeded.
    Completed,
    /// Failed.
    Failed,
    /// Not executed.
    Skipped,
}

impl StepStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// Risk classification of a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRisk {
    /// Reads only.
    Read,
    /// Changes workspace state.
    Write,
    /// Removes data.
    Destructive,
}

impl ToolRisk {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Destructive => "destructive",
        }
    }
}

/// Status of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    /// Proposed by the model.
    Proposed,
    /// Waiting for the user's decision.
    AwaitingApproval,
    /// Approved but not started.
    Approved,
    /// Denied by the user.
    Denied,
    /// Executing.
    Running,
    /// Succeeded.
    Succeeded,
    /// Failed.
    Failed,
    /// Cancelled with the turn.
    Cancelled,
    /// Approval expired.
    Expired,
}

impl ToolCallStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }
}

/// Kind of interface action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiActionKind {
    /// Same-origin route change.
    Navigate,
    /// Click an element.
    Click,
    /// Type into an input.
    Type,
    /// Select an option.
    Select,
    /// Press a key.
    Press,
    /// Scroll.
    Scroll,
    /// Submit a form.
    Submit,
}

impl UiActionKind {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Navigate => "navigate",
            Self::Click => "click",
            Self::Type => "type",
            Self::Select => "select",
            Self::Press => "press",
            Self::Scroll => "scroll",
            Self::Submit => "submit",
        }
    }
}

/// Status of an interface action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiActionStatus {
    /// Proposed by the model.
    Proposed,
    /// Waiting for the user's decision.
    AwaitingApproval,
    /// Approved but not executed.
    Approved,
    /// Denied by the user.
    Denied,
    /// Executing in the browser.
    Running,
    /// Succeeded.
    Succeeded,
    /// Failed.
    Failed,
    /// Rejected because the screen changed.
    Rejected,
    /// Cancelled.
    Cancelled,
    /// Approval expired.
    Expired,
}

impl UiActionStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }
}

/// The kind of action an approval covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalActionKind {
    /// A tool call.
    Tool,
    /// An interface action.
    UiAction,
}

impl ApprovalActionKind {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::UiAction => "ui_action",
        }
    }
}

/// Decision state of an approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    /// Waiting for the user.
    Pending,
    /// Approved.
    Approved,
    /// Denied.
    Denied,
    /// Expired without a decision.
    Expired,
}

impl ApprovalStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
        }
    }
}

/// How an action was approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionMode {
    /// Approved for this action only.
    Individual,
    /// Approved for the rest of the turn.
    Turn,
    /// Covered by a standing approval.
    Standing,
}

impl DecisionMode {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Individual => "individual",
            Self::Turn => "turn",
            Self::Standing => "standing",
        }
    }
}

/// Status of a screen observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationStatus {
    /// Capture requested.
    Requested,
    /// Image uploaded.
    Received,
    /// Sent to the model.
    Consumed,
    /// Request timed out.
    Expired,
    /// Turn stopped or deleted.
    Cancelled,
}

impl ObservationStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::Received => "received",
            Self::Consumed => "consumed",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A conversation row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct ConversationRecord {
    /// Conversation id.
    pub id: Uuid,
    /// Acting user identifier.
    pub owner_id: String,
    /// Client-generated id used for idempotent creation.
    pub client_conversation_id: Uuid,
    /// Derived or user-set title.
    pub title: String,
    /// Next transcript sequence.
    pub next_message_seq: i64,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Last message activity.
    pub updated_at: DateTime<Utc>,
}

/// A conversation list projection.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct ConversationSummaryRecord {
    /// Conversation id.
    pub id: Uuid,
    /// Title.
    pub title: String,
    /// Last-message preview.
    pub preview: String,
    /// Number of messages.
    pub message_count: i64,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Last activity.
    pub updated_at: DateTime<Utc>,
}

/// A message row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct MessageRecord {
    /// Message id.
    pub id: Uuid,
    /// Conversation id.
    pub conversation_id: Uuid,
    /// Transcript sequence.
    pub seq: i64,
    /// `user` or `agent`.
    pub role: String,
    /// Delivery/production status.
    pub status: String,
    /// Displayed content.
    pub content: String,
    /// Message kind (`text` or `surface_action`).
    pub kind: String,
    /// Redacted public action metadata.
    pub metadata: Value,
    /// User-message idempotency key.
    pub client_message_id: Option<String>,
    /// Stable error code.
    pub error_code: Option<String>,
    /// User-safe error sentence.
    pub error_message: Option<String>,
    /// Whether earlier context was omitted.
    pub context_trimmed: bool,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Last update.
    pub updated_at: DateTime<Utc>,
    /// Terminal instant.
    pub completed_at: Option<DateTime<Utc>>,
}

/// A turn row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct TurnRecord {
    /// Turn id.
    pub id: Uuid,
    /// Conversation id.
    pub conversation_id: Uuid,
    /// The question.
    pub user_message_id: Uuid,
    /// This attempt's answer.
    pub agent_message_id: Uuid,
    /// Attempt number.
    pub attempt: i32,
    /// Previous attempt.
    pub retry_of: Option<Uuid>,
    /// Turn status.
    pub status: String,
    /// Tab bound to screen control.
    pub surface_session_id: Option<String>,
    /// ReACT steps used.
    pub step_count: i32,
    /// Provider calls used.
    pub provider_calls: i32,
    /// Observations used.
    pub observation_count: i32,
    /// Whether the rest of this turn is approved.
    pub approve_all_turn: bool,
    /// Limit that ended the turn early.
    pub limit_reached: Option<String>,
    /// Terminal error code.
    pub error_code: Option<String>,
    /// User-safe terminal error.
    pub error_message: Option<String>,
    /// Enqueue instant.
    pub created_at: DateTime<Utc>,
    /// Worker claim instant.
    pub started_at: Option<DateTime<Utc>>,
    /// Terminal instant.
    pub ended_at: Option<DateTime<Utc>>,
    /// Last update.
    pub updated_at: DateTime<Utc>,
}

/// A step row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct StepRecord {
    /// Step id.
    pub id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Step sequence.
    pub seq: i32,
    /// Step kind.
    pub kind: String,
    /// Step status.
    pub status: String,
    /// User-facing summary.
    pub summary: String,
    /// Related tool/action/observation id.
    pub ref_id: Option<Uuid>,
    /// Redacted metadata.
    pub payload: Value,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Completion instant.
    pub completed_at: Option<DateTime<Utc>>,
}

/// A tool call row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct ToolCallRecord {
    /// Tool call id.
    pub id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Provider tool-call id.
    pub provider_call_id: String,
    /// Catalog id.
    pub tool_id: String,
    /// Catalog version.
    pub tool_version: i32,
    /// Full validated arguments.
    pub arguments: Value,
    /// Redacted summary.
    pub arguments_summary: String,
    /// Risk class.
    pub risk: String,
    /// Status.
    pub status: String,
    /// Bounded result summary.
    pub result_summary: Option<String>,
    /// Whether the result was truncated.
    pub result_truncated: bool,
    /// Failure code.
    pub error_code: Option<String>,
    /// User-safe failure.
    pub error_message: Option<String>,
    /// Approval id.
    pub approval_id: Option<Uuid>,
    /// Start instant.
    pub started_at: Option<DateTime<Utc>>,
    /// Completion instant.
    pub completed_at: Option<DateTime<Utc>>,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Tool-call kind (`workspace`, `surface_render`, `surface_describe`, `surface_remove`).
    pub kind: String,
    /// Surface id for surface tool calls.
    pub surface_id: Option<Uuid>,
}

/// A UI action row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct UiActionRecord {
    /// Action id.
    pub id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Observation the plan used.
    pub observation_id: Option<Uuid>,
    /// Action kind.
    pub kind: String,
    /// Element reference.
    pub target_ref: Option<String>,
    /// Accessible target label.
    pub target_label: String,
    /// Redacted value summary.
    pub value_summary: Option<String>,
    /// DOM state hash.
    pub state_hash: Option<String>,
    /// Status.
    pub status: String,
    /// Outcome summary.
    pub result_summary: Option<String>,
    /// Failure code.
    pub error_code: Option<String>,
    /// Approval id.
    pub approval_id: Option<Uuid>,
    /// Start instant.
    pub started_at: Option<DateTime<Utc>>,
    /// Completion instant.
    pub completed_at: Option<DateTime<Utc>>,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
}

/// A screen observation row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct ObservationRecord {
    /// Observation id.
    pub id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Lifecycle status.
    pub status: String,
    /// Capturing tab.
    pub surface_session_id: Option<String>,
    /// Image width.
    pub width: Option<i32>,
    /// Image height.
    pub height: Option<i32>,
    /// Image bytes (not serialized by API DTOs).
    pub image: Option<Vec<u8>>,
    /// Image MIME type.
    pub image_mime: Option<String>,
    /// Image size.
    pub image_bytes: i32,
    /// DOM state hash.
    pub dom_hash: Option<String>,
    /// Mask rectangles.
    pub mask_manifest: Option<Value>,
    /// Element map.
    pub elements: Option<Value>,
    /// Element count.
    pub element_count: i32,
    /// Mask count.
    pub mask_count: i32,
    /// Request instant.
    pub requested_at: DateTime<Utc>,
    /// Capture instant.
    pub captured_at: Option<DateTime<Utc>>,
    /// Expiry instant.
    pub expires_at: DateTime<Utc>,
    /// Image deletion instant.
    pub deleted_at: Option<DateTime<Utc>>,
}

/// An approval request row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct ApprovalRecord {
    /// Approval id.
    pub id: Uuid,
    /// Turn id.
    pub turn_id: Uuid,
    /// Action kind.
    pub action_kind: String,
    /// Tool-call or UI-action id.
    pub action_id: Uuid,
    /// Decision status.
    pub status: String,
    /// Approval mode.
    pub decision_mode: Option<String>,
    /// Context hash.
    pub context_hash: String,
    /// Expiry instant.
    pub expires_at: DateTime<Utc>,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Decision instant.
    pub decided_at: Option<DateTime<Utc>>,
}

/// A standing approval row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct StandingApprovalRecord {
    /// Approval id.
    pub id: Uuid,
    /// Owner.
    pub actor_id: String,
    /// Tool id → spec hash map.
    pub tool_grants: Value,
    /// UI action kinds.
    pub ui_action_kinds: Vec<String>,
    /// Grant instant.
    pub granted_at: DateTime<Utc>,
    /// Revocation instant.
    pub revoked_at: Option<DateTime<Utc>>,
}

/// A control lease row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct LeaseRecord {
    /// Lease id.
    pub id: Uuid,
    /// Owner.
    pub actor_id: String,
    /// Controlling tab.
    pub surface_session_id: String,
    /// Conversation id.
    pub conversation_id: Uuid,
    /// Turn id.
    pub turn_id: Option<Uuid>,
    /// Last heartbeat.
    pub heartbeat_at: DateTime<Utc>,
    /// Expiry instant.
    pub expires_at: DateTime<Utc>,
}

/// Lifecycle of a rendered surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceStatus {
    /// A future incremental render is in progress.
    Streaming,
    /// Fully rendered.
    Complete,
    /// Removed by the agent.
    Withdrawn,
    /// Render failed.
    Failed,
}

impl SurfaceStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Streaming => "streaming",
            Self::Complete => "complete",
            Self::Withdrawn => "withdrawn",
            Self::Failed => "failed",
        }
    }
}

/// How a surface action is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceActionMode {
    /// Apply the action against the current revision.
    Action,
    /// Re-establish a historical surface from current data.
    Continue,
}

impl SurfaceActionMode {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::Continue => "continue",
        }
    }
}

/// Status of a surface action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceActionStatus {
    /// Accepted and enqueued.
    Accepted,
    /// Its turn completed.
    Completed,
    /// Rejected before a turn was created.
    Rejected,
    /// The surface revision changed.
    Stale,
    /// Persistence or enqueue failed.
    Failed,
}

impl SurfaceActionStatus {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Completed => "completed",
            Self::Rejected => "rejected",
            Self::Stale => "stale",
            Self::Failed => "failed",
        }
    }
}

/// A message's semantic kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// Ordinary prose.
    Text,
    /// A user submission from a surface.
    SurfaceAction,
}

impl MessageKind {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::SurfaceAction => "surface_action",
        }
    }
}

/// A tool call's semantic kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallKind {
    /// A governed workspace tool.
    Workspace,
    /// Render a surface.
    SurfaceRender,
    /// Describe a component.
    SurfaceDescribe,
    /// Remove a surface.
    SurfaceRemove,
}

impl ToolCallKind {
    /// Database text value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::SurfaceRender => "surface_render",
            Self::SurfaceDescribe => "surface_describe",
            Self::SurfaceRemove => "surface_remove",
        }
    }
}

/// A rendered surface row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SurfaceRecord {
    /// Surface id.
    pub id: Uuid,
    /// Conversation id.
    pub conversation_id: Uuid,
    /// Owning agent message.
    pub message_id: Uuid,
    /// Producing turn.
    pub turn_id: Uuid,
    /// Most recent updating turn.
    pub updated_by_turn_id: Option<Uuid>,
    /// Catalog version used for validation.
    pub catalog_version: String,
    /// Catalog fingerprint.
    pub catalog_fingerprint: String,
    /// Displayed title.
    pub title: String,
    /// Order within the message.
    pub position: i32,
    /// Model-provided anchor key.
    pub provider_key: Option<String>,
    /// Lifecycle status.
    pub status: String,
    /// Current revision number.
    pub current_revision: i32,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Last update.
    pub updated_at: DateTime<Utc>,
    /// Removal instant.
    pub withdrawn_at: Option<DateTime<Utc>>,
}

/// One immutable surface revision row.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SurfaceRevisionRecord {
    /// Revision id.
    pub id: Uuid,
    /// Surface id.
    pub surface_id: Uuid,
    /// Revision number.
    pub revision: i32,
    /// Validated flat component list.
    pub components: Value,
    /// Agent-authored data model.
    pub data: Value,
    /// Number of components.
    pub component_count: i32,
    /// Serialized data size.
    pub data_bytes: i32,
    /// Turn that created the revision.
    pub created_by_turn_id: Option<Uuid>,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
}

/// One user action submitted from a surface.
#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SurfaceActionRecord {
    /// Action id.
    pub id: Uuid,
    /// Surface id.
    pub surface_id: Uuid,
    /// Revision the user saw.
    pub surface_revision: i32,
    /// Conversation id.
    pub conversation_id: Uuid,
    /// User message created for the action.
    pub message_id: Uuid,
    /// Turn created for the action.
    pub turn_id: Option<Uuid>,
    /// Originating component.
    pub component_id: String,
    /// Declared action name.
    pub action_name: String,
    /// Action or continue.
    pub mode: String,
    /// Validated, redacted values.
    pub values: Value,
    /// Redacted summary.
    pub values_summary: String,
    /// Action status.
    pub status: String,
    /// Failure code.
    pub error_code: Option<String>,
    /// User-safe failure.
    pub error_message: Option<String>,
    /// Idempotency key.
    pub client_action_id: String,
    /// Creation instant.
    pub created_at: DateTime<Utc>,
    /// Completion instant.
    pub completed_at: Option<DateTime<Utc>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_roles_round_trip() {
        for role in [MessageRole::User, MessageRole::Agent] {
            assert_eq!(MessageRole::parse(role.as_str()), Some(role));
        }
        assert_eq!(MessageRole::parse("system"), None);
    }

    #[test]
    fn message_statuses_have_wire_values() {
        let expected = [
            (MessageStatus::Queued, "queued"),
            (MessageStatus::Streaming, "streaming"),
            (MessageStatus::Complete, "complete"),
            (MessageStatus::Stopped, "stopped"),
            (MessageStatus::Failed, "failed"),
        ];
        for (status, wire) in expected {
            assert_eq!(status.as_str(), wire);
        }
    }

    #[test]
    fn turn_statuses_have_wire_values_and_terminality() {
        let expected = [
            (TurnStatus::Queued, "queued", false),
            (TurnStatus::Running, "running", false),
            (TurnStatus::AwaitingApproval, "awaiting_approval", false),
            (
                TurnStatus::AwaitingObservation,
                "awaiting_observation",
                false,
            ),
            (
                TurnStatus::AwaitingActionResult,
                "awaiting_action_result",
                false,
            ),
            (TurnStatus::Completed, "completed", true),
            (TurnStatus::Stopped, "stopped", true),
            (TurnStatus::Failed, "failed", true),
        ];
        for (status, wire, terminal) in expected {
            assert_eq!(status.as_str(), wire);
            assert_eq!(status.is_terminal(), terminal);
        }
    }

    #[test]
    fn step_kinds_and_statuses_have_wire_values() {
        let kinds = [
            (StepKind::Reasoning, "reasoning"),
            (StepKind::Tool, "tool"),
            (StepKind::UiAction, "ui_action"),
            (StepKind::Observation, "observation"),
            (StepKind::Answer, "answer"),
            (StepKind::Notice, "notice"),
        ];
        for (kind, wire) in kinds {
            assert_eq!(kind.as_str(), wire);
        }
        let statuses = [
            (StepStatus::Started, "started"),
            (StepStatus::Completed, "completed"),
            (StepStatus::Failed, "failed"),
            (StepStatus::Skipped, "skipped"),
        ];
        for (status, wire) in statuses {
            assert_eq!(status.as_str(), wire);
        }
    }

    #[test]
    fn tool_risk_and_call_statuses_have_wire_values() {
        let risks = [
            (ToolRisk::Read, "read"),
            (ToolRisk::Write, "write"),
            (ToolRisk::Destructive, "destructive"),
        ];
        for (risk, wire) in risks {
            assert_eq!(risk.as_str(), wire);
        }
        let statuses = [
            (ToolCallStatus::Proposed, "proposed"),
            (ToolCallStatus::AwaitingApproval, "awaiting_approval"),
            (ToolCallStatus::Approved, "approved"),
            (ToolCallStatus::Denied, "denied"),
            (ToolCallStatus::Running, "running"),
            (ToolCallStatus::Succeeded, "succeeded"),
            (ToolCallStatus::Failed, "failed"),
            (ToolCallStatus::Cancelled, "cancelled"),
            (ToolCallStatus::Expired, "expired"),
        ];
        for (status, wire) in statuses {
            assert_eq!(status.as_str(), wire);
        }
    }

    #[test]
    fn ui_action_kinds_and_statuses_have_wire_values() {
        let kinds = [
            (UiActionKind::Navigate, "navigate"),
            (UiActionKind::Click, "click"),
            (UiActionKind::Type, "type"),
            (UiActionKind::Select, "select"),
            (UiActionKind::Press, "press"),
            (UiActionKind::Scroll, "scroll"),
            (UiActionKind::Submit, "submit"),
        ];
        for (kind, wire) in kinds {
            assert_eq!(kind.as_str(), wire);
        }
        let statuses = [
            (UiActionStatus::Proposed, "proposed"),
            (UiActionStatus::AwaitingApproval, "awaiting_approval"),
            (UiActionStatus::Approved, "approved"),
            (UiActionStatus::Denied, "denied"),
            (UiActionStatus::Running, "running"),
            (UiActionStatus::Succeeded, "succeeded"),
            (UiActionStatus::Failed, "failed"),
            (UiActionStatus::Rejected, "rejected"),
            (UiActionStatus::Cancelled, "cancelled"),
            (UiActionStatus::Expired, "expired"),
        ];
        for (status, wire) in statuses {
            assert_eq!(status.as_str(), wire);
        }
    }

    #[test]
    fn approval_and_observation_values_have_wire_values() {
        let action_kinds = [
            (ApprovalActionKind::Tool, "tool"),
            (ApprovalActionKind::UiAction, "ui_action"),
        ];
        for (kind, wire) in action_kinds {
            assert_eq!(kind.as_str(), wire);
        }
        let approval_statuses = [
            (ApprovalStatus::Pending, "pending"),
            (ApprovalStatus::Approved, "approved"),
            (ApprovalStatus::Denied, "denied"),
            (ApprovalStatus::Expired, "expired"),
        ];
        for (status, wire) in approval_statuses {
            assert_eq!(status.as_str(), wire);
        }
        let modes = [
            (DecisionMode::Individual, "individual"),
            (DecisionMode::Turn, "turn"),
            (DecisionMode::Standing, "standing"),
        ];
        for (mode, wire) in modes {
            assert_eq!(mode.as_str(), wire);
        }
        let observation_statuses = [
            (ObservationStatus::Requested, "requested"),
            (ObservationStatus::Received, "received"),
            (ObservationStatus::Consumed, "consumed"),
            (ObservationStatus::Expired, "expired"),
            (ObservationStatus::Cancelled, "cancelled"),
        ];
        for (status, wire) in observation_statuses {
            assert_eq!(status.as_str(), wire);
        }
    }

    #[test]
    fn records_serialize_with_snake_case_fields() {
        let conversation = ConversationRecord {
            id: Uuid::nil(),
            owner_id: "owner".to_string(),
            client_conversation_id: Uuid::nil(),
            title: "title".to_string(),
            next_message_seq: 2,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let value = serde_json::to_value(&conversation).expect("serialize");
        assert_eq!(value["owner_id"], "owner");
        assert_eq!(value["next_message_seq"], 2);
        assert!(value.get("client_conversation_id").is_some());

        assert_eq!(
            serde_json::to_value(MessageRole::Agent).expect("role"),
            serde_json::json!("agent")
        );
        assert_eq!(
            serde_json::to_value(TurnStatus::AwaitingActionResult).expect("status"),
            serde_json::json!("awaiting_action_result")
        );
    }

    #[test]
    fn remaining_enum_wire_names_are_stable() {
        let turn_statuses = [
            (TurnStatus::Queued, "queued"),
            (TurnStatus::Running, "running"),
            (TurnStatus::AwaitingApproval, "awaiting_approval"),
            (TurnStatus::AwaitingObservation, "awaiting_observation"),
            (TurnStatus::AwaitingActionResult, "awaiting_action_result"),
            (TurnStatus::AwaitingSkill, "awaiting_skill"),
            (TurnStatus::Completed, "completed"),
            (TurnStatus::Stopped, "stopped"),
            (TurnStatus::Failed, "failed"),
        ];
        for (status, wire) in turn_statuses {
            assert_eq!(status.as_str(), wire);
        }
        assert!(!TurnStatus::Running.is_terminal());
        assert!(TurnStatus::Completed.is_terminal());

        let steps = [
            (StepKind::Reasoning, "reasoning"),
            (StepKind::Tool, "tool"),
            (StepKind::UiAction, "ui_action"),
            (StepKind::Observation, "observation"),
            (StepKind::Answer, "answer"),
            (StepKind::Notice, "notice"),
            (StepKind::Surface, "surface"),
            (StepKind::Compaction, "compaction"),
            (StepKind::Skill, "skill"),
        ];
        for (step, wire) in steps {
            assert_eq!(step.as_str(), wire);
        }
        let triggers = [
            (CompactionTrigger::Automatic, "automatic"),
            (CompactionTrigger::Manual, "manual"),
            (CompactionTrigger::Overflow, "overflow"),
        ];
        for (trigger, wire) in triggers {
            assert_eq!(trigger.as_str(), wire);
        }
        let compaction_statuses = [
            (CompactionStatus::Queued, "queued"),
            (CompactionStatus::Running, "running"),
            (CompactionStatus::Completed, "completed"),
            (CompactionStatus::Failed, "failed"),
            (CompactionStatus::Cancelled, "cancelled"),
        ];
        for (status, wire) in compaction_statuses {
            assert_eq!(status.as_str(), wire);
        }
        let surface_statuses = [
            (SurfaceStatus::Streaming, "streaming"),
            (SurfaceStatus::Complete, "complete"),
            (SurfaceStatus::Withdrawn, "withdrawn"),
            (SurfaceStatus::Failed, "failed"),
        ];
        for (status, wire) in surface_statuses {
            assert_eq!(status.as_str(), wire);
        }
        let modes = [
            (SurfaceActionMode::Action, "action"),
            (SurfaceActionMode::Continue, "continue"),
        ];
        for (mode, wire) in modes {
            assert_eq!(mode.as_str(), wire);
        }
        let action_statuses = [
            (SurfaceActionStatus::Accepted, "accepted"),
            (SurfaceActionStatus::Completed, "completed"),
            (SurfaceActionStatus::Rejected, "rejected"),
            (SurfaceActionStatus::Stale, "stale"),
            (SurfaceActionStatus::Failed, "failed"),
        ];
        for (status, wire) in action_statuses {
            assert_eq!(status.as_str(), wire);
        }
        let kinds = [
            (MessageKind::Text, "text"),
            (MessageKind::SurfaceAction, "surface_action"),
        ];
        for (kind, wire) in kinds {
            assert_eq!(kind.as_str(), wire);
        }
        let call_kinds = [
            (ToolCallKind::Workspace, "workspace"),
            (ToolCallKind::SurfaceRender, "surface_render"),
            (ToolCallKind::SurfaceDescribe, "surface_describe"),
            (ToolCallKind::SurfaceRemove, "surface_remove"),
        ];
        for (kind, wire) in call_kinds {
            assert_eq!(kind.as_str(), wire);
        }
    }
}
