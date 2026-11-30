//! Compaction planning and checkpoint persistence tests.

use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

use obolargus_core::common::tx_pool;
use obolargus_core::morpheus::compaction::{
    SUMMARY_HEADINGS, render_transcript, split_history, summary_prompt, validate_summary,
};
use obolargus_core::morpheus::model::MessageRecord;
use obolargus_core::morpheus::persistence;
use obolargus_core::morpheus::skill;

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

fn summary() -> String {
    format!(
        "{}\n- objective\n{}\n- requirements\n{}\n- decisions\n{}\n### Completed\n- done\n### Active\n- active\n### Blocked\n- none\n{}\n- next\n{}\n- context\n{}\n- constraints",
        SUMMARY_HEADINGS[0],
        SUMMARY_HEADINGS[1],
        SUMMARY_HEADINGS[2],
        SUMMARY_HEADINGS[3],
        SUMMARY_HEADINGS[4],
        SUMMARY_HEADINGS[5],
        SUMMARY_HEADINGS[6],
    )
}

#[test]
fn split_keeps_latest_exchange_and_never_cuts_an_exchange() {
    let history = vec![
        message(1, "user", "one"),
        message(2, "agent", "two"),
        message(3, "user", "three"),
        message(4, "agent", "four"),
        message(5, "user", "five"),
        message(6, "agent", "six"),
    ];
    let split = split_history(&history, 50).expect("split");
    assert_eq!(split.boundary_seq, 5);
    assert_eq!(
        split.retained_messages.first().map(|m| m.role.as_str()),
        Some("user")
    );
    assert_ne!(
        split.summary_messages.last().map(|m| m.role.as_str()),
        Some("user")
    );
    assert_eq!(split.covered_through_seq, 4);
}

#[test]
fn a_single_exchange_has_nothing_to_compact() {
    let history = vec![message(1, "user", "one"), message(2, "agent", "two")];
    assert!(split_history(&history, 10).is_none());
}

#[test]
fn the_summary_validator_requires_the_template_and_work_state() {
    assert!(validate_summary(&summary()));
    assert!(!validate_summary("## Objective\n- only"));
    assert!(!validate_summary(
        &summary().replace("### Blocked", "### Waiting")
    ));
}

#[test]
fn the_prompt_carries_the_transcript_and_prior_checkpoint() {
    let prompt = summary_prompt(
        &render_transcript(&[message(1, "user", "keep this fact")]),
        Some("## Objective\n- prior"),
    );
    assert!(prompt.contains("keep this fact"));
    assert!(prompt.contains("Existing checkpoint"));
}

#[test]
fn transcript_marks_roles_and_skips_empty_content() {
    let text = render_transcript(&[message(1, "user", "question"), message(2, "agent", "")]);
    assert_eq!(text, "[User]: question");
}

#[test]
fn skill_fingerprints_match_the_sha256_prefix() {
    let fingerprint = skill::fingerprint("Review the portfolio.");
    assert!(fingerprint.starts_with("sha256:"));
    assert_eq!(fingerprint.len(), 71);
    assert_eq!(fingerprint, skill::fingerprint("Review the portfolio."));
}

