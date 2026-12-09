//! Durable background workers backed by `public.job_runs` and
//! `public.publish_fallbacks`.
//!
//! Postgres is the queue. Claims use `FOR UPDATE SKIP LOCKED` so several worker
//! instances can run concurrently without processing the same row twice. Every
//! run carries workspace attribution and an idempotency key, retries use
//! catalog-driven exponential backoff, and exhausted runs are dead-lettered.
//! Long-running work never executes inside a request handler.

mod automation;
mod fallback;
mod handlers;
mod provision;
pub mod rag;
mod worker;
mod workflow;

pub use fallback::run_publish_fallbacks;
pub use worker::{enqueue, run_worker, run_worker_for, run_worker_for_redis, spawn_worker_for};

use crate::{
    error::{ApiError, ApiResult},
    provider::{ProviderContext, PublishResult},
};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

pub(crate) const POLL_INTERVAL: Duration = Duration::from_secs(2);
pub(crate) const CLAIM_LIMIT: i64 = 20;
/// A Redis dispatch marker older than this is considered lost and may be
/// reclaimed by the Postgres poller or re-published by the relay.
pub(crate) const DISPATCH_STALE_SECONDS: i64 = 600;

pub(crate) const DEFAULT_MAX_ATTEMPTS: i32 = 5;
pub(crate) const DEFAULT_BACKOFF_SECONDS: i64 = 60;
pub(crate) const MAX_BACKOFF_SECONDS: i64 = 3_600;

pub(crate) const DEFAULT_FALLBACK_ATTEMPTS: i32 = 12;
pub(crate) const DEFAULT_FALLBACK_BACKOFF_SECONDS: i64 = 300;
pub(crate) const MAX_FALLBACK_BACKOFF_SECONDS: i64 = 86_400;
pub(crate) const DEFAULT_FALLBACK_BUCKET: &str = "simplixin-media-private";

/// Definitions this worker knows how to execute. Unknown names are rejected
/// explicitly instead of being silently marked successful.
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

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ClaimedJob {
    pub(crate) id: Uuid,
    pub(crate) workspace_id: Option<Uuid>,
    pub(crate) definition_name: String,
    pub(crate) idempotency_key: String,
    pub(crate) payload: Value,
    pub(crate) attempts: i32,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ClaimedFallback {
    pub(crate) id: Uuid,
    pub(crate) workspace_id: Uuid,
    pub(crate) post_id: Uuid,
    pub(crate) provider_code: String,
    pub(crate) object_key: String,
    pub(crate) bucket: String,
    pub(crate) idempotency_key: String,
    pub(crate) request_payload: Value,
    pub(crate) attempts: i32,
}

#[derive(Clone, Copy)]
pub(crate) struct JobLimit {
    pub(crate) max_attempts: i32,
    pub(crate) backoff_seconds: i64,
}

#[derive(Default)]
pub(crate) struct JobLimits(pub(crate) HashMap<String, JobLimit>);

#[derive(Clone, Copy)]
pub(crate) struct FallbackSettings {
    pub(crate) max_attempts: i32,
    pub(crate) backoff_seconds: i64,
}

pub(crate) const SECRET_KEY_MARKERS: &[&str] = &[
    "token",
    "secret",
    "password",
    "api_key",
    "apikey",
    "authorization",
    "credential",
    "private_key",
];

/// Recursively drop secret-looking keys before a payload is persisted or
/// streamed. Used for deferred publish bodies (R2/DB) and SSE event payloads.
pub(crate) fn scrub_secrets(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut safe = Map::new();
            for (key, child) in map {
                let lowered = key.to_ascii_lowercase();
                if SECRET_KEY_MARKERS
                    .iter()
                    .any(|marker| lowered.contains(marker))
                {
                    continue;
                }
                safe.insert(key.clone(), scrub_secrets(child));
            }
            Value::Object(safe)
        }
        Value::Array(items) => Value::Array(items.iter().map(scrub_secrets).collect()),
        _ => value.clone(),
    }
}

