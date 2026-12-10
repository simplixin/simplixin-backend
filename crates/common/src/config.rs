use std::env;

/// All runtime configuration. `Debug` is redacted so secrets never reach logs.
#[derive(Clone)]
pub struct Config {
    /// Direct (unpooled) Neon endpoint — used for migrations/admin tasks.
    pub database_url: String,
    /// Pooled Neon endpoint — used for normal application traffic.
    pub database_url_pooled: String,
    pub jwt_secret: String,
    pub jwt_ttl_seconds: i64,
    pub refresh_ttl_days: i64,
    pub app_base_url: String,
    pub port: u16,
    pub cors_origins: Vec<String>,
    pub maileroo_api_key: Option<String>,
    pub maileroo_from_address: Option<String>,
    pub maileroo_from_name: String,
    pub zernio_api_key: Option<String>,
    pub zernio_base_url: String,
    pub zernio_webhook_secret: Option<String>,
    pub r2_account_id: Option<String>,
    pub r2_access_key_id: Option<String>,
    pub r2_secret_access_key: Option<String>,
    pub r2_bucket: Option<String>,
    pub r2_public_bucket: Option<String>,
    pub r2_public_base_url: Option<String>,
    pub embedding_provider: String,
    pub embedding_model: String,
    pub embedding_dimensions: usize,
    pub embedding_base_url: String,
    pub embedding_api_key: Option<String>,
    /// Chat/completions model used by RAG answers, agents and AI MCP tools.
    pub chat_model: String,
    /// `openai` or `google` (both use OpenAI-compatible REST endpoints).
    pub chat_provider: String,
    pub chat_base_url: String,
    pub chat_api_key: Option<String>,
    /// Internal RAG service endpoint and shared secret for service-to-service calls.
    pub rag_service_url: String,
    pub rag_service_port: u16,
    pub internal_service_token: Option<String>,
    /// Redis/Upstash transport for job delivery. None => Postgres-only mode.
    pub redis_url: Option<String>,
    /// Prefix for per-service job streams (`{prefix}:{service}`).
    pub job_stream_prefix: String,
    /// Redis consumer group shared by the pilot workers.
    pub job_consumer_group: String,
    /// Reclaim pending stream entries idle longer than this (milliseconds).
    pub job_reclaim_idle_ms: usize,
    /// How often the dispatch relay scans for due jobs (milliseconds).
    pub dispatch_poll_interval_ms: u64,
    pub google_client_id: Option<String>,
    #[allow(dead_code)]
    pub google_client_secret: Option<String>,
    pub github_client_id: Option<String>,
    #[allow(dead_code)]
    pub github_client_secret: Option<String>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("database_url", &"<redacted>")
            .field("jwt_secret", &"<redacted>")
            .field("jwt_ttl_seconds", &self.jwt_ttl_seconds)
            .field("app_base_url", &self.app_base_url)
            .field("port", &self.port)
            .field("maileroo_configured", &self.maileroo_api_key.is_some())
            .field("zernio_configured", &self.zernio_api_key.is_some())
            .field("r2_configured", &self.r2_account_id.is_some())
            .field("redis_configured", &self.redis_url.is_some())
            .field("embedding_provider", &self.embedding_provider)
            .finish_non_exhaustive()
    }
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_opt(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        dotenvy::dotenv().ok();
        let database_url =
            env_opt("DATABASE_URL").ok_or_else(|| "DATABASE_URL must be set".to_string())?;
        let jwt_secret =
            env_opt("JWT_SECRET").ok_or_else(|| "JWT_SECRET must be set".to_string())?;

        let embedding_provider = env_or("EMBEDDING_PROVIDER", "openai");
        let (embedding_model_default, embedding_dimensions_default, embedding_base_default) =
            match embedding_provider.as_str() {
                "google" => (
                    "gemini-embedding-001",
                    768,
                    "https://generativelanguage.googleapis.com/v1beta/openai",
                ),
                _ => ("text-embedding-3-small", 1536, "https://api.openai.com/v1"),
            };
        let chat_provider = env::var("CHAT_PROVIDER")
            .or_else(|_| env::var("AI_PROVIDER"))
            .unwrap_or_else(|_| embedding_provider.clone());
        let (chat_model_default, chat_base_default) = match chat_provider.as_str() {
            "google" => (
                "gemini-3.8-flash",
                "https://generativelanguage.googleapis.com/v1beta/openai",
            ),
            _ => ("gpt-4o-mini", "https://api.openai.com/v1"),
        };
        let embedding_api_key = env_opt("EMBEDDING_API_KEY")
            .or_else(|| env_opt("AI_API_KEY"))
            .or_else(|| match embedding_provider.as_str() {
                "google" => env_opt("GOOGLE_API_KEY"),
                _ => env_opt("OPENAI_API_KEY"),
            });
        let chat_api_key = env_opt("CHAT_API_KEY")
            .or_else(|| env_opt("AI_API_KEY"))
            .or_else(|| match chat_provider.as_str() {
                "google" => env_opt("GOOGLE_API_KEY"),
                _ => env_opt("OPENAI_API_KEY"),
            })
            .or_else(|| embedding_api_key.clone());

        Ok(Self {
            database_url_pooled: env_opt("DATABASE_URL_POOLED")
                .unwrap_or_else(|| database_url.clone()),
            database_url,
            jwt_secret,
            jwt_ttl_seconds: env_or("JWT_TTL_SECONDS", "3600").parse().unwrap_or(3600),
            refresh_ttl_days: env_or("REFRESH_TTL_DAYS", "30").parse().unwrap_or(30),
            app_base_url: env_or("APP_BASE_URL", "0.0.0.0"),
            port: env_or("PORT", "8000").parse().unwrap_or(8000),
            cors_origins: env_or("CORS_ORIGINS", "http://localhost:3000")
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            maileroo_api_key: env_opt("MAILEROO_API_KEY"),
            maileroo_from_address: env_opt("MAILEROO_FROM_ADDRESS"),
            maileroo_from_name: env_or("MAILEROO_FROM_NAME", "Simplixin"),
            zernio_api_key: env_opt("ZERNIO_API_KEY"),
            zernio_base_url: env_or("ZERNIO_BASE_URL", "https://zernio.com/api/v1"),
            zernio_webhook_secret: env_opt("ZERNIO_WEBHOOK_SECRET"),
            r2_account_id: env_opt("R2_ACCOUNT_ID"),
            r2_access_key_id: env_opt("R2_ACCESS_KEY_ID"),
            r2_secret_access_key: env_opt("R2_SECRET_ACCESS_KEY"),
            r2_bucket: env_opt("R2_BUCKET"),
            r2_public_bucket: env_opt("R2_PUBLIC_BUCKET"),
            r2_public_base_url: env_opt("R2_PUBLIC_BASE_URL"),
            embedding_provider,
            embedding_model: env_or("EMBEDDING_MODEL", embedding_model_default),
            embedding_dimensions: env_or(
                "EMBEDDING_DIMENSIONS",
                &embedding_dimensions_default.to_string(),
            )
            .parse()
            .unwrap_or(embedding_dimensions_default),
            embedding_base_url: env_or("EMBEDDING_BASE_URL", embedding_base_default),
            embedding_api_key,
            chat_model: env_or("CHAT_MODEL", chat_model_default),
            chat_provider,
            chat_base_url: env_or("CHAT_BASE_URL", chat_base_default),
            chat_api_key,
            rag_service_url: env_or("RAG_SERVICE_URL", "http://127.0.0.1:8001"),
            rag_service_port: env_or("RAG_SERVICE_PORT", "8001").parse().unwrap_or(8001),
            internal_service_token: env_opt("INTERNAL_SERVICE_TOKEN"),
            redis_url: env_opt("REDIS_URL").or_else(|| env_opt("UPSTASH_REDIS_URL")),
            job_stream_prefix: env_or("JOB_STREAM_PREFIX", "simplixin:jobs"),
            job_consumer_group: env_or("JOB_CONSUMER_GROUP", "simplixin:workers"),
            job_reclaim_idle_ms: env_or("JOB_RECLAIM_IDLE_MS", "60000")
                .parse()
                .unwrap_or(60_000),
            dispatch_poll_interval_ms: env_or("DISPATCH_POLL_INTERVAL_MS", "2000")
                .parse()
                .unwrap_or(2_000),
            google_client_id: env_opt("GOOGLE_CLIENT_ID"),
            google_client_secret: env_opt("GOOGLE_CLIENT_SECRET"),
            github_client_id: env_opt("GITHUB_CLIENT_ID"),
            github_client_secret: env_opt("GITHUB_CLIENT_SECRET"),
        })
    }
}
