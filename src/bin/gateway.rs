//! GATEWAY: inference prompt builder and chat completion caller.
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use simplixin::{ai::rag::chat_completion, config::Config, error::ApiError, state::AppState};
use std::time::Duration;
use tokio::net::TcpListener;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Clone)]
struct GatewayState {
    app: AppState,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct InferRequest {
    prompt: String,
    #[serde(default)]
    system: Option<String>,
    #[serde(default)]
    context: Vec<String>,
}

fn authorized(state: &GatewayState, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = state
        .token
        .as_ref()
        .ok_or_else(|| ApiError::unavailable("INTERNAL_SERVICE_TOKEN is not configured"))?;
    let provided = headers
        .get("x-internal-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if provided != expected {
        return Err(ApiError::unauthorized("invalid internal service token"));
    }
    Ok(())
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "service": "gateway"}))
}

async fn infer(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<InferRequest>,
) -> Result<Json<Value>, ApiError> {
    authorized(&state, &headers)?;
    if body.prompt.trim().is_empty() {
        return Err(ApiError::validation("prompt is required"));
    }
    let context = if body.context.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nContext:\n{}",
            body.context
                .iter()
                .enumerate()
                .map(|(i, item)| format!("[{}] {}", i + 1, item))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let system = body.system.unwrap_or_else(|| {
        "You are a concise social media assistant. Use supplied context when present.".to_string()
    });
    let (answer, usage) =
        chat_completion(&state.app, &system, &format!("{}{}", body.prompt, context)).await?;
    Ok(Json(json!({
        "answer": answer,
        "usage": usage,
        "provider": state.app.config.chat_provider,
        "model": state.app.config.chat_model,
    })))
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
        .max_connections(5)
        .min_connections(0)
        .acquire_timeout(Duration::from_secs(30))
        .connect(&config.database_url_pooled)
        .await?;
    let app = AppState::new(pool, config.clone());
    let state = GatewayState {
        app,
        token: config.internal_service_token.clone(),
    };
    let router = Router::new()
        .route("/health", get(health))
        .route("/v1/infer", post(infer))
        .with_state(state);
    let port: u16 = std::env::var("GATEWAY_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8012);
    let address = format!("0.0.0.0:{port}");
    let listener = TcpListener::bind(&address).await?;
    tracing::info!(%address, "gateway listening");
    axum::serve(listener, router).await?;
    Ok(())
}
