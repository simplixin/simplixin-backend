//! WORKER-POST: Zernio publishing, status sync, analytics and webhook delivery.
use axum::{Json, Router, response::IntoResponse, routing::get};
use serde_json::{Value, json};
use simplixin::jobs;
use simplixin_common::{
    config::Config, init_telemetry, metrics, state::AppState, track_http_metrics,
};
use tokio::net::TcpListener;

const DEFINITIONS: &[&str] = &[
    "publish_social_post",
    "sync_provider_status",
    "collect_analytics",
    "dispatch_webhook",
];

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "service": "worker-post"}))
}

async fn prometheus() -> impl IntoResponse {
    (
        [("content-type", "text/plain; version=0.0.4; charset=utf-8")],
        metrics().render("worker-post"),
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    simplixin::init_crypto_provider();
    init_telemetry("worker-post")?;
    let config = Config::from_env()?;
    let pool = simplixin_db::connect(&config.database_url_pooled, 10).await?;
    let state = AppState::new(pool, config);
    jobs::spawn_worker_for(state.clone(), "worker-post", DEFINITIONS).await;
    let port: u16 = std::env::var("WORKER_POST_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8011);
    let address = format!("0.0.0.0:{port}");
    let listener = TcpListener::bind(&address).await?;
    tracing::info!(%address, "worker-post listening");
    let router = Router::new()
        .route("/health", get(health))
        .route("/metrics", get(prometheus))
        .layer(axum::middleware::from_fn(track_http_metrics));
    axum::serve(listener, router).await?;
    Ok(())
}
