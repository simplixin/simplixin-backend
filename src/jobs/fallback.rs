//! Publish fallback worker: retries publishes deferred on a provider 429. The
//! deferred request payload lives in R2, so this worker only runs when storage
//! is configured.

use super::handlers::record_publish_result;
use super::*;
use crate::{
    provider::{PublishRequest, SocialProvider},
    state::AppState,
};

pub(crate) async fn fallback_settings(state: &AppState, provider_code: &str) -> FallbackSettings {
    let row: Option<(i32, i64)> = sqlx::query_as(
        r#"select max_fallback_attempts, rate_limit_backoff_seconds::bigint
             from public.social_provider_settings
            where provider_code = $1"#,
    )
    .bind(provider_code)
    .fetch_optional(&state.pool)
    .await
    .unwrap_or(None);
    row.map_or(
        FallbackSettings {
            max_attempts: DEFAULT_FALLBACK_ATTEMPTS,
            backoff_seconds: DEFAULT_FALLBACK_BACKOFF_SECONDS,
        },
        |(max_attempts, backoff_seconds)| FallbackSettings {
            max_attempts,
            backoff_seconds,
        },
    )
}

/// Retry provider publishes that were deferred on a 429. Only runs when R2 is
/// configured, since the deferred payload is persisted there.
pub async fn run_publish_fallbacks(state: AppState) {
    if !state.storage.configured() {
        tracing::warn!("R2 storage is not configured; publish fallback worker is disabled");
        return;
    }
    let worker = worker_id();
    tracing::info!(worker = %worker, "publish fallback worker started");
    loop {
        match claim_fallbacks(&state).await {
            Ok(fallbacks) if fallbacks.is_empty() => {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            Ok(fallbacks) => {
                for fallback in fallbacks {
                    process_fallback(&state, fallback).await;
                }
            }
            Err(err) => {
                tracing::error!(error = %err.body.error, "publish fallback claim failed");
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }
    }
}

async fn claim_fallbacks(state: &AppState) -> ApiResult<Vec<ClaimedFallback>> {
    let mut tx = state.pool.begin().await?;
    let rows = sqlx::query_as::<_, ClaimedFallback>(
        r#"
        with claimed as (
            select pf.id
              from public.publish_fallbacks pf
             where pf.status in ('queued', 'paused')
               and pf.next_attempt_at <= now()
             order by pf.next_attempt_at, pf.created_at
             limit $1
               for update skip locked
        )
        update public.publish_fallbacks pf
           set status = 'publishing',
               attempts = pf.attempts + 1
          from claimed c
         where pf.id = c.id
        returning pf.id, pf.workspace_id, pf.post_id, pf.provider_code,
                  pf.object_key, pf.bucket, pf.idempotency_key,
                  pf.request_payload, pf.attempts
        "#,
    )
    .bind(CLAIM_LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

async fn process_fallback(state: &AppState, fallback: ClaimedFallback) {
    let id = fallback.id;
    tracing::debug!(
        fallback_id = %id,
        provider_code = %fallback.provider_code,
        object_key = %fallback.object_key,
        bucket = %fallback.bucket,
        "processing publish fallback"
    );
    let settings = fallback_settings(state, &fallback.provider_code).await;
    let result = retry_fallback(state, &fallback, settings).await;
    match result {
        Ok(external_id) => {
            if let Err(err) = sqlx::query(
                r#"update public.publish_fallbacks
                      set status = 'published',
                          published_external_id = $2,
                          last_error = null,
                          retry_after_seconds = null
                    where id = $1"#,
            )
            .bind(id)
            .bind(external_id)
            .execute(&state.pool)
            .await
            {
                tracing::error!(fallback_id = %id, error = %err, "failed to publish fallback outcome");
            }
        }
        Err(err) => {
            let error = error_value(&err);
            if fallback.attempts >= settings.max_attempts {
                if let Err(err) = sqlx::query(
                    "update public.publish_fallbacks set status = 'dead_letter', last_error = $2 where id = $1",
                )
                .bind(id)
                .bind(error)
                .execute(&state.pool)
                .await
                {
                    tracing::error!(fallback_id = %id, error = %err, "failed to dead-letter fallback");
                }
                tracing::warn!(fallback_id = %id, error = %err.body.error, "publish fallback dead-lettered");
            } else {
                let delay = err
                    .body
                    .details
                    .as_ref()
                    .and_then(|details| details.get("retry_after_seconds"))
                    .and_then(Value::as_i64)
                    .unwrap_or_else(|| {
                        compute_backoff(
                            fallback.attempts,
                            settings.backoff_seconds,
                            MAX_FALLBACK_BACKOFF_SECONDS,
                        )
                    })
                    .clamp(30, MAX_FALLBACK_BACKOFF_SECONDS);
                if let Err(err) = sqlx::query(
                    r#"update public.publish_fallbacks
                          set status = 'queued',
                              next_attempt_at = now() + ($2 || ' seconds')::interval,
                              retry_after_seconds = $2,
                              last_error = $3
                        where id = $1"#,
                )
                .bind(id)
                .bind(delay)
                .bind(error)
                .execute(&state.pool)
                .await
                {
                    tracing::error!(fallback_id = %id, error = %err, "failed to requeue fallback");
                }
            }
        }
    }
}

/// Returns the provider's external post id on success so the caller can store
/// it without making a second provider call.
async fn retry_fallback(
    state: &AppState,
    fallback: &ClaimedFallback,
    settings: FallbackSettings,
) -> ApiResult<Option<String>> {
    let mut request: PublishRequest = serde_json::from_value(fallback.request_payload.clone())
        .map_err(|err| ApiError::bad_request(format!("Invalid fallback request payload: {err}")))?;
    // The ledger is authoritative for both the key and the tenant.
    request.idempotency_key = fallback.idempotency_key.clone();
    request.workspace_id = fallback.workspace_id;
    let body = serde_json::from_value::<Map<String, Value>>(fallback.request_payload.clone())
        .unwrap_or_default();
    let ctx = provider_context(fallback.workspace_id, &body);
    let provider = state.providers.get(&fallback.provider_code)?;

    match SocialProvider::publish(provider, &ctx, &request).await {
        Ok(result) if is_rate_limit_deferral(&result) => {
            let retry_after = result
                .provider_metadata
                .get("retry_after_seconds")
                .and_then(Value::as_u64)
                .map(|seconds| seconds as i64)
                .unwrap_or(settings.backoff_seconds)
                .clamp(30, MAX_FALLBACK_BACKOFF_SECONDS);
            Err(
                ApiError::rate_limited("Provider rate limited the fallback publish")
                    .with_details(json!({"retry_after_seconds": retry_after})),
            )
        }
        Ok(result) => {
            record_publish_result(state, fallback.workspace_id, fallback.post_id, &result).await?;
            Ok(Some(result.external_post_id))
        }
        Err(err) => Err(err),
    }
}
