//! Token estimation, usage normalization, and context ceiling tests.

use serde_json::json;

use obolargus_core::morpheus::usage::{
    context_ceiling, estimate_messages, estimate_text, parse_usage, reserve_tokens,
};

#[test]
fn estimates_err_high_and_handle_empty_text() {
    assert_eq!(estimate_text(""), 0);
    assert!(estimate_text("hello") > 5);
    assert!(estimate_text(&"a".repeat(3_200)) >= 1_000);
}

#[test]
fn usage_accepts_openai_and_anthropic_shapes() {
    let openai = parse_usage(&json!({
        "prompt_tokens": 100,
        "completion_tokens": 20,
        "total_tokens": 120,
        "prompt_tokens_details": { "cached_tokens": 40 },
        "completion_tokens_details": { "reasoning_tokens": 5 }
    }))
    .expect("openai");
    assert_eq!(openai.prompt_tokens(), 100);

    let alt = parse_usage(&json!({
        "input_tokens": 50,
        "output_tokens": 10,
        "total_tokens": 60
    }))
    .expect("input shape");
    assert_eq!(alt.input_tokens, 50);
    assert_eq!(alt.output_tokens, 10);
}

#[test]
fn usage_is_none_without_any_input_count() {
    assert!(parse_usage(&json!({ "foo": 1 })).is_none());
}

#[test]
fn a_large_untracked_message_list_is_estimated() {
    let messages = vec![
        json!({ "role": "user", "content": "a".repeat(1_000) }),
        json!({ "role": "assistant", "content": "b".repeat(1_000) }),
    ];
    assert!(estimate_messages(&messages) >= 500);
}

#[test]
fn ceiling_reserves_headroom_and_handles_unknown_windows() {
    assert_eq!(context_ceiling(0, 0.15, 16_000, 2_048), None);
    assert_eq!(context_ceiling(200_000, 0.15, 16_000, 2_048), Some(170_000));
    assert_eq!(reserve_tokens(0, 0.15, 16_000, 2_048), 0);
    assert_eq!(context_ceiling(10_000, 0.01, 16_000, 4_000), Some(6_000));
}

#[test]
fn estimating_five_thousand_messages_is_fast() {
    let messages: Vec<serde_json::Value> = (0..5_000)
        .map(|index| json!({ "role": "user", "content": format!("message {index}") }))
        .collect();
    let started = std::time::Instant::now();
    let estimate = estimate_messages(&messages);
    assert!(estimate > 0);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(25),
        "context estimate took {:?}",
        started.elapsed()
    );
}
