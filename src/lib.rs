//! Shared library for the Simplixin API and the extracted RAG service.
pub mod ai;
pub mod auth;
pub mod config;
pub mod email;
pub mod error;
pub mod handler;
pub mod jobs;
pub mod mcp;
pub mod openapi;
pub mod provider;
pub mod routes;
pub mod service;
pub mod state;
pub mod storage;

/// Pin rustls's process-wide crypto provider. Several dependencies pull in
/// both `ring` and `aws-lc-rs`, so rustls cannot auto-select one and panics on
/// the first TLS connection. Idempotent: later calls are harmless.
pub fn init_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}
