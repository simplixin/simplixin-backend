//! Shared contracts for every Simplixin service: configuration, errors,
//! authentication, providers, storage, email, AI clients, application state,
//! tracing and metrics. The root crate re-exports these modules so existing
//! paths (`crate::config`, `crate::error`) keep working.

pub mod ai;
pub mod auth;
pub mod config;
pub mod email;
pub mod error;
pub mod metrics;
pub mod provider;
pub mod state;
pub mod storage;
pub mod telemetry;

/// Pin rustls's process-wide crypto provider. Several dependencies pull in
/// both `ring` and `aws-lc-rs`, so rustls cannot auto-select one and panics on
/// the first TLS connection. Idempotent: later calls are harmless.
pub fn init_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

pub use metrics::{metrics, track_http_metrics};
pub use telemetry::{emit_trace, init_telemetry};
