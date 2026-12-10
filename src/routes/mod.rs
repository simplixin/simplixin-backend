mod auth;
mod crud;
mod media;
mod root;
mod workspace;

use crate::handler::{
    ai, auth as auth_handler, billing, brand, events, integrations, mcp, media as media_handler,
    page, posts, webhooks, workspace as workspace_handler,
};
use crate::state::AppState;
use axum::{
    Json, Router,
    extract::{Extension, State},
    http::header,
    response::IntoResponse,
    routing::{get, post},
};
use tower_http::cors::{Any, CorsLayer};

pub fn router(state: AppState) -> Router {
    let keys = state.keys.clone();
    let cors = CorsLayer::new()
        .allow_origin(
            state
                .config
                .cors_origins
                .iter()
                .filter_map(|o| o.parse().ok())
                .collect::<Vec<_>>(),
        )
        .allow_methods(Any)
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            "x-simplixin-workspace".parse().unwrap(),
        ]);

    let api = Router::new()
        .route("/health", get(root::health))
        .route("/ready", get(root::ready))
        .route("/metrics", get(metrics_handler))
        .route("/openapi.json", get(root::openapi))
        .route("/v1/page", get(page::page))
        .nest("/v1/auth", auth::auth_routes())
        .nest("/v1/workspaces", workspace::workspace_routes())
        .route(
            "/v1/profile",
            get(auth_handler::profile_get).patch(auth_handler::profile_patch),
        )
        .route("/v1/brands", get(brand::list).post(brand::create))
        .route("/v1/brands/sync", post(brand::sync))
        .route(
            "/v1/brands/{id}",
            get(brand::get_one)
                .patch(brand::update)
                .delete(brand::delete),
        )
        .route("/v1/brands/{id}/accounts", get(brand::accounts))
        .route(
            "/v1/invitations/{token}",
            get(workspace_handler::invitation_preview),
        )
        .route(
            "/v1/invitations/{token}/accept",
            post(workspace_handler::invitation_accept),
        )
        .route(
            "/v1/invitations/{token}/decline",
            post(workspace_handler::invitation_decline),
        )
        .route("/v1/posts/{id}/publish", post(posts::publish))
        .route("/v1/posts/{id}/approve", post(posts::approve))
        .route("/v1/posts/{id}/reject", post(posts::reject))
        .route(
            "/v1/posts/{id}/schedule",
            axum::routing::patch(posts::schedule),
        )
        .route("/v1/posts/{id}/events", get(posts::events))
        .route("/v1/media/presign", post(media_handler::presign))
        .route("/v1/media/multipart", post(media_handler::multipart))
        .route(
            "/v1/media/{id}/download-url",
            get(media_handler::download_url),
        )
        .route("/v1/media/import", post(media_handler::import_media))
        .nest("/v1/media", media::media_routes())
        .route("/v1/providers", get(integrations::providers))
        .route("/v1/connections", get(integrations::connections))
        .route(
            "/v1/connections/{platform}/connect",
            post(integrations::connect),
        )
        .route(
            "/v1/connections/{id}",
            axum::routing::delete(integrations::disconnect),
        )
        .route(
            "/v1/social-accounts/{id}/{action}",
            get(integrations::provider_action),
        )
        .route("/v1/analytics/report", get(integrations::analytics_report))
        .route(
            "/v1/analytics/publications/{id}",
            get(integrations::analytics_publication),
        )
        .route("/v1/analytics/collect", post(enqueue_collector))
        .route("/v1/plans", get(billing::plans))
        .route("/v1/subscriptions", get(billing::subscriptions))
        .route(
            "/v1/subscriptions/manual",
            post(billing::manual_subscription),
        )
        .route("/v1/entitlements", get(billing::entitlements))
        .route("/v1/usage", post(billing::record_usage))
        .route("/v1/invoices", get(billing::invoices))
        .route(
            "/v1/payment-transactions",
            get(billing::payment_transactions),
        )
        .route(
            "/v1/api-keys",
            get(billing::api_keys).post(billing::create_api_key),
        )
        .route(
            "/v1/api-keys/{id}",
            axum::routing::delete(billing::delete_api_key),
        )
        .route("/v1/payments/webhook", post(webhooks::payment))
        .route("/v1/webhooks/zernio", post(webhooks::zernio))
        .route("/v1/webhooks/{id}/{action}", post(webhooks::queue_action))
        .route("/v1/events/stream", get(events::stream))
        .route("/mcp", post(mcp::mcp_post))
        .merge(ai::routes())
        .merge(crate::handler::automation::routes())
        .merge(crate::handler::rag::routes())
        .merge(crate::handler::cost::routes())
        .merge(crate::handler::workflow::routes())
        .merge(crud::crud_routes())
        .merge(frontend_aliases())
        .layer(axum::middleware::from_fn(crate::track_http_metrics))
        .layer(Extension(keys))
        .layer(cors)
        .with_state(state);

    Router::new().route("/", get(root::root)).merge(api)
}

fn frontend_aliases() -> Router<AppState> {
    use crate::handler::crud::TableConfig;
    let mut router = Router::new();
    macro_rules! alias {
        ($path:expr, $table:expr) => {
            router = router.nest($path, crud::routes(TableConfig::scoped($table)));
        };
    }
    alias!("/posts", "social_posts");
    alias!("/create/ideas", "content_ideas");
    alias!("/create/templates", "content_templates");
    router = router.nest("/media", media::media_routes());
    alias!("/channels", "social_accounts");
    router
}

async fn enqueue_collector(
    State(state): State<AppState>,
    user: crate::auth::AuthUser,
) -> crate::error::ApiResult<Json<serde_json::Value>> {
    let workspace =
        crate::service::tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let job_id = crate::jobs::enqueue(
        &state.pool,
        workspace.workspace_id,
        "collect_analytics",
        &format!(
            "analytics-collect:{}:{}",
            workspace.workspace_id,
            uuid::Uuid::new_v4()
        ),
        serde_json::json!({"workspace_id": workspace.workspace_id}),
    )
    .await?;
    Ok(Json(serde_json::json!({"queued": true, "job_id": job_id})))
}

/// Prometheus scrape endpoint for the API service.
async fn metrics_handler() -> impl IntoResponse {
    (
        [("content-type", "text/plain; version=0.0.4; charset=utf-8")],
        crate::metrics().render("api"),
    )
}
