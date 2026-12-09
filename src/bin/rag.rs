//! Knowledge/RAG microservice.
//!
//! Owns PDF ingestion, chunking, embedding and grounded question answering.
//! Exposes an internal HTTP API to the main API service and runs its own
//! durable embedding worker so CPU-heavy work is isolated from request handling.

use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use simplixin::{
    config::Config,
    error::ApiError,
    jobs,
    service::entitlement,
    service::rag_core::{AskRequest, PdfIngestRequest, ask_question, ingest_pdf},
    state::AppState,
};
use std::{sync::Arc, time::Duration};
use tokio::net::TcpListener;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Clone)]
struct RagState {
    app: Arc<AppState>,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IngestEnvelope {
    workspace_id: String,
    user_id: String,
    #[serde(flatten)]
    payload: PdfIngestRequest,
}

#[derive(Debug, Deserialize)]
struct AskEnvelope {
    workspace_id: String,
    user_id: String,
    #[serde(flatten)]
    payload: AskRequest,
}

fn parse_uuid(raw: &str) -> Result<uuid::Uuid, ApiError> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("invalid workspace_id or user_id"))
}

fn authorized(state: &RagState, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = state
        .token
        .as_ref()
        .ok_or_else(|| ApiError::unavailable("INTERNAL_SERVICE_TOKEN is not configured"))?;
    let provided = headers
        .get("x-internal-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if provided != expected {
        return Err(ApiError::unauthorized("invalid internal service token"));
    }
    Ok(())
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "service": "rag"}))
}

async fn ingest(
    State(state): State<RagState>,
    headers: HeaderMap,
    Json(envelope): Json<IngestEnvelope>,
) -> Result<Json<Value>, ApiError> {
    authorized(&state, &headers)?;
    let workspace_id = parse_uuid(&envelope.workspace_id)?;
    let user_id = parse_uuid(&envelope.user_id)?;
    entitlement::require(&state.app.pool, user_id, workspace_id, "ai_assistant").await?;
    Ok(Json(
        ingest_pdf(&state.app, user_id, workspace_id, envelope.payload).await?,
    ))
}

async fn ask_handler(
    State(state): State<RagState>,
    headers: HeaderMap,
    Json(envelope): Json<AskEnvelope>,
) -> Result<Json<Value>, ApiError> {
    authorized(&state, &headers)?;
    let workspace_id = parse_uuid(&envelope.workspace_id)?;
    let user_id = parse_uuid(&envelope.user_id)?;
    entitlement::require(&state.app.pool, user_id, workspace_id, "ai_assistant").await?;
    Ok(Json(
        ask_question(&state.app, user_id, workspace_id, envelope.payload).await?,
    ))
}

async fn embedding_worker(app: Arc<AppState>) {
    loop {
        match jobs::rag::process_pdf_embeddings(&app).await {
            Ok(count) if count > 0 => tracing::info!(count, "rag embeddings processed"),
            Ok(_) => {}
            Err(error) => tracing::warn!(error = %error.body.error, "rag embedding worker failed"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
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
    let app = Arc::new(AppState::new(pool, config.clone()));
    let state = RagState {
        app: app.clone(),
        token: config.internal_service_token.clone(),
    };

    let router = Router::new()
        .route("/health", get(health))
        .route("/internal/knowledge/ingest", post(ingest))
        .route("/internal/knowledge/ask", post(ask_handler))
        .with_state(state)
        .layer(tower_http::cors::CorsLayer::new().allow_origin(tower_http::cors::Any));

    tokio::spawn(embedding_worker(app));
    let address = format!("0.0.0.0:{}", config.rag_service_port);
    let listener = TcpListener::bind(&address).await?;
    tracing::info!(%address, "rag service listening");
    axum::serve(listener, router).await?;
    Ok(())
}
