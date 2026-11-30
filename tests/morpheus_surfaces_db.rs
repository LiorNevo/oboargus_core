//! Database round-trip for the surface persistence layer.

use serde_json::json;
use uuid::Uuid;

use obolargus_core::common::tx_pool;
use obolargus_core::morpheus::{persistence, surface_persistence};

#[tokio::test]
async fn surface_revision_and_action_round_trip() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let owner = "morpheus-surface-test-owner";
    let conversation = persistence::create_conversation(&pool, owner, Uuid::new_v4())
        .await
        .expect("conversation");
    let (user, agent, turn) = persistence::create_turn(
        &pool,
        owner,
        conversation.id,
        "Show the last loads as a table.",
        "surface-client-1",
    )
    .await
    .expect("turn");

    let components = json!([
        {"id": "root", "type": "SurfaceCard", "props": {"title": "Loads"}, "children": ["t"]},
        {"id": "t", "type": "Table", "props": {"columns": [], "data": []}}
    ]);
    let (surface, revision) = surface_persistence::create_surface(
        &pool,
        conversation.id,
        agent.id,
        turn.id,
        "1.0.0",
        "sha256:test",
        "Data load history",
        Some("loads"),
        components,
        json!({"rows": []}),
        2,
        11,
    )
    .await
    .expect("surface");
    assert_eq!(surface.current_revision, 1);
    assert_eq!(revision.component_count, 2);

    let listed = surface_persistence::list_surfaces_for_message(&pool, agent.id, false)
        .await
        .expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].provider_key.as_deref(), Some("loads"));

    let (updated, revision_two) = surface_persistence::update_surface(
        &pool,
        surface.id,
        turn.id,
        json!([{"id": "root", "type": "SurfaceText", "props": {"text": "Updated"}}]),
        json!({}),
        1,
        2,
    )
    .await
    .expect("update");
    assert_eq!(updated.current_revision, 2);
    assert_eq!(revision_two.revision, 2);

    persistence::set_message_status(&pool, agent.id, "complete", None, None)
        .await
        .expect("message complete");
    persistence::set_turn_status(&pool, turn.id, "completed", None, None, None)
        .await
        .expect("turn complete");
    let latest = surface_persistence::latest_completed_turn(&pool, conversation.id)
        .await
        .expect("latest");
    assert_eq!(latest, Some(turn.id));

    let action = surface_persistence::insert_surface_action(
        &pool,
        surface.id,
        updated.current_revision,
        conversation.id,
        user.id,
        Some(turn.id),
        "t",
        "row_action",
        "action",
        json!({"row": "AAPL"}),
        "row: AAPL",
        "accepted",
        "surface-action-1",
    )
    .await
    .expect("action");
    let replay = surface_persistence::get_surface_action_by_client_id(
        &pool,
        conversation.id,
        "surface-action-1",
    )
    .await
    .expect("replay")
    .expect("existing");
    assert_eq!(replay.id, action.id);

    let withdrawn = surface_persistence::withdraw_surface(&pool, surface.id)
        .await
        .expect("withdraw");
    assert_eq!(withdrawn.status, "withdrawn");

    let owned = surface_persistence::get_owned_surface(&pool, owner, surface.id)
        .await
        .expect("owned");
    assert_eq!(owned.id, surface.id);
    assert!(
        surface_persistence::get_owned_surface(&pool, "another-owner", surface.id)
            .await
            .is_err()
    );
    assert_eq!(
        surface_persistence::list_surfaces_for_conversation(&pool, conversation.id, true)
            .await
            .expect("conversation surfaces")
            .len(),
        1
    );
    assert_eq!(
        surface_persistence::list_surfaces_for_turn(&pool, turn.id)
            .await
            .expect("turn surfaces")
            .len(),
        1
    );

    persistence::delete_conversation(&pool, owner, conversation.id)
        .await
        .expect("delete conversation");
    assert!(
        surface_persistence::get_surface(&pool, surface.id)
            .await
            .is_err()
    );
}
