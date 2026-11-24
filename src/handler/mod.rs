pub mod ai;
pub mod auth;
pub mod billing;
pub mod brand;
pub mod crud;
pub mod events;
pub mod integrations;
pub mod mcp;
pub mod media;
pub mod page;
pub mod posts;
pub mod webhooks;
pub mod workspace;

use crate::state::AppState;
use axum::{
    Json, Router,
    extract::{Extension, State},
    http::{StatusCode, header},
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
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/openapi.json", get(openapi))
        .route("/v1/page", get(page::page))
        .nest("/v1/auth", auth_routes())
        .nest("/v1/workspaces", workspace_routes())
        .route(
            "/v1/profile",
            get(auth::profile_get).patch(auth::profile_patch),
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
            get(workspace::invitation_preview),
        )
        .route(
            "/v1/invitations/{token}/accept",
            post(workspace::invitation_accept),
        )
        .route(
            "/v1/invitations/{token}/decline",
            post(workspace::invitation_decline),
        )
        .route("/v1/posts/{id}/publish", post(posts::publish))
        .route("/v1/posts/{id}/approve", post(posts::approve))
        .route("/v1/posts/{id}/reject", post(posts::reject))
        .route(
            "/v1/posts/{id}/schedule",
            axum::routing::patch(posts::schedule),
        )
        .route("/v1/posts/{id}/events", get(posts::events))
        .route("/v1/media/presign", post(media::presign))
        .route("/v1/media/multipart", post(media::multipart))
        .route("/v1/media/{id}/download-url", get(media::download_url))
        .route("/v1/media/import", post(media::import_media))
        .nest("/v1/media", media_routes())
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
        .merge(crud_routes())
        .merge(frontend_aliases())
        .layer(axum::extract::Extension(keys))
        .layer(cors)
        .with_state(state);

    Router::new().route("/", get(root)).merge(api)
}

fn auth_routes() -> Router<AppState> {
    use auth::*;
    Router::new()
        .route("/register", post(register))
        .route("/login", post(login))
        .route("/refresh", post(refresh))
        .route("/logout", post(logout))
        .route("/me", get(me))
        .route("/verify-email", post(verify_email))
        .route("/resend-verification", post(resend_verification))
        .route("/forgot-password", post(forgot_password))
        .route("/reset-password", post(reset_password))
        .route("/oauth/{provider}", get(oauth_redirect))
        .route("/oauth/{provider}/callback", get(oauth_callback))
}

fn workspace_routes() -> Router<AppState> {
    use workspace::*;
    Router::new()
        .route("/", axum::routing::get(list).post(create))
        .route(
            "/{id}",
            axum::routing::get(get).patch(update).delete(delete),
        )
        .route("/{id}/members", axum::routing::get(members))
        .route(
            "/{id}/members/{user}",
            axum::routing::patch(patch_member).delete(remove_member),
        )
        .route("/{id}/invites", post(invite))
        .route(
            "/{id}/invites/{invite}",
            axum::routing::delete(cancel_invite),
        )
        .route("/{id}/subscription", axum::routing::get(subscription))
}

fn media_routes() -> Router<AppState> {
    Router::new()
        .route("/", get(crud::list).post(crud::create))
        .route(
            "/{id}",
            get(crud::get_one)
                .patch(crud::update)
                .delete(media::delete_asset),
        )
        .layer(Extension(crud::TableConfig::scoped("media_assets")))
}

fn crud_routes() -> Router<AppState> {
    use crud::TableConfig;
    let mut router = Router::new();
    macro_rules! crud {
        ($path:expr, $table:expr) => {
            router = router.nest($path, crud::routes(TableConfig::scoped($table)));
        };
    }
    crud!("/v1/posts", "social_posts");
    crud!("/v1/social-accounts", "social_accounts");
    crud!("/v1/ideas", "content_ideas");
    crud!("/v1/idea-stages", "idea_stages");
    crud!("/v1/labels", "labels");
    crud!("/v1/signatures", "signatures");
    crud!("/v1/templates", "content_templates");
    crud!("/v1/feeds", "rss_feeds");
    crud!("/v1/feed-collections", "rss_collections");
    crud!("/v1/feed-items", "rss_feed_items");
    crud!("/v1/repurposes", "repurposing_workflows");
    crud!("/v1/inbox/conversations", "inbox_conversations");
    crud!("/v1/inbox/messages", "inbox_messages");
    crud!("/v1/ads/campaigns", "ad_campaigns");
    crud!("/v1/webhooks", "webhooks");
    crud!("/v1/webhook-logs", "webhook_deliveries");
    crud!("/v1/jobs", "job_runs");
    router
}

/// Unprefixed aliases used by the existing frontend's `supabaseRequest` shim.
fn frontend_aliases() -> Router<AppState> {
    use crud::TableConfig;
    let mut router = Router::new();
    macro_rules! alias {
        ($path:expr, $table:expr) => {
            router = router.nest($path, crud::routes(TableConfig::scoped($table)));
        };
    }
    alias!("/posts", "social_posts");
    alias!("/create/ideas", "content_ideas");
    alias!("/create/templates", "content_templates");
    alias!("/create/feeds", "rss_feeds");
    alias!("/repurposes", "repurposing_workflows");
    router = router.nest("/media", media_routes());
    alias!("/channels", "social_accounts");
    router
}

pub async fn root() -> &'static str {
    "welcome to simplixin backend api"
}

pub async fn health() -> impl IntoResponse {
    (StatusCode::OK, Json(serde_json::json!({"status": "ok"})))
}

pub async fn ready(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query_scalar::<_, i32>("select 1")
        .fetch_one(&state.pool)
        .await
    {
        Ok(_) => (StatusCode::OK, Json(serde_json::json!({"status": "ready"}))),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "not_ready"})),
        ),
    }
}

pub async fn openapi() -> Json<serde_json::Value> {
    Json(crate::openapi::document())
}

pub async fn oauth_callback() -> StatusCode {
    StatusCode::NOT_IMPLEMENTED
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
