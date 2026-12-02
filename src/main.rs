mod ai;
mod auth;
mod config;
mod email;
mod error;
mod handler;
mod jobs;
mod mcp;
mod openapi;
mod provider;
mod service;
mod state;
mod storage;
mod routes;

use config::Config;
use state::AppState;
use tokio::net::TcpListener;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = Config::from_env()?;

    // Neon migrations must use the DIRECT endpoint: PgBouncer transaction mode
    // does not support session-level SET or the advisory lock sqlx uses here.
    let migration_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&config.database_url)
        .await?;
    sqlx::migrate!("./migrations").run(&migration_pool).await?;
    migration_pool.close().await;

    // Normal traffic uses the pooled endpoint where available.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(20)
        .min_connections(0)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .idle_timeout(Some(std::time::Duration::from_secs(300)))
        .max_lifetime(Some(std::time::Duration::from_secs(1800)))
        .connect(&config.database_url_pooled)
        .await?;

    // APP_BASE_URL is for links/redirects, not for binding the socket.
    let address = format!("0.0.0.0:{}", config.port);
    let listener = TcpListener::bind(&address).await?;
    let state = AppState::new(pool, config);
    tokio::spawn(jobs::run_worker(state.clone()));
    tokio::spawn(jobs::run_publish_fallbacks(state.clone()));
    tracing::info!(%address, "server listening");
    axum::serve(listener, routes::router(state)).await?;
    Ok(())
}
