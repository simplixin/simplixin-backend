//! Database access and service-layer queries shared by the API and workers.
//! Common contracts are re-exported so service modules keep their existing
//! `crate::error`, `crate::state` and `crate::ai` paths.

pub mod jobs;
pub mod service;

pub use simplixin_common::{
    ai, auth, config, email, error, metrics, provider, state, storage, telemetry,
};

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

/// Build the pooled connection used by all services. Migrations run through a
/// separate single-connection pool on the direct (unpooled) endpoint.
pub async fn connect(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .min_connections(0)
        .acquire_timeout(Duration::from_secs(30))
        .idle_timeout(Some(Duration::from_secs(300)))
        .max_lifetime(Some(Duration::from_secs(1800)))
        .connect(url)
        .await
}
