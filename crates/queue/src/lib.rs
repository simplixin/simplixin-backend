//! Redis-backed job envelopes shared by the pilot services.
//! Upstash credentials are supplied via `REDIS_URL` / `UPSTASH_REDIS_URL`.

use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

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

    pub fn key(&self) -> String {
        format!("simplixin:job:{}", self.id)
    }
}

#[derive(Clone)]
pub struct Queue {
    manager: redis::aio::ConnectionManager,
}

impl Queue {
    pub async fn connect(url: &str) -> Result<Self, redis::RedisError> {
        let client = redis::Client::open(url)?;
        let manager = redis::aio::ConnectionManager::new(client).await?;
        Ok(Self { manager })
    }

    pub async fn push(&self, job: &JobEnvelope) -> Result<(), QueueError> {
        let mut conn = self.manager.clone();
        let key = job.key();
        let encoded = serde_json::to_string(job)?;
        let _: () = conn.hset("simplixin:jobs", &key, &encoded).await?;
        let _: () = conn.lpush(&job.queue, &key).await?;
        Ok(())
    }

    /// Blocking pop from a queue; returns the stored job envelope.
    pub async fn pop(
        &self,
        queue: &str,
        timeout_seconds: u64,
    ) -> Result<Option<JobEnvelope>, QueueError> {
        let mut conn = self.manager.clone();
        let result: Option<(String, String)> = conn.brpop(queue, timeout_seconds as f64).await?;
        let Some((_, key)) = result else {
            return Ok(None);
        };
        let encoded: Option<String> = conn.hget("simplixin:jobs", key).await?;
        match encoded {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }
}

#[derive(Debug)]
pub enum QueueError {
    Redis(redis::RedisError),
    Json(serde_json::Error),
}

impl From<redis::RedisError> for QueueError {
    fn from(error: redis::RedisError) -> Self {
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
        }
    }
}

impl std::error::Error for QueueError {}
