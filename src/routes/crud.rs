use crate::handler::crud::{
    list, create, get_one, update, delete,
    TableConfig,
};
use crate::state::AppState;
use axum::{
    Router,
    extract::Extension,
    routing::get
};

pub fn routes(config: TableConfig) -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route("/{id}", get(get_one).patch(update).delete(delete))
        .layer(Extension(config))
}

pub fn crud_routes() -> Router<AppState> {
    use TableConfig;
    let mut router = Router::new();
    macro_rules! crud {
        ($path:expr, $table:expr) => {
            router = router.nest($path, routes(TableConfig::scoped($table)));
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