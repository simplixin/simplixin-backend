//! Job worker loop: claim due runs from Postgres, execute their definition,
//! and record success, retry, or dead-letter outcomes.

use super::handlers::{
    cleanup_media, collect_analytics, dispatch_webhook, fetch_rss_feed, generate_embeddings,
    poll_repurposing, publish_social_post, sync_provider_status,
};
use super::*;
use super::{
    automation::process_automation_event, provision::provision_brand_profile,
    workflow::run_workflow,
};
use crate::service::dispatch::stream_name;
use crate::state::AppState;
use simplixin_queue::{ClaimedMessage, Queue};
use sqlx::PgPool;

/// Idempotently enqueue a job. Reusing an idempotency key returns the original
/// run id instead of creating a duplicate.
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

/// Run the job worker forever. Spawn this with `tokio::spawn` during start-up.
pub async fn run_worker(state: AppState) {
    run_worker_for(state, DEFINITIONS).await
}

/// Run a worker restricted to a specific set of job definitions. Each pilot
/// service uses this to claim only its own work from the shared queue.
pub async fn run_worker_for(state: AppState, definitions: &'static [&'static str]) {
    let worker = worker_id();
    tracing::info!(worker = %worker, "job worker started");
    loop {
        match claim_jobs(&state, &worker, definitions).await {
            Ok(jobs) if jobs.is_empty() => {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            Ok(jobs) => {
                let limits = load_limits(&state.pool).await.unwrap_or_default();
                for job in jobs {
                    process_job(&state, job, &limits).await;
                }
            }
            Err(err) => {
                tracing::error!(error = %err.body.error, "job claim failed");
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }
    }
}

/// Atomically claim a bounded batch of due jobs. The CTE does the same thing as
/// `select ... for update skip locked` followed by an `update`, but in one
/// statement so two workers can never claim the same run.
async fn claim_jobs(
    state: &AppState,
    worker: &str,
    definitions: &[&str],
) -> ApiResult<Vec<ClaimedJob>> {
    let mut tx = state.pool.begin().await?;
    let jobs = sqlx::query_as::<_, ClaimedJob>(
        r#"
        with claimed as (
            select jr.id
              from public.job_runs jr
             where jr.status = 'queued'
               and jr.run_after <= now()
               and jr.definition_name = any($3)
               -- Redis-dispatched runs are consumed by the worker services.
               -- A stale dispatch marker falls back to this poller.
               and (jr.dispatched_at is null
                    or jr.dispatched_at < now() - ($4::double precision * interval '1 second'))
             order by jr.run_after, jr.created_at
             limit $1
               for update skip locked
        )
        update public.job_runs jr
           set status = 'running',
               attempts = jr.attempts + 1,
               started_at = coalesce(jr.started_at, now()),
               locked_at = now(),
               locked_by = $2
          from claimed c
         where jr.id = c.id
        returning jr.id, jr.workspace_id, jr.definition_name,
                  jr.idempotency_key, jr.payload, jr.attempts
        "#,
    )
    .bind(CLAIM_LIMIT)
    .bind(worker)
    .bind(
        definitions
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
    )
    .bind(DISPATCH_STALE_SECONDS)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(jobs)
}

async fn load_limits(pool: &PgPool) -> ApiResult<JobLimits> {
    let rows: Vec<(String, i32, i64)> = sqlx::query_as(
        "select name, max_attempts, backoff_seconds::bigint from public.job_definitions",
    )
    .fetch_all(pool)
    .await?;
    Ok(JobLimits(
        rows.into_iter()
            .map(|(name, max_attempts, backoff_seconds)| {
                (
                    name,
                    JobLimit {
                        max_attempts,
                        backoff_seconds,
                    },
                )
            })
            .collect(),
    ))
}

async fn process_job(state: &AppState, job: ClaimedJob, limits: &JobLimits) {
    let id = job.id;
    let definition = job.definition_name.clone();
    let limit = limits.0.get(&definition);
    let max_attempts = limit.map_or(DEFAULT_MAX_ATTEMPTS, |l| l.max_attempts);
    let backoff_seconds = limit.map_or(DEFAULT_BACKOFF_SECONDS, |l| l.backoff_seconds);

    tracing::info!(
        job_id = %id,
        definition = %definition,
        workspace_id = ?job.workspace_id,
        attempts = job.attempts,
        "executing job"
    );

    match execute(state, &job).await {
        Ok(result) => {
            if let Err(err) = succeed(state, id, result).await {
                tracing::error!(job_id = %id, error = %err.body.error, "failed to finish job");
            }
        }
        Err(err) => {
            if let Err(err) = fail_job(state, &job, &err, max_attempts, backoff_seconds).await {
                tracing::error!(job_id = %id, error = %err.body.error, "failed to record job error");
            }
        }
    }
}

async fn succeed(state: &AppState, id: Uuid, result: Value) -> ApiResult<()> {
    sqlx::query(
        r#"update public.job_runs
              set status = 'succeeded', result = $2, last_error = null, finished_at = now()
            where id = $1"#,
    )
    .bind(id)
    .bind(result)
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn fail_job(
    state: &AppState,
    job: &ClaimedJob,
    err: &ApiError,
    max_attempts: i32,
    backoff_seconds: i64,
) -> ApiResult<()> {
    let error = error_value(err);
    let mut tx = state.pool.begin().await?;
    // Record the failed attempt first, then resolve to a retry or a dead letter
    // in the same transaction so observers never see a half-updated ledger.
    sqlx::query(
        r#"update public.job_runs
              set status = 'failed', last_error = $2, finished_at = now()
            where id = $1"#,
    )
    .bind(job.id)
    .bind(error.clone())
    .execute(&mut *tx)
    .await?;

    if job.attempts >= max_attempts {
        sqlx::query(r#"update public.job_runs set status = 'dead_letter' where id = $1"#)
            .bind(job.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"insert into public.dead_letters
                   (job_run_id, workspace_id, reason, payload, error)
               values ($1, $2, $3, $4, $5)"#,
        )
        .bind(job.id)
        .bind(job.workspace_id)
        .bind(error_reason(err))
        .bind(job.payload.clone())
        .bind(error)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::warn!(
            job_id = %job.id,
            definition = %job.definition_name,
            attempts = job.attempts,
            error = %err.body.error,
            "job dead-lettered"
        );
    } else {
        let delay = compute_backoff(job.attempts, backoff_seconds, MAX_BACKOFF_SECONDS);
        sqlx::query(
            r#"update public.job_runs
                  set status = 'queued',
                      started_at = null,
                      finished_at = null,
                      locked_at = null,
                      locked_by = null,
                      dispatched_at = null,
                      run_after = now() + ($2 || ' seconds')::interval
                where id = $1"#,
        )
        .bind(job.id)
        .bind(delay)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::warn!(
            job_id = %job.id,
            definition = %job.definition_name,
            attempts = job.attempts,
            retry_in_seconds = delay,
            error = %err.body.error,
            "job scheduled for retry"
        );
    }
    Ok(())
}

async fn execute(state: &AppState, job: &ClaimedJob) -> ApiResult<Value> {
    let workspace_id = job
        .workspace_id
        .ok_or_else(|| ApiError::internal("Job run is missing workspace attribution"))?;
    match job.definition_name.as_str() {
        "publish_social_post" => {
            publish_social_post(state, workspace_id, &job.payload, &job.idempotency_key).await
        }
        "sync_provider_status" => sync_provider_status(state, workspace_id, &job.payload).await,
        "refresh_social_tokens" => Err(ApiError::not_implemented(
            "refresh_social_tokens requires encrypted provider credentials that are not exposed to the Rust worker",
        )),
        "collect_analytics" => collect_analytics(state, workspace_id, &job.payload).await,
        "fetch_rss_feed" => fetch_rss_feed(state, workspace_id, &job.payload).await,
        "poll_repurposing" => poll_repurposing(state, workspace_id, &job.payload).await,
        "generate_embeddings" => generate_embeddings(state, workspace_id).await,
        "dispatch_webhook" => dispatch_webhook(state, workspace_id, &job.payload).await,
        "cleanup_media" => cleanup_media(state).await,
        "process_automation_event" => process_automation_event(state, &job.payload).await,
        "run_workflow" => run_workflow(state, &job.payload).await,
        "provision_brand_profile" => provision_brand_profile(state, &job.payload).await,
        other => Err(ApiError::internal(format!(
            "Unknown job definition '{other}'"
        ))),
    }
}

/// Atomically claim a specific job by id for Redis delivery. Only jobs that
/// were marked dispatched are eligible, so the Postgres poller and the Redis
/// worker cannot both run the same attempt.
pub async fn claim_job_by_id(
    state: &AppState,
    id: Uuid,
    worker: &str,
    definitions: &[&str],
) -> ApiResult<Option<ClaimedJob>> {
    let mut tx = state.pool.begin().await?;
    let jobs = sqlx::query_as::<_, ClaimedJob>(
        r#"
        update public.job_runs jr
           set status = 'running',
               attempts = jr.attempts + 1,
               started_at = coalesce(jr.started_at, now()),
               locked_at = now(),
               locked_by = $3
         where jr.id = $1
           and jr.status = 'queued'
           and jr.dispatched_at is not null
           and jr.definition_name = any($2)
         returning jr.id, jr.workspace_id, jr.definition_name,
                   jr.idempotency_key, jr.payload, jr.attempts
        "#,
    )
    .bind(id)
    .bind(
        definitions
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
    )
    .bind(worker)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(jobs.into_iter().next())
}

/// Load, claim, and execute one job by id. Used by the Redis worker. Returns
/// true when a queued job was found (regardless of outcome); false when the job
/// was already claimed or finished elsewhere.
pub async fn process_job_by_id(
    state: &AppState,
    id: Uuid,
    worker: &str,
    definitions: &[&str],
) -> ApiResult<bool> {
    let limits = load_limits(&state.pool).await.unwrap_or_default();
    match claim_job_by_id(state, id, worker, definitions).await? {
        Some(job) => {
            process_job(state, job, &limits).await;
            Ok(true)
        }
        None => Ok(false),
    }
}

async fn handle_redis_message(
    state: &AppState,
    queue: &Queue,
    stream: &str,
    group: &str,
    worker: &str,
    definitions: &[&str],
    message: ClaimedMessage,
) {
    match process_job_by_id(state, message.job_id, worker, definitions).await {
        Ok(_) => {
            // Postgres owns retries and dead letters. Once the attempt is
            // recorded, ack the stream entry so it is not reclaimed.
            if let Err(err) = queue.ack(stream, group, &message.stream_id).await {
                tracing::error!(job_id = %message.job_id, error = %err, "redis ack failed");
            }
        }
        Err(err) => {
            tracing::error!(
                job_id = %message.job_id,
                error = %err.body.error,
                "redis job processing failed; leaving entry pending"
            );
        }
    }
}

/// Run a worker that consumes job ids from a Redis Stream, loads the full job
/// from Postgres, processes it with the normal executor, and acks the entry.
/// Stale pending entries (e.g. after a worker crash) are reclaimed.
pub async fn run_worker_for_redis(
    state: AppState,
    service: &'static str,
    definitions: &'static [&'static str],
    queue: Queue,
) {
    let stream = stream_name(&state.config.job_stream_prefix, service);
    let group = state.config.job_consumer_group.clone();
    if let Err(err) = queue.ensure_group(&stream, &group).await {
        tracing::error!(%stream, error = %err, "failed to ensure redis consumer group");
        return;
    }
    let consumer = worker_id();
    let reclaim_idle_ms = state.config.job_reclaim_idle_ms;
    tracing::info!(worker = %consumer, %stream, %group, "redis job worker started");

    loop {
        // Recover entries left pending by crashed consumers.
        match queue
            .reclaim_stale(
                &stream,
                &group,
                &consumer,
                reclaim_idle_ms,
                CLAIM_LIMIT as usize,
            )
            .await
        {
            Ok(messages) => {
                for message in messages {
                    handle_redis_message(
                        &state,
                        &queue,
                        &stream,
                        &group,
                        &consumer,
                        definitions,
                        message,
                    )
                    .await;
                }
            }
            Err(err) => tracing::error!(error = %err, "redis reclaim failed"),
        }

        // Block briefly for newly published entries.
        match queue
            .claim(
                &stream,
                &group,
                &consumer,
                CLAIM_LIMIT as usize,
                POLL_INTERVAL.as_millis() as usize,
            )
            .await
        {
            Ok(messages) => {
                for message in messages {
                    handle_redis_message(
                        &state,
                        &queue,
                        &stream,
                        &group,
                        &consumer,
                        definitions,
                        message,
                    )
                    .await;
                }
            }
            Err(err) => {
                tracing::error!(error = %err, "redis claim failed");
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }
    }
}

/// Start the transport-appropriate worker: Redis Streams when a URL is
/// configured, otherwise the Postgres poller.
pub async fn spawn_worker_for(
    state: AppState,
    service: &'static str,
    definitions: &'static [&'static str],
) {
    if let Some(url) = state.config.redis_url.clone() {
        match Queue::connect(&url).await {
            Ok(queue) => {
                tokio::spawn(run_worker_for_redis(state, service, definitions, queue));
                return;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to connect to redis; falling back to Postgres");
            }
        }
    }
    tokio::spawn(run_worker_for(state, definitions));
}
