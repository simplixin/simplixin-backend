//! GATEWAY: inference prompt builder and chat completion caller.
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use simplixin::ai::rag::chat_completion;
use simplixin_common::{
    config::Config, error::ApiError, init_telemetry, metrics, state::AppState, track_http_metrics,
};
use tokio::net::TcpListener;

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

async fn prometheus() -> impl IntoResponse {
    (
        [("content-type", "text/plain; version=0.0.4; charset=utf-8")],
        metrics().render("gateway"),
    )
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
    init_telemetry("gateway")?;
    let config = Config::from_env()?;
    let pool = simplixin_db::connect(&config.database_url_pooled, 5).await?;
    let app = AppState::new(pool, config.clone());
    let state = GatewayState {
        app,
        token: config.internal_service_token.clone(),
    };
    let router = Router::new()
        .route("/health", get(health))
        .route("/metrics", get(prometheus))
        .route("/v1/infer", post(infer))
        .layer(axum::middleware::from_fn(track_http_metrics))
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
