//! Redis Streams transport for durable jobs.
//! Postgres remains the source of truth (status, retries, dead letters,
//! idempotency, tenancy); Redis only carries delivery.
//!
//! Upstash credentials are supplied via `REDIS_URL` / `UPSTASH_REDIS_URL`.

use redis::streams::{StreamAutoClaimOptions, StreamReadOptions};
use redis::{AsyncCommands, RedisError, Value as RedisValue};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

pub const DEFAULT_STREAM: &str = "simplixin:jobs:stream";
pub const DEFAULT_GROUP: &str = "simplixin:workers";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobEnvelope {
    pub id: Uuid,
    pub queue: String,
    pub definition: String,
    pub workspace_id: Option<Uuid>,
    pub idempotency_key: String,
    pub payload: serde_json::Value,
    pub attempts: u32,
    pub run_after: OffsetDateTime,
    pub created_at: OffsetDateTime,
}

impl JobEnvelope {
    pub fn new(
        queue: impl Into<String>,
        definition: impl Into<String>,
        workspace_id: Option<Uuid>,
        idempotency_key: impl Into<String>,
        payload: serde_json::Value,
    ) -> Self {
        let now = OffsetDateTime::now_utc();
        Self {
            id: Uuid::new_v4(),
            queue: queue.into(),
            definition: definition.into(),
            workspace_id,
            idempotency_key: idempotency_key.into(),
            payload,
            attempts: 0,
            run_after: now,
            created_at: now,
        }
    }
}

/// A claimed stream entry. `stream_id` is required for XACK.
#[derive(Debug, Clone)]
pub struct ClaimedMessage {
    pub stream_id: String,
    pub job_id: Uuid,
}

#[derive(Clone)]
pub struct Queue {
    manager: redis::aio::ConnectionManager,
}

impl Queue {
    pub async fn connect(url: &str) -> Result<Self, RedisError> {
        let client = redis::Client::open(url)?;
        let manager = redis::aio::ConnectionManager::new(client).await?;
        Ok(Self { manager })
    }

    /// Create the consumer group and stream if needed. BUSYGROUP is harmless.
    pub async fn ensure_group(&self, stream: &str, group: &str) -> Result<(), QueueError> {
        let mut conn = self.manager.clone();
        let result: Result<(), RedisError> = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg(stream)
            .arg(group)
            .arg("0")
            .arg("MKSTREAM")
            .query_async(&mut conn)
            .await;
        match result {
            Ok(()) => Ok(()),
            Err(error) if error.to_string().contains("BUSYGROUP") => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Publish only the job id. Postgres holds the full job state.
    pub async fn publish(
        &self,
        stream: &str,
        job_id: Uuid,
        definition: &str,
    ) -> Result<String, QueueError> {
        let mut conn = self.manager.clone();
        let id: Option<String> = conn
            .xadd(
                stream,
                "*",
                &[
                    ("job_id", job_id.to_string()),
                    ("definition", definition.to_string()),
                ],
            )
            .await?;
        id.ok_or_else(|| QueueError::Message("XADD returned no id".into()))
    }

    /// Block for new entries assigned to this consumer (never-delivered `>`).
    pub async fn claim(
        &self,
        stream: &str,
        group: &str,
        consumer: &str,
        count: usize,
        block_ms: usize,
    ) -> Result<Vec<ClaimedMessage>, QueueError> {
        let mut conn = self.manager.clone();
        let options = StreamReadOptions::default()
            .group(group, consumer)
            .count(count)
            .block(block_ms);
        let reply: Option<redis::streams::StreamReadReply> =
            conn.xread_options(&[stream], &[">"], &options).await?;
        Ok(reply
            .into_iter()
            .flat_map(|reply| reply.keys)
            .flat_map(|key| key.ids)
            .filter_map(|id| {
                let raw = id.map.get("job_id")?;
                let job_id = redis_string(raw)?;
                Uuid::parse_str(&job_id).ok().map(|job_id| ClaimedMessage {
                    stream_id: id.id,
                    job_id,
                })
            })
            .collect())
    }

    /// Recover entries that a crashed consumer left pending.
    pub async fn reclaim_stale(
        &self,
        stream: &str,
        group: &str,
        consumer: &str,
        min_idle_ms: usize,
        count: usize,
    ) -> Result<Vec<ClaimedMessage>, QueueError> {
        let mut conn = self.manager.clone();
        let options = StreamAutoClaimOptions::default().count(count);
        let reply: redis::streams::StreamAutoClaimReply = conn
            .xautoclaim_options(stream, group, consumer, min_idle_ms, "0-0", options)
            .await?;
        Ok(reply
            .claimed
            .into_iter()
            .filter_map(|id| {
                let raw = id.map.get("job_id")?;
                let job_id = redis_string(raw)?;
                Uuid::parse_str(&job_id).ok().map(|job_id| ClaimedMessage {
                    stream_id: id.id,
                    job_id,
                })
            })
            .collect())
    }

    pub async fn ack(&self, stream: &str, group: &str, stream_id: &str) -> Result<(), QueueError> {
        let mut conn = self.manager.clone();
        let acked: i64 = conn.xack(stream, group, &[stream_id]).await?;
        if acked == 0 {
            return Err(QueueError::Message(format!("XACK failed for {stream_id}")));
        }
        Ok(())
    }
}

fn redis_string(value: &RedisValue) -> Option<String> {
    match value {
        RedisValue::SimpleString(text) => Some(text.clone()),
        RedisValue::BulkString(bytes) => String::from_utf8(bytes.clone()).ok(),
        _ => None,
    }
}

#[derive(Debug)]
pub enum QueueError {
    Redis(RedisError),
    Json(serde_json::Error),
    Message(String),
}

impl From<RedisError> for QueueError {
    fn from(error: RedisError) -> Self {
        Self::Redis(error)
    }
}

impl From<serde_json::Error> for QueueError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl std::fmt::Display for QueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Redis(error) => write!(f, "redis error: {error}"),
            Self::Json(error) => write!(f, "job json error: {error}"),
            Self::Message(message) => write!(f, "queue error: {message}"),
        }
    }
}

impl std::error::Error for QueueError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_roundtrips() {
        let job = JobEnvelope::new(
            "dm",
            "process_automation_event",
            None,
            "key",
            serde_json::json!({"x": 1}),
        );
        let encoded = serde_json::to_string(&job).unwrap();
        let decoded: JobEnvelope = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.idempotency_key, "key");
        assert_eq!(decoded.definition, "process_automation_event");
    }
}
