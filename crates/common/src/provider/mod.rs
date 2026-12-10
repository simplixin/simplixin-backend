//! Provider-independent social integration boundary. Zernio is an implementation.
#[allow(dead_code)]
pub mod http_zernio;
// pub mod zernio;

use crate::{
    config::Config,
    error::{ApiError, ApiResult},
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCapability {
    pub platform: String,
    pub capability: String,
    pub supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[allow(dead_code)]
/// A provider-side profile: a named collection of social accounts.
/// In Simplixin this maps 1:1 to a brand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub external_id: Option<String>,
    pub account_count: usize,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectedAccount {
    pub id: String,
    pub provider: String,
    pub platform: String,
    pub external_id: Option<String>,
    pub username: Option<String>,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub status: String,
    pub enabled: Option<bool>,
    pub capabilities: Vec<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishDestination {
    pub account_id: String,
    /// Platform slug required by the Zernio SDK's create_post request.
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishRequest {
    #[serde(default)]
    pub post_id: Option<Uuid>,
    pub workspace_id: Uuid,
    pub content: String,
    pub destinations: Vec<PublishDestination>,
    #[serde(default)]
    pub media_urls: Vec<String>,
    #[serde(default)]
    pub scheduled_at: Option<String>,
    pub idempotency_key: String,
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishResult {
    pub external_post_id: String,
    pub status: String,
    pub url: Option<String>,
    pub scheduled_at: Option<String>,
    pub provider_metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedWebhookEvent {
    pub provider: String,
    pub event_id: String,
    pub event_type: String,
    pub workspace_id: Option<Uuid>,
    pub occurred_at: Option<String>,
    pub payload: Value,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ProviderContext {
    pub provider_code_override: Option<String>,
    pub workspace_id: Uuid,
    pub profile_id: Option<String>,
    pub access_token: Option<String>,
}

#[async_trait]
pub trait SocialProvider: Send + Sync {
    fn code(&self) -> &str;
    fn display_name(&self) -> &str;
    async fn capabilities(&self) -> Vec<ProviderCapability>;
    async fn list_profiles(&self, ctx: &ProviderContext) -> ApiResult<Vec<ProviderProfile>>;
    #[allow(dead_code)]
    async fn list_accounts(&self, ctx: &ProviderContext) -> ApiResult<Vec<ConnectedAccount>>;
    async fn get_connect_url(
        &self,
        ctx: &ProviderContext,
        platform: &str,
        redirect_url: &str,
    ) -> ApiResult<String>;
    async fn publish(
        &self,
        ctx: &ProviderContext,
        request: &PublishRequest,
    ) -> ApiResult<PublishResult>;
    async fn list_posts(
        &self,
        ctx: &ProviderContext,
        from: Option<&str>,
        to: Option<&str>,
    ) -> ApiResult<Vec<Value>>;
    #[allow(dead_code)]
    async fn get_analytics(&self, ctx: &ProviderContext, query: &Value) -> ApiResult<Value>;

    /// Send a private reply to an individual comment (comment-to-DM).
    /// Create a provider-side profile for a brand. Onboarding schedules this
    /// as a durable job so provider limits never block signup.
    #[allow(dead_code)]
    async fn create_profile(
        &self,
        ctx: &ProviderContext,
        name: &str,
        external_id: &str,
        idempotency_key: &str,
    ) -> ApiResult<Value>;

    #[allow(dead_code)]
    async fn send_private_reply(
        &self,
        ctx: &ProviderContext,
        post_id: &str,
        comment_id: &str,
        text: &str,
        link: Option<&str>,
    ) -> ApiResult<Value>;

    /// Reply publicly to a comment on a post (keyword-triggered reply).
    #[allow(dead_code)]
    async fn reply_to_comment(
        &self,
        ctx: &ProviderContext,
        post_id: &str,
        text: &str,
    ) -> ApiResult<Value>;

    /// Send a message into an existing inbox conversation (DM keyword flow).
    #[allow(dead_code)]
    async fn send_inbox_message(
        &self,
        ctx: &ProviderContext,
        conversation_id: &str,
        text: &str,
    ) -> ApiResult<Value>;

    async fn verify_webhook(
        &self,
        secret: &str,
        body: &[u8],
        signature: Option<&str>,
    ) -> ApiResult<Option<NormalizedWebhookEvent>>;
}

#[derive(Clone)]
pub struct ProviderRegistry {
    zernio: Arc<http_zernio::ZernioProvider>,
}

impl ProviderRegistry {
    pub fn new(config: &Config, http: reqwest::Client) -> Self {
        Self {
            zernio: Arc::new(http_zernio::ZernioProvider::new(config, http)),
        }
    }

    pub fn get(&self, code: &str) -> ApiResult<&dyn SocialProvider> {
        match code {
            "zernio" => Ok(self.zernio.as_ref()),
            other => Err(ApiError::not_implemented(format!(
                "Social provider '{other}' is not configured"
            ))),
        }
    }

    pub fn default_provider(&self) -> &dyn SocialProvider {
        self.zernio.as_ref()
    }
}
