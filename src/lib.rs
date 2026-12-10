//! Shared library for the Simplixin API and the extracted service binaries.
//!
//! Cross-service contracts live in `simplixin-common`; SQL queries and the
//! service layer live in `simplixin-db`. They are re-exported here so the
//! HTTP handlers, job executor, MCP catalog and routes keep their original
//! `crate::config` / `crate::service` paths.

pub use simplixin_common::{
    ai, auth, config, email, error, metrics, provider, state, storage, telemetry,
};
pub use simplixin_db::service;

pub mod handler;
pub mod jobs;
pub mod mcp;
pub mod openapi;
pub mod routes;

pub use simplixin_common::{init_crypto_provider, init_telemetry, track_http_metrics};
