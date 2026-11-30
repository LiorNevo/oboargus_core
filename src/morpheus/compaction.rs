//! Compaction planning, summary validation, and prompt construction.
//!
//! The functions here are pure so they can be tested without a database or a
//! provider. The server loads history, asks for a summary, then persists the
//! resulting checkpoint and retained-tail boundary.

use crate::morpheus::model::MessageRecord;
use crate::morpheus::usage::{DEFAULT_KEEP_TOKENS, estimate_text};

/// Required top-level headings in a checkpoint summary.
pub const SUMMARY_HEADINGS: [&str; 7] = [
    "## Objective",
    "## Requirements",
    "## Decisions",
    "## Work State",
    "## Next Move",
    "## Relevant Workspace Context",
    "## Important Constraints",
];

/// Required work-state subsections.
pub const WORK_STATE_HEADINGS: [&str; 3] = ["### Completed", "### Active", "### Blocked"];

/// A split of conversation history into a summarized prefix and retained tail.
#[derive(Debug, Clone)]
pub struct HistorySplit {
    /// First retained user message.
    pub boundary_seq: i64,
    /// Last covered message.
    pub covered_through_seq: i64,
    /// Messages summarized into the checkpoint.
    pub summary_messages: Vec<MessageRecord>,
    /// Newest messages kept verbatim.
    pub retained_messages: Vec<MessageRecord>,
}

/// Returns whether a message is eligible for compaction.
fn eligible(message: &MessageRecord) -> bool {
    matches!(message.role.as_str(), "user" | "agent")
        && matches!(message.status.as_str(), "complete" | "stopped")
        && !message.content.trim().is_empty()
}

/// Splits eligible history at a user-message boundary.
///
/// The newest exchange is always retained. Older exchanges are added to the
/// retained tail while they fit `keep_tokens`.
pub fn split_history(history: &[MessageRecord], keep_tokens: usize) -> Option<HistorySplit> {
    let filtered: Vec<MessageRecord> = history
        .iter()
        .filter(|message| eligible(message))
        .cloned()
        .collect();
    let last_user = filtered
        .iter()
        .rposition(|message| message.role == "user")?;

    let mut boundary = last_user;
    let mut retained_tokens = filtered[last_user..]
        .iter()
        .map(|message| estimate_text(&message.content))
        .sum::<usize>();

    while boundary > 0 {
        let Some(previous_user) = filtered[..boundary]
            .iter()
            .rposition(|message| message.role == "user")
        else {
            break;
        };
        let added = filtered[previous_user..boundary]
            .iter()
            .map(|message| estimate_text(&message.content))
            .sum::<usize>();
        if retained_tokens.saturating_add(added) > keep_tokens {
            break;
        }
        boundary = previous_user;
        retained_tokens = retained_tokens.saturating_add(added);
    }

    if boundary == 0 {
        return None;
    }

    let summary_messages = filtered[..boundary].to_vec();
    let retained_messages = filtered[boundary..].to_vec();
    let boundary_seq = retained_messages.first()?.seq;
    let covered_through_seq = summary_messages.last()?.seq;
    Some(HistorySplit {
        boundary_seq,
        covered_through_seq,
        summary_messages,
        retained_messages,
    })
}

