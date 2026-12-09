//! Main API / gateway server.
use simplixin::{config::Config, jobs, routes, service::dispatch, state::AppState};
use tokio::net::TcpListener;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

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

    // Migrations use the direct endpoint (session advisory lock); traffic uses
    // the pooled endpoint. The RAG service runs against the same database.
    let migration_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&config.database_url)
        .await?;
    sqlx::migrate!("./migrations").run(&migration_pool).await?;
    migration_pool.close().await;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(20)
        .min_connections(0)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .idle_timeout(Some(std::time::Duration::from_secs(300)))
        .max_lifetime(Some(std::time::Duration::from_secs(1800)))
        .connect(&config.database_url_pooled)
        .await?;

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