#[tokio::test]
async fn checkpoint_tables_and_owner_scoped_queries_round_trip() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let owner = "compaction-owner";
    let other = "other-owner";
    let conversation = persistence::create_conversation(&pool, owner, Uuid::new_v4())
        .await
        .expect("conversation");
    let (user, agent, turn) = persistence::create_turn(
        &pool,
        owner,
        conversation.id,
        "First question",
        "compaction-client-1",
    )
    .await
    .expect("turn");
    let record = persistence::create_compaction(
        &pool,
        conversation.id,
        Some(turn.id),
        Some("manual-1"),
        "manual",
        "test-model",
    )
    .await
    .expect("compaction");
    assert_eq!(record.status, "queued");
    assert!(
        persistence::has_active_compaction(&pool, conversation.id)
            .await
            .expect("active")
    );
    persistence::set_compaction_status(&pool, record.id, "running", None, None)
        .await
        .expect("running");
    persistence::complete_compaction(
        &pool,
        record.id,
        &summary(),
        user.seq + 1,
        user.seq,
        100,
        40,
        Some(80),
        Some(20),
    )
    .await
    .expect("complete");
    let latest = persistence::latest_completed_compaction(&pool, conversation.id)
        .await
        .expect("latest")
        .expect("checkpoint");
    assert_eq!(latest.id, record.id);
    assert!(latest.summary.is_some());
    assert_eq!(
        persistence::get_owned_compaction(&pool, owner, record.id)
            .await
            .expect("owned")
            .status,
        "completed"
    );
    assert!(
        persistence::get_owned_compaction(&pool, other, record.id)
            .await
            .is_err()
    );

    let usage = obolargus_core::morpheus::usage::ProviderUsage {
        input_tokens: 10,
        cached_tokens: 5,
        output_tokens: 3,
        reasoning_tokens: 0,
        total_tokens: 18,
    };
    persistence::insert_usage(
        &pool,
        conversation.id,
        turn.id,
        agent.id,
        1,
        "test-model",
        usage,
        json!({ "prompt_tokens": 10, "completion_tokens": 3 }),
    )
    .await
    .expect("usage");
    let anchor = persistence::latest_usage(&pool, conversation.id, "test-model")
        .await
        .expect("latest usage")
        .expect("usage row");
    assert_eq!(anchor.input_tokens, 10);

    persistence::insert_turn_skill(
        &pool,
        turn.id,
        "market-review",
        "Review markets",
        "sha256:00",
        true,
    )
    .await
    .expect("turn skill");
    let skills = persistence::list_turn_skills(&pool, turn.id)
        .await
        .expect("skills");
    assert_eq!(skills.len(), 1);

    let load = persistence::create_skill_load(
        &pool,
        turn.id,
        "call-1",
        "market-review",
        "sha256:00",
        "automatic",
        15,
    )
    .await
    .expect("load");
    assert_eq!(load.status, "requested");
    assert!(
        persistence::list_pending_skill_loads(&pool, turn.id)
            .await
            .expect("pending")
            .len()
            == 1
    );
    assert!(
        persistence::complete_skill_load(&pool, turn.id, load.id, "body")
            .await
            .expect("complete")
    );
    assert!(
        persistence::list_pending_skill_loads(&pool, turn.id)
            .await
            .expect("pending")
            .is_empty()
    );
    persistence::purge_skill_loads_for_turn(&pool, turn.id)
        .await
        .expect("purge");
}

#[tokio::test]
async fn queued_compaction_waits_for_turns_and_claims_once() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let owner = "compaction-queue-owner";
    let conversation = persistence::create_conversation(&pool, owner, Uuid::new_v4())
        .await
        .expect("conversation");
    let compaction = persistence::create_compaction(
        &pool,
        conversation.id,
        None,
        Some("queue-1"),
        "manual",
        "test-model",
    )
    .await
    .expect("compaction");
    let (_user, _agent, turn) =
        persistence::create_turn(&pool, owner, conversation.id, "Queued turn", "queue-turn-1")
            .await
            .expect("turn");

    assert!(
        !persistence::has_running_compaction(&pool, conversation.id)
            .await
            .expect("running check")
    );
    let claimed = persistence::claim_next_turn(&pool, conversation.id)
        .await
        .expect("claim turn")
        .expect("queued turns run before a queued compaction");
    assert_eq!(claimed.id, turn.id);
    assert!(
        persistence::claim_queued_compaction(&pool, conversation.id)
            .await
            .expect("claim compaction")
            .is_none(),
        "a running turn keeps the compaction queued"
    );

    persistence::set_turn_status(&pool, turn.id, "completed", None, None, None)
        .await
        .expect("turn complete");
    let claimed = persistence::claim_queued_compaction(&pool, conversation.id)
        .await
        .expect("claim compaction")
        .expect("queued compaction");
    assert_eq!(claimed.id, compaction.id);
    assert_eq!(claimed.status, "running");
    assert!(
        persistence::has_running_compaction(&pool, conversation.id)
            .await
            .expect("running check")
    );
    assert!(
        persistence::claim_queued_compaction(&pool, conversation.id)
            .await
            .expect("second claim")
            .is_none()
    );
}