/// Renders messages as a plain transcript for the summary prompt.
pub fn render_transcript(messages: &[MessageRecord]) -> String {
    messages
        .iter()
        .filter(|message| eligible(message))
        .map(|message| {
            format!(
                "[{}]: {}",
                if message.role == "user" {
                    "User"
                } else {
                    "Assistant"
                },
                message.content.trim()
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Builds the summary prompt around a transcript and optional prior checkpoint.
pub fn summary_prompt(transcript: &str, previous_summary: Option<&str>) -> String {
    let previous = previous_summary
        .filter(|summary| !summary.trim().is_empty())
        .map(|summary| format!("\n\nExisting checkpoint to consolidate:\n\n{summary}"))
        .unwrap_or_default();
    format!(
        "Summarize the conversation below into a checkpoint for another assistant that will continue the work.\n\
         Do not call tools. Return only the structured Markdown summary, using these exact headings:\n\
         ## Objective\n## Requirements\n## Decisions\n## Work State\n### Completed\n### Active\n### Blocked\n\
         ## Next Move\n## Relevant Workspace Context\n## Important Constraints\n\n\
         Preserve exact identifiers, instruments, dates, rule/surface identifiers, error strings, URLs, and open questions. \
         Do not invent facts or claim an action was approved or completed unless the conversation says so. \
         Do not reproduce credentials, secrets, the safety preamble, standing instructions, or full skill bodies. \
         Do not mention that a summary was produced or that context was compacted. Use terse bullets.\n\
         {previous}\n\n<conversation>\n{transcript}\n</conversation>"
    )
}

/// Reminder sent once when the first summary response misses the template.
pub const SUMMARY_REMINDER: &str = "Your previous response did not follow the required summary template. Return only the structured Markdown summary using the exact headings from the instructions. Do not call tools.";

/// Validates that a summary contains every required heading.
pub fn validate_summary(summary: &str) -> bool {
    SUMMARY_HEADINGS
        .iter()
        .all(|heading| summary.lines().any(|line| line.trim() == *heading))
        && WORK_STATE_HEADINGS
            .iter()
            .all(|heading| summary.lines().any(|line| line.trim() == *heading))
}

/// Estimated tokens retained verbatim by a split.
pub fn retained_tokens(split: &HistorySplit) -> usize {
    split
        .retained_messages
        .iter()
        .map(|message| estimate_text(&message.content))
        .sum()
}

/// Default keep budget.
pub fn default_keep_tokens() -> usize {
    DEFAULT_KEEP_TOKENS
}

/// Drops the oldest summarized messages until their transcript fits `budget`.
///
/// Used only by bounded overflow recovery. The retained tail and the checkpoint
/// boundary are unchanged; the dropped text is the least recent covered history.
pub fn shrink_messages(messages: &[MessageRecord], budget: usize) -> Vec<MessageRecord> {
    let mut remaining = messages.to_vec();
    while !remaining.is_empty() {
        let transcript = render_transcript(&remaining);
        if estimate_text(&transcript) <= budget {
            break;
        }
        remaining.remove(0);
    }
    remaining
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;
    use uuid::Uuid;

    fn message(seq: i64, role: &str, content: &str) -> MessageRecord {
        MessageRecord {
            id: Uuid::new_v4(),
            conversation_id: Uuid::new_v4(),
            seq,
            role: role.to_string(),
            status: "complete".to_string(),
            content: content.to_string(),
            kind: "text".to_string(),
            metadata: json!({}),
            client_message_id: None,
            error_code: None,
            error_message: None,
            context_trimmed: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            completed_at: Some(Utc::now()),
        }
    }

    fn sample() -> Vec<MessageRecord> {
        vec![
            message(1, "user", "first question"),
            message(2, "agent", "first answer"),
            message(3, "user", "second question"),
            message(4, "agent", "second answer"),
            message(5, "user", "third question"),
            message(6, "agent", "third answer"),
        ]
    }

    #[test]
    fn requires_a_user_message_to_split() {
        let no_user = vec![message(1, "agent", "only answer")];
        assert!(split_history(&no_user, 100).is_none());
    }

    #[test]
    fn keeps_the_latest_exchange_even_over_budget() {
        let split = split_history(&sample(), 1).expect("split");
        assert_eq!(split.boundary_seq, 5);
        assert_eq!(split.retained_messages.len(), 2);
        assert_eq!(split.summary_messages.len(), 4);
    }

    #[test]
    fn never_splits_a_user_agent_exchange() {
        let split = split_history(&sample(), 100).expect("split");
        assert!(split.summary_messages.last().map(|m| m.role.as_str()) != Some("user"));
        assert_eq!(
            split.retained_messages.first().map(|m| m.role.as_str()),
            Some("user")
        );
    }

    #[test]
    fn validates_all_headings() {
        let summary = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n### Completed\n- done\n### Active\n- active\n### Blocked\n- none",
            SUMMARY_HEADINGS[0],
            SUMMARY_HEADINGS[1],
            SUMMARY_HEADINGS[2],
            SUMMARY_HEADINGS[3],
            SUMMARY_HEADINGS[4],
            SUMMARY_HEADINGS[5],
            SUMMARY_HEADINGS[6]
        );
        assert!(validate_summary(&summary));
        assert!(!validate_summary("## Objective\n- only one"));
    }

    #[test]
    fn prompt_contains_transcript_and_previous_checkpoint() {
        let prompt = summary_prompt("hello", Some("## Objective\n- prior"));
        assert!(prompt.contains("<conversation>\nhello\n</conversation>"));
        assert!(prompt.contains("Existing checkpoint"));
    }
}
