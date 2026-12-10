//! Redis dispatch relay. Postgres `job_runs` stays the source of truth; this
//! service publishes due job ids to per-service Redis Streams and marks them
//! dispatched. Only definitions with a dedicated worker are routed — all
//! others remain for the Postgres poller.

use crate::{config::Config, error::ApiResult, state::AppState};
use simplixin_queue::Queue;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// A job left dispatched but unconsumed for this long is eligible again. This
/// covers a crash between marking `dispatched_at` and publishing to Redis.
const DISPATCH_STALE_SECONDS: i64 = 600;
const DISPATCH_BATCH: i64 = 100;

/// Which dedicated worker service handles a definition. `None` means the
/// definition stays in Postgres and is claimed by the API's local poller.
pub fn redis_route(definition: &str) -> Option<&'static str> {
    match definition {
        "process_automation_event" => Some("worker-dm"),
        "publish_social_post"
        | "sync_provider_status"
        | "collect_analytics"
        | "dispatch_webhook" => Some("worker-post"),
        _ => None,
    }
}

pub fn stream_name(prefix: &str, service: &str) -> String {
    format!("{}:{}", prefix, service)
}

/// Scan for due jobs, publish their ids to the owning service's stream, and
/// mark them dispatched. A failed publish clears the marker so the next poll
/// retries. Returns the number successfully dispatched.
pub async fn dispatch_due(pool: &PgPool, queue: &Queue, config: &Config) -> ApiResult<usize> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        r#"
        select id, definition_name
          from public.job_runs
         where status = 'queued'
           and run_after <= now()
           and (dispatched_at is null or dispatched_at < now() - ($1::double precision * interval '1 second'))
         order by run_after, created_at
         limit $2
        "#,
    )
    .bind(DISPATCH_STALE_SECONDS)
    .bind(DISPATCH_BATCH)
    .fetch_all(pool)
    .await?;

    let mut dispatched = 0;
    for (id, definition) in rows {
        let Some(service) = redis_route(&definition) else {
            continue;
        };
        // Atomically claim the job for dispatch. The stale clause lets a job
        // whose previous dispatch was lost be picked up again.
        let claimed = sqlx::query(
            r#"update public.job_runs
                  set dispatched_at = now()
                where id = $1
                  and status = 'queued'
                  and (dispatched_at is null or dispatched_at < now() - ($2::double precision * interval '1 second'))"#,
        )
        .bind(id)
        .bind(DISPATCH_STALE_SECONDS)
        .execute(pool)
        .await?;
        if claimed.rows_affected() == 0 {
            continue;
        }

        let stream = stream_name(&config.job_stream_prefix, service);
        match queue.publish(&stream, id, &definition).await {
            Ok(_) => dispatched += 1,
            Err(err) => {
                tracing::error!(
                    job_id = %id,
                    service,
                    error = %err,
                    "redis publish failed; clearing dispatch marker"
                );
                if let Err(reset_err) =
                    sqlx::query(r#"update public.job_runs set dispatched_at = null where id = $1"#)
                        .bind(id)
                        .execute(pool)
                        .await
                {
                    tracing::error!(job_id = %id, error = %reset_err, "failed to clear dispatch marker");
                }
            }
        }
    }
    Ok(dispatched)
}

/// Run the dispatch relay forever. Spawn during API startup when Redis is
/// configured. Each routed stream gets a consumer group created up front.
pub async fn run_dispatcher(state: AppState, queue: Queue) {
    for service in ["worker-dm", "worker-post"] {
        let stream = stream_name(&state.config.job_stream_prefix, service);
        if let Err(err) = queue
            .ensure_group(&stream, &state.config.job_consumer_group)
            .await
        {
            tracing::error!(%stream, error = %err, "failed to ensure redis consumer group");
            return;
        }
    }
    let poll = Duration::from_millis(state.config.dispatch_poll_interval_ms);
    tracing::info!(
        poll_ms = poll.as_millis() as u64,
        "redis dispatch relay started"
    );
    loop {
        match dispatch_due(&state.pool, &queue, &state.config).await {
            Ok(0) => tokio::time::sleep(poll).await,
            Ok(n) => tracing::info!(dispatched = n, "redis dispatch batch"),
            Err(err) => {
                tracing::error!(error = %err.body.error, "redis dispatch failed");
                tokio::time::sleep(poll).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_dedicated_definitions_only() {
        assert_eq!(redis_route("process_automation_event"), Some("worker-dm"));
        assert_eq!(redis_route("publish_social_post"), Some("worker-post"));
        assert_eq!(redis_route("sync_provider_status"), Some("worker-post"));
        assert_eq!(redis_route("collect_analytics"), Some("worker-post"));
        assert_eq!(redis_route("dispatch_webhook"), Some("worker-post"));
        assert_eq!(redis_route("generate_embeddings"), None);
        assert_eq!(redis_route("run_workflow"), None);
    }

    #[test]
    fn stream_name_uses_prefix() {
        assert_eq!(stream_name("test:jobs", "worker-dm"), "test:jobs:worker-dm");
    }
}
