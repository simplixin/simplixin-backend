//! API service: auth, dashboard reads, webhooks, job enqueue and dispatch.
use simplixin::{jobs, routes, service::dispatch};
use simplixin_common::{config::Config, init_telemetry, state::AppState};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_telemetry("api")?;

    let config = Config::from_env()?;

    // Migrations use the direct endpoint (session advisory lock); traffic uses
    // the pooled endpoint. The RAG service runs against the same database.
    let migration_pool = simplixin_db::connect(&config.database_url, 1).await?;
    sqlx::migrate!("./migrations").run(&migration_pool).await?;
    migration_pool.close().await;

    let pool = simplixin_db::connect(&config.database_url_pooled, 20).await?;

    let address = format!("0.0.0.0:{}", config.port);
    let listener = TcpListener::bind(&address).await?;
    let state = AppState::new(pool, config);
    // The local poller still handles definitions without a dedicated worker;
    // Redis-dispatched runs are skipped by its claim query.
    tokio::spawn(jobs::run_worker(state.clone()));
    tokio::spawn(jobs::run_publish_fallbacks(state.clone()));
    // With Redis configured, relay routed jobs to the worker services.
    // Without it, everything stays in Postgres and the local poller owns it.
    if let Some(url) = state.config.redis_url.clone() {
        match simplixin_queue::Queue::connect(&url).await {
            Ok(queue) => {
                tokio::spawn(dispatch::run_dispatcher(state.clone(), queue));
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to connect to redis; running Postgres-only");
            }
        }
    }
    tracing::info!(%address, "api server listening");
    axum::serve(listener, routes::router(state)).await?;
    Ok(())
}
