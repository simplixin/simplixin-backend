use crate::{
    auth::jwt::JwtKeys, config::Config, email::EmailClient, provider::ProviderRegistry,
    storage::R2Client,
};
use sqlx::PgPool;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub keys: Arc<JwtKeys>,
    pub http: reqwest::Client,
    pub email: Arc<EmailClient>,
    pub storage: Arc<R2Client>,
    pub providers: Arc<ProviderRegistry>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> Self {
        let keys = Arc::new(JwtKeys::new(&config.jwt_secret, config.jwt_ttl_seconds));
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("failed to build HTTP client");
        let email = Arc::new(EmailClient::new(&config, http.clone()));
        let storage = Arc::new(R2Client::new(&config, http.clone()));
        let providers = Arc::new(ProviderRegistry::new(&config, http.clone()));
        Self {
            pool,
            config: Arc::new(config),
            keys,
            http,
            email,
            storage,
            providers,
        }
    }
}
