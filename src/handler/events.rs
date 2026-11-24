//! Server-Sent Events over the `public.realtime_events` outbox.
//!
//! Workspace authorization is resolved before the stream is created. The
//! stream polls the outbox on an interval using a `(created_at, id)` cursor;
//! the id component is the tie-breaker because Postgres `new_id()` uses random
//! UUID v4 values, so a bare `id > cursor` comparison would silently skip
//! newer events whose id sorts lower.

use crate::{auth::AuthUser, error::ApiResult, service::tenancy, state::AppState};
use axum::{
    extract::State,
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
};
use futures_util::stream::{Stream, unfold};
use serde_json::Value;
use sqlx::PgPool;
use std::{collections::VecDeque, time::Duration};
use time::OffsetDateTime;
use uuid::Uuid;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const BATCH_SIZE: i64 = 100;

#[derive(Debug, sqlx::FromRow)]
struct RealtimeRow {
    id: Uuid,
    event_type: String,
    entity_type: Option<String>,
    entity_id: Option<String>,
    payload: Value,
    created_at: OffsetDateTime,
}

struct StreamState {
    pool: PgPool,
    workspace_id: Uuid,
    cursor: Option<(OffsetDateTime, Uuid)>,
    pending: VecDeque<Result<Event, std::io::Error>>,
}

/// Open an authorized SSE stream for the caller's (or header-selected)
/// workspace. Invalid or unauthorized workspace selection fails here, before
/// any stream is returned to the client.
pub async fn stream(
    State(state): State<AppState>,
    user: AuthUser,
    headers: HeaderMap,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, std::io::Error>>>> {
    let requested = headers
        .get("x-simplixin-workspace")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Uuid>().ok());
    let access = tenancy::resolve(&state.pool, user.id, requested).await?;
    let workspace_id = access.workspace_id;

    // Start at the current tail: clients receive new events, not the backlog.
    let cursor: Option<(OffsetDateTime, Uuid)> = sqlx::query_as::<_, (OffsetDateTime, Uuid)>(
        "select created_at, id from public.realtime_events
          where workspace_id = $1 order by created_at desc, id desc limit 1",
    )
    .bind(workspace_id)
    .fetch_optional(&state.pool)
    .await?;

    let initial = StreamState {
        pool: state.pool.clone(),
        workspace_id,
        cursor,
        pending: VecDeque::new(),
    };

    let stream = unfold(initial, |mut state| async move {
        loop {
            if let Some(event) = state.pending.pop_front() {
                return Some((event, state));
            }
            match poll_batch(&state.pool, state.workspace_id, state.cursor).await {
                Ok(rows) if rows.is_empty() => {
                    tokio::time::sleep(POLL_INTERVAL).await;
                }
                Ok(rows) => {
                    for row in rows {
                        let RealtimeRow {
                            id,
                            event_type,
                            entity_type,
                            entity_id,
                            payload,
                            created_at,
                        } = row;
                        state.cursor = Some((created_at, id));
                        let data = event_data(payload, entity_type, entity_id);
                        let event = Event::default()
                            .id(id.to_string())
                            .event(event_type)
                            .data(data);
                        state.pending.push_back(Ok(event));
                    }
                }
                Err(err) => {
                    tracing::error!(error = %err.body.error, "realtime outbox poll failed");
                    tokio::time::sleep(POLL_INTERVAL).await;
                }
            }
        }
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn poll_batch(
    pool: &PgPool,
    workspace_id: Uuid,
    cursor: Option<(OffsetDateTime, Uuid)>,
) -> ApiResult<Vec<RealtimeRow>> {
    let (since, last_id) = match cursor {
        Some((created_at, id)) => (Some(created_at), Some(id)),
        None => (None, None),
    };
    sqlx::query_as::<_, RealtimeRow>(
        r#"select id, event_type, entity_type, entity_id, payload, created_at
             from public.realtime_events
            where workspace_id = $1
              and ($2::timestamptz is null
                   or created_at > $2
                   or (created_at = $2 and id > $3))
            order by created_at, id
            limit $4"#,
    )
    .bind(workspace_id)
    .bind(since)
    .bind(last_id)
    .bind(BATCH_SIZE)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Build the `data:` line. Only the trusted outbox columns are selected; the
/// payload is scrubbed so tokens/secrets accidentally attached by a producer
/// are never streamed to clients.
fn event_data(payload: Value, entity_type: Option<String>, entity_id: Option<String>) -> String {
    let mut safe = crate::jobs::scrub_secrets(&payload);
    if let Some(object) = safe.as_object_mut() {
        if let Some(entity_type) = entity_type {
            object
                .entry("entity_type")
                .or_insert(Value::String(entity_type));
        }
        if let Some(entity_id) = entity_id {
            object
                .entry("entity_id")
                .or_insert(Value::String(entity_id));
        }
    }
    safe.to_string()
}
