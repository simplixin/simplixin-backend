//! WORKER-POST: Zernio publishing, status sync, analytics and webhook delivery.
use axum::{Json, Router, routing::get};
use serde_json::{Value, json};
use simplixin::{config::Config, jobs, state::AppState};
use std::time::Duration;
use tokio::net::TcpListener;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

const DEFINITIONS: &[&str] = &[
    "publish_social_post",
    "sync_provider_status",
    "collect_analytics",
    "dispatch_webhook",
];

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "service": "worker-post"}))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    simplixin::init_crypto_provider();
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();
    let config = Config::from_env()?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .min_connections(0)
        .acquire_timeout(Duration::from_secs(30))
        .idle_timeout(Some(Duration::from_secs(300)))
        .connect(&config.database_url_pooled)
        .await?;
    let state = AppState::new(pool, config);
    jobs::spawn_worker_for(state.clone(), "worker-post", DEFINITIONS).await;
    let port: u16 = std::env::var("WORKER_POST_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8011);
    let address = format!("0.0.0.0:{port}");
    let listener = TcpListener::bind(&address).await?;
    tracing::info!(%address, "worker-post listening");
    axum::serve(listener, Router::new().route("/health", get(health))).await?;
    Ok(())
}
