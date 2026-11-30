//! Owner-scoped SQL for rendered surfaces, revisions, and actions.

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::morpheus::error::MorpheusError;
use crate::morpheus::model::{
    MessageKind, SurfaceActionRecord, SurfaceRecord, SurfaceRevisionRecord, ToolCallKind,
    ToolCallRecord,
};

fn db(error: sqlx::Error) -> MorpheusError {
    MorpheusError::db(error)
}

fn missing(what: &str) -> MorpheusError {
    MorpheusError::NotFound(what.to_string())
}

/// Creates a surface and its first revision atomically.
#[allow(clippy::too_many_arguments)]
pub async fn create_surface(
    pool: &PgPool,
    conversation_id: Uuid,
    message_id: Uuid,
    turn_id: Uuid,
    catalog_version: &str,
    catalog_fingerprint: &str,
    title: &str,
    provider_key: Option<&str>,
    components: Value,
    data: Value,
    component_count: i32,
    data_bytes: i32,
) -> Result<(SurfaceRecord, SurfaceRevisionRecord), MorpheusError> {
    let mut tx = pool.begin().await.map_err(db)?;
    let position: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position) + 1, 0) FROM morpheus_surfaces WHERE message_id = $1",
    )
    .bind(message_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let surface = sqlx::query_as::<_, SurfaceRecord>(
        "INSERT INTO morpheus_surfaces \
            (conversation_id, message_id, turn_id, catalog_version, catalog_fingerprint, title, \
             position, provider_key, status, current_revision) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'complete', 1) \
         RETURNING id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                   catalog_fingerprint, title, position, provider_key, status, current_revision, \
                   created_at, updated_at, withdrawn_at",
    )
    .bind(conversation_id)
    .bind(message_id)
    .bind(turn_id)
    .bind(catalog_version)
    .bind(catalog_fingerprint)
    .bind(title)
    .bind(position)
    .bind(provider_key)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let revision = sqlx::query_as::<_, SurfaceRevisionRecord>(
        "INSERT INTO morpheus_surface_revisions \
            (surface_id, revision, components, data, component_count, data_bytes, created_by_turn_id) \
         VALUES ($1, 1, $2, $3, $4, $5, $6) \
         RETURNING id, surface_id, revision, components, data, component_count, data_bytes, \
                   created_by_turn_id, created_at",
    )
    .bind(surface.id)
    .bind(components)
    .bind(data)
    .bind(component_count)
    .bind(data_bytes)
    .bind(turn_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok((surface, revision))
}

/// Adds a revision and advances the surface's current revision.
pub async fn update_surface(
    pool: &PgPool,
    surface_id: Uuid,
    turn_id: Uuid,
    components: Value,
    data: Value,
    component_count: i32,
    data_bytes: i32,
) -> Result<(SurfaceRecord, SurfaceRevisionRecord), MorpheusError> {
    let mut tx = pool.begin().await.map_err(db)?;
    let surface = sqlx::query_as::<_, SurfaceRecord>(
        "UPDATE morpheus_surfaces \
         SET current_revision = current_revision + 1, updated_by_turn_id = $2, updated_at = NOW() \
         WHERE id = $1 AND status = 'complete' \
         RETURNING id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                   catalog_fingerprint, title, position, provider_key, status, current_revision, \
                   created_at, updated_at, withdrawn_at",
    )
    .bind(surface_id)
    .bind(turn_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or_else(|| missing("surface"))?;
    let revision = sqlx::query_as::<_, SurfaceRevisionRecord>(
        "INSERT INTO morpheus_surface_revisions \
            (surface_id, revision, components, data, component_count, data_bytes, created_by_turn_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         RETURNING id, surface_id, revision, components, data, component_count, data_bytes, \
                   created_by_turn_id, created_at",
    )
    .bind(surface.id)
    .bind(surface.current_revision)
    .bind(components)
    .bind(data)
    .bind(component_count)
    .bind(data_bytes)
    .bind(turn_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok((surface, revision))
}

/// Marks a surface withdrawn.
pub async fn withdraw_surface(
    pool: &PgPool,
    surface_id: Uuid,
) -> Result<SurfaceRecord, MorpheusError> {
    sqlx::query_as::<_, SurfaceRecord>(
        "UPDATE morpheus_surfaces \
         SET status = 'withdrawn', withdrawn_at = NOW(), updated_at = NOW() \
         WHERE id = $1 \
         RETURNING id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                   catalog_fingerprint, title, position, provider_key, status, current_revision, \
                   created_at, updated_at, withdrawn_at",
    )
    .bind(surface_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or_else(|| missing("surface"))
}

/// Gets a surface by id.
pub async fn get_surface(pool: &PgPool, surface_id: Uuid) -> Result<SurfaceRecord, MorpheusError> {
    sqlx::query_as::<_, SurfaceRecord>(
        "SELECT id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                catalog_fingerprint, title, position, provider_key, status, current_revision, \
                created_at, updated_at, withdrawn_at \
         FROM morpheus_surfaces WHERE id = $1",
    )
    .bind(surface_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or_else(|| missing("surface"))
}

/// Gets a surface only when the conversation belongs to the owner.
pub async fn get_owned_surface(
    pool: &PgPool,
    owner_id: &str,
    surface_id: Uuid,
) -> Result<SurfaceRecord, MorpheusError> {
    sqlx::query_as::<_, SurfaceRecord>(
        "SELECT s.id, s.conversation_id, s.message_id, s.turn_id, s.updated_by_turn_id, \
                s.catalog_version, s.catalog_fingerprint, s.title, s.position, s.provider_key, \
                s.status, s.current_revision, s.created_at, s.updated_at, s.withdrawn_at \
         FROM morpheus_surfaces s \
         JOIN morpheus_conversations c ON c.id = s.conversation_id \
         WHERE s.id = $1 AND c.owner_id = $2",
    )
    .bind(surface_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or_else(|| missing("surface"))
}

/// Gets one revision.
pub async fn get_surface_revision(
    pool: &PgPool,
    surface_id: Uuid,
    revision: i32,
) -> Result<SurfaceRevisionRecord, MorpheusError> {
    sqlx::query_as::<_, SurfaceRevisionRecord>(
        "SELECT id, surface_id, revision, components, data, component_count, data_bytes, \
                created_by_turn_id, created_at \
         FROM morpheus_surface_revisions WHERE surface_id = $1 AND revision = $2",
    )
    .bind(surface_id)
    .bind(revision)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or_else(|| missing("surface revision"))
}

/// Gets the current revision of a surface.
pub async fn get_current_revision(
    pool: &PgPool,
    surface: &SurfaceRecord,
) -> Result<SurfaceRevisionRecord, MorpheusError> {
    get_surface_revision(pool, surface.id, surface.current_revision).await
}

/// Lists surfaces for one message, excluding withdrawn by default.
pub async fn list_surfaces_for_message(
    pool: &PgPool,
    message_id: Uuid,
    include_withdrawn: bool,
) -> Result<Vec<SurfaceRecord>, MorpheusError> {
    let sql = if include_withdrawn {
        "SELECT id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                catalog_fingerprint, title, position, provider_key, status, current_revision, \
                created_at, updated_at, withdrawn_at \
         FROM morpheus_surfaces WHERE message_id = $1 ORDER BY position, id"
    } else {
        "SELECT id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                catalog_fingerprint, title, position, provider_key, status, current_revision, \
                created_at, updated_at, withdrawn_at \
         FROM morpheus_surfaces WHERE message_id = $1 AND status <> 'withdrawn' ORDER BY position, id"
    };
    sqlx::query_as::<_, SurfaceRecord>(sql)
        .bind(message_id)
        .fetch_all(pool)
        .await
        .map_err(db)
}

/// Lists surfaces produced or updated by a turn.
pub async fn list_surfaces_for_turn(
    pool: &PgPool,
    turn_id: Uuid,
) -> Result<Vec<SurfaceRecord>, MorpheusError> {
    sqlx::query_as::<_, SurfaceRecord>(
        "SELECT id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                catalog_fingerprint, title, position, provider_key, status, current_revision, \
                created_at, updated_at, withdrawn_at \
         FROM morpheus_surfaces \
         WHERE turn_id = $1 OR updated_by_turn_id = $1 \
         ORDER BY created_at, position, id",
    )
    .bind(turn_id)
    .fetch_all(pool)
    .await
    .map_err(db)
}

/// Lists surfaces for a conversation.
pub async fn list_surfaces_for_conversation(
    pool: &PgPool,
    conversation_id: Uuid,
    include_withdrawn: bool,
) -> Result<Vec<SurfaceRecord>, MorpheusError> {
    let sql = if include_withdrawn {
        "SELECT id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                catalog_fingerprint, title, position, provider_key, status, current_revision, \
                created_at, updated_at, withdrawn_at \
         FROM morpheus_surfaces WHERE conversation_id = $1 ORDER BY created_at, position, id"
    } else {
        "SELECT id, conversation_id, message_id, turn_id, updated_by_turn_id, catalog_version, \
                catalog_fingerprint, title, position, provider_key, status, current_revision, \
                created_at, updated_at, withdrawn_at \
         FROM morpheus_surfaces WHERE conversation_id = $1 AND status <> 'withdrawn' \
         ORDER BY created_at, position, id"
    };
    sqlx::query_as::<_, SurfaceRecord>(sql)
        .bind(conversation_id)
        .fetch_all(pool)
        .await
        .map_err(db)
}

/// Latest completed turn id for a conversation.
pub async fn latest_completed_turn(
    pool: &PgPool,
    conversation_id: Uuid,
) -> Result<Option<Uuid>, MorpheusError> {
    sqlx::query_scalar(
        "SELECT id FROM morpheus_turns WHERE conversation_id = $1 AND status = 'completed' \
         ORDER BY COALESCE(ended_at, created_at) DESC, created_at DESC LIMIT 1",
    )
    .bind(conversation_id)
    .fetch_optional(pool)
    .await
    .map_err(db)
}

/// Inserts a surface action row.
#[allow(clippy::too_many_arguments)]
pub async fn insert_surface_action(
    pool: &PgPool,
    surface_id: Uuid,
    surface_revision: i32,
    conversation_id: Uuid,
    message_id: Uuid,
    turn_id: Option<Uuid>,
    component_id: &str,
    action_name: &str,
    mode: &str,
    values: Value,
    values_summary: &str,
    status: &str,
    client_action_id: &str,
) -> Result<SurfaceActionRecord, MorpheusError> {
    sqlx::query_as::<_, SurfaceActionRecord>(
        "INSERT INTO morpheus_surface_actions \
            (surface_id, surface_revision, conversation_id, message_id, turn_id, component_id, \
             action_name, mode, values, values_summary, status, client_action_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         RETURNING id, surface_id, surface_revision, conversation_id, message_id, turn_id, \
                   component_id, action_name, mode, values, values_summary, status, error_code, \
                   error_message, client_action_id, created_at, completed_at",
    )
    .bind(surface_id)
    .bind(surface_revision)
    .bind(conversation_id)
    .bind(message_id)
    .bind(turn_id)
    .bind(component_id)
    .bind(action_name)
    .bind(mode)
    .bind(values)
    .bind(values_summary)
    .bind(status)
    .bind(client_action_id)
    .fetch_one(pool)
    .await
    .map_err(db)
}

/// Gets an action by id.
pub async fn get_surface_action(
    pool: &PgPool,
    action_id: Uuid,
) -> Result<SurfaceActionRecord, MorpheusError> {
    sqlx::query_as::<_, SurfaceActionRecord>(
        "SELECT id, surface_id, surface_revision, conversation_id, message_id, turn_id, \
                component_id, action_name, mode, values, values_summary, status, error_code, \
                error_message, client_action_id, created_at, completed_at \
         FROM morpheus_surface_actions WHERE id = $1",
    )
    .bind(action_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or_else(|| missing("surface action"))
}

/// Gets an action by its idempotency key.
pub async fn get_surface_action_by_client_id(
    pool: &PgPool,
    conversation_id: Uuid,
    client_action_id: &str,
) -> Result<Option<SurfaceActionRecord>, MorpheusError> {
    sqlx::query_as::<_, SurfaceActionRecord>(
        "SELECT id, surface_id, surface_revision, conversation_id, message_id, turn_id, \
                component_id, action_name, mode, values, values_summary, status, error_code, \
                error_message, client_action_id, created_at, completed_at \
         FROM morpheus_surface_actions \
         WHERE conversation_id = $1 AND client_action_id = $2",
    )
    .bind(conversation_id)
    .bind(client_action_id)
    .fetch_optional(pool)
    .await
    .map_err(db)
}

/// Marks accepted actions for a turn with a terminal status.
pub async fn complete_surface_actions_for_turn(
    pool: &PgPool,
    turn_id: Uuid,
    status: &str,
) -> Result<u64, MorpheusError> {
    let result = sqlx::query(
        "UPDATE morpheus_surface_actions SET status = $2, completed_at = COALESCE(completed_at, NOW()) \
         WHERE turn_id = $1 AND status = 'accepted'",
    )
    .bind(turn_id)
    .bind(status)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(result.rows_affected())
}

/// Updates an action's status and error.
pub async fn set_surface_action_status(
    pool: &PgPool,
    action_id: Uuid,
    status: &str,
    error_code: Option<&str>,
    error_message: Option<&str>,
) -> Result<(), MorpheusError> {
    sqlx::query(
        "UPDATE morpheus_surface_actions \
         SET status = $2, error_code = $3, error_message = $4, \
             completed_at = CASE WHEN $2 IN ('completed','rejected','stale','failed') \
                                 THEN COALESCE(completed_at, NOW()) ELSE completed_at END \
         WHERE id = $1",
    )
    .bind(action_id)
    .bind(status)
    .bind(error_code)
    .bind(error_message)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

/// Lists actions for a turn's conversation window.
pub async fn list_surface_actions_for_turn(
    pool: &PgPool,
    turn_id: Uuid,
) -> Result<Vec<SurfaceActionRecord>, MorpheusError> {
    sqlx::query_as::<_, SurfaceActionRecord>(
        "SELECT a.id, a.surface_id, a.surface_revision, a.conversation_id, a.message_id, a.turn_id, \
                a.component_id, a.action_name, a.mode, a.values, a.values_summary, a.status, \
                a.error_code, a.error_message, a.client_action_id, a.created_at, a.completed_at \
         FROM morpheus_surface_actions a \
         JOIN morpheus_turns t ON t.id = $1 \
         WHERE a.conversation_id = t.conversation_id \
         ORDER BY a.created_at, a.id",
    )
    .bind(turn_id)
    .fetch_all(pool)
    .await
    .map_err(db)
}

/// Lists actions for a conversation.
pub async fn list_surface_actions_for_conversation(
    pool: &PgPool,
    conversation_id: Uuid,
) -> Result<Vec<SurfaceActionRecord>, MorpheusError> {
    sqlx::query_as::<_, SurfaceActionRecord>(
        "SELECT id, surface_id, surface_revision, conversation_id, message_id, turn_id, \
                component_id, action_name, mode, values, values_summary, status, error_code, \
                error_message, client_action_id, created_at, completed_at \
         FROM morpheus_surface_actions WHERE conversation_id = $1 \
         ORDER BY created_at, id",
    )
    .bind(conversation_id)
    .fetch_all(pool)
    .await
    .map_err(db)
}

/// Records an internal surface tool call for provider context and audit.
#[allow(clippy::too_many_arguments)]
pub async fn insert_surface_tool_call(
    pool: &PgPool,
    turn_id: Uuid,
    provider_call_id: &str,
    tool_id: &str,
    kind: ToolCallKind,
    arguments: Value,
    arguments_summary: &str,
    result_summary: &str,
    surface_id: Option<Uuid>,
) -> Result<ToolCallRecord, MorpheusError> {
    sqlx::query_as::<_, ToolCallRecord>(
        "INSERT INTO morpheus_tool_calls \
            (turn_id, provider_call_id, tool_id, tool_version, arguments, arguments_summary, \
             risk, status, result_summary, kind, surface_id, completed_at) \
         VALUES ($1, $2, $3, 1, $4, $5, 'read', 'succeeded', $6, $7, $8, NOW()) \
         RETURNING id, turn_id, provider_call_id, tool_id, tool_version, arguments, \
                   arguments_summary, risk, status, result_summary, result_truncated, error_code, \
                   error_message, approval_id, started_at, completed_at, created_at, kind, surface_id",
    )
    .bind(turn_id)
    .bind(provider_call_id)
    .bind(tool_id)
    .bind(arguments)
    .bind(arguments_summary)
    .bind(result_summary)
    .bind(kind.as_str())
    .bind(surface_id)
    .fetch_one(pool)
    .await
    .map_err(db)
}

/// Marks a surface tool call failed.
pub async fn fail_surface_tool_call(
    pool: &PgPool,
    turn_id: Uuid,
    provider_call_id: &str,
    tool_id: &str,
    kind: ToolCallKind,
    arguments_summary: &str,
    error: &str,
) -> Result<ToolCallRecord, MorpheusError> {
    sqlx::query_as::<_, ToolCallRecord>(
        "INSERT INTO morpheus_tool_calls \
            (turn_id, provider_call_id, tool_id, tool_version, arguments, arguments_summary, \
             risk, status, error_code, error_message, kind, completed_at) \
         VALUES ($1, $2, $3, 1, '{}'::jsonb, $4, 'read', 'failed', 'invalid_surface', $5, $6, NOW()) \
         RETURNING id, turn_id, provider_call_id, tool_id, tool_version, arguments, \
                   arguments_summary, risk, status, result_summary, result_truncated, error_code, \
                   error_message, approval_id, started_at, completed_at, created_at, kind, surface_id",
    )
    .bind(turn_id)
    .bind(provider_call_id)
    .bind(tool_id)
    .bind(arguments_summary)
    .bind(error)
    .bind(kind.as_str())
    .fetch_one(pool)
    .await
    .map_err(db)
}

/// Marks a user message as a surface action with public metadata.
pub async fn mark_message_surface_action(
    pool: &PgPool,
    message_id: Uuid,
    metadata: Value,
) -> Result<(), MorpheusError> {
    sqlx::query(
        "UPDATE morpheus_messages SET kind = 'surface_action', metadata = $2, updated_at = NOW() \
         WHERE id = $1",
    )
    .bind(message_id)
    .bind(metadata)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

/// Message kind for a surface action user message.
pub fn surface_action_kind() -> &'static str {
    MessageKind::SurfaceAction.as_str()
}