/// Exponential backoff with a capped delay. `attempt` is 1-based (the claim
/// query increments `attempts` before the handler runs), so attempt 1 waits
/// `base_seconds`, attempt 2 waits `2 * base_seconds`, and so on.
pub(crate) fn compute_backoff(attempt: i32, base_seconds: i64, cap_seconds: i64) -> i64 {
    if base_seconds <= 0 {
        return 0;
    }
    let cap = cap_seconds.max(0);
    let shift = (attempt.max(1).saturating_sub(1) as u32).min(30);
    base_seconds.saturating_mul(1_i64 << shift).min(cap)
}

pub(crate) fn error_value(err: &ApiError) -> Value {
    serde_json::to_value(err).unwrap_or_else(|_| json!({"error": "worker error"}))
}

pub(crate) fn error_reason(err: &ApiError) -> String {
    let mut reason = err.body.error.clone();
    if reason.chars().count() > 2_000 {
        reason = reason.chars().take(2_000).collect();
    }
    reason
}

pub(crate) fn worker_id() -> String {
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "local".to_string());
    let mut id = format!("rust-{}@{}", std::process::id(), host);
    id.truncate(200);
    id
}

pub(crate) fn payload_object(payload: &Value) -> ApiResult<&Map<String, Value>> {
    payload
        .as_object()
        .ok_or_else(|| ApiError::bad_request("Job payload must be a JSON object"))
}

pub(crate) fn optional_uuid(body: &Map<String, Value>, key: &str) -> Option<Uuid> {
    body.get(key)
        .and_then(Value::as_str)
        .and_then(|value| value.parse().ok())
}

pub(crate) fn provider_context(workspace_id: Uuid, body: &Map<String, Value>) -> ProviderContext {
    ProviderContext {
        provider_code_override: body
            .get("provider_code")
            .and_then(Value::as_str)
            .map(str::to_string),
        workspace_id,
        profile_id: body
            .get("profile_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        access_token: body
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

pub(crate) fn is_rate_limit_deferral(result: &PublishResult) -> bool {
    result
        .provider_metadata
        .get("fallback")
        .and_then(Value::as_bool)
        == Some(true)
        && result
            .provider_metadata
            .get("reason")
            .and_then(Value::as_str)
            == Some("rate_limited")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_exponential_and_capped() {
        assert_eq!(compute_backoff(1, 60, 3_600), 60);
        assert_eq!(compute_backoff(2, 60, 3_600), 120);
        assert_eq!(compute_backoff(3, 60, 3_600), 240);
        assert_eq!(compute_backoff(20, 60, 3_600), 3_600);
        assert_eq!(compute_backoff(0, 60, 3_600), 60);
        assert_eq!(compute_backoff(1, 0, 3_600), 0);
        assert_eq!(compute_backoff(4, 60, 10), 10);
    }

    #[test]
    fn enqueue_sql_is_idempotent() {
        assert!(ENQUEUE_SQL.contains("insert into public.job_runs"));
        assert!(ENQUEUE_SQL.contains("on conflict (idempotency_key) do nothing"));
        assert!(ENQUEUE_SQL.contains("returning id"));
        assert!(ENQUEUE_SQL.contains("where idempotency_key = $3"));
    }

    #[test]
    fn scrub_secrets_removes_sensitive_keys_recursively() {
        let input = json!({
            "content": "hello",
            "access_token": "do-not-log",
            "nested": {"api_key": "do-not-log", "safe": 1},
            "items": [{"password": "do-not-log", "id": 2}]
        });
        assert_eq!(
            scrub_secrets(&input),
            json!({
                "content": "hello",
                "nested": {"safe": 1},
                "items": [{"id": 2}]
            })
        );
    }

    #[test]
    fn all_dispatch_names_are_declared() {
        for name in DEFINITIONS {
            assert!(!name.is_empty());
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }
}
