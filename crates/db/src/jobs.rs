//! Idempotent job enqueue shared by request handlers and the service layer.
//! The durable executor itself lives in the root crate's `jobs` module.

use serde_json::Value;
use simplixin_common::error::{ApiError, ApiResult};
use sqlx::PgPool;
use uuid::Uuid;

/// Definitions this system knows how to execute. Unknown names are rejected
/// instead of being silently marked successful.
pub const DEFINITIONS: &[&str] = &[
    "publish_social_post",
    "sync_provider_status",
    "refresh_social_tokens",
    "collect_analytics",
    "fetch_rss_feed",
    "poll_repurposing",
    "generate_embeddings",
    "dispatch_webhook",
    "cleanup_media",
    "process_automation_event",
    "run_workflow",
    "provision_brand_profile",
];

/// One statement: insert-or-reuse. The `union all` branch returns the existing
/// id when `ON CONFLICT DO NOTHING` skipped the insert, without a second round
/// trip (and without a race where the conflicting row is removed in between).
pub(crate) const ENQUEUE_SQL: &str = r#"
    with inserted as (
        insert into public.job_runs (workspace_id, definition_name, idempotency_key, payload)
        values ($1, $2, $3, $4)
        on conflict (idempotency_key) do nothing
        returning id
    )
    select id from inserted
    union all
    select id from public.job_runs where idempotency_key = $3
    limit 1
"#;

pub async fn enqueue(
    pool: &PgPool,
    workspace_id: Uuid,
    definition_name: &str,
    idempotency_key: &str,
    payload: Value,
) -> ApiResult<Uuid> {
    if !DEFINITIONS.contains(&definition_name) {
        return Err(ApiError::bad_request(format!(
            "Unknown job definition '{definition_name}'"
        )));
    }
    if idempotency_key.is_empty() || idempotency_key.len() > 512 {
        return Err(ApiError::validation("Invalid job idempotency key"));
    }
    sqlx::query_scalar::<_, Uuid>(ENQUEUE_SQL)
        .bind(workspace_id)
        .bind(definition_name)
        .bind(idempotency_key)
        .bind(payload)
        .fetch_one(pool)
        .await
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_sql_is_idempotent() {
        assert!(ENQUEUE_SQL.contains("insert into public.job_runs"));
        assert!(ENQUEUE_SQL.contains("on conflict (idempotency_key) do nothing"));
        assert!(ENQUEUE_SQL.contains("where idempotency_key = $3"));
    }

    #[test]
    fn all_definitions_are_valid_names() {
        for name in DEFINITIONS {
            assert!(!name.is_empty());
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }
}
