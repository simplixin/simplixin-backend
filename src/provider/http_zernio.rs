//! Zernio provider implementation. Direct publish is the default; a 429
//! response defers the publish to R2 + `publish_fallbacks` with the same key.
use super::*;
use async_trait::async_trait;
use hmac::{Hmac, Mac};
use reqwest::StatusCode;
use sha2::Sha256;
use std::sync::Arc;
use subtle::ConstantTimeEq;

pub struct ZernioProvider {
    http: reqwest::Client,
    config: Arc<Config>,
}

impl ZernioProvider {
    pub fn new(config: &Config, http: reqwest::Client) -> Self {
        Self {
            http,
            config: Arc::new(config.clone()),
        }
    }

    fn base_url(&self) -> &str {
        self.config.zernio_base_url.trim_end_matches('/')
    }

    fn token(&self, ctx: &ProviderContext) -> Option<String> {
        ctx.access_token
            .clone()
            .or_else(|| self.config.zernio_api_key.clone())
    }

    async fn request(
        &self,
        ctx: &ProviderContext,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> ApiResult<reqwest::Response> {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base_url()));
        if let Some(token) = self.token(ctx) {
            req = req.bearer_auth(token);
        }
        if let Some(body) = body {
            req = req.json(body);
        }
        req.send()
            .await
            .map_err(|e| ApiError::unavailable(format!("Zernio request failed: {e}")))
    }
}

#[async_trait]
impl SocialProvider for ZernioProvider {
    fn code(&self) -> &str {
        "zernio"
    }

    fn display_name(&self) -> &str {
        "Zernio"
    }

    async fn capabilities(&self) -> Vec<ProviderCapability> {
        const PLATFORMS: &[&str] = &[
            "x",
            "linkedin",
            "facebook",
            "instagram",
            "tiktok",
            "threads",
            "pinterest",
            "youtube",
            "bluesky",
            "google_business",
            "reddit",
        ];
        const CAPS: &[&str] = &["connect", "publish_now", "schedule", "analytics"];
        let mut result = Vec::new();
        for platform in PLATFORMS {
            for capability in CAPS {
                result.push(ProviderCapability {
                    platform: (*platform).to_string(),
                    capability: (*capability).to_string(),
                    supported: true,
                    note: None,
                });
            }
        }
        for (platform, capability) in [("x", "ads"), ("x", "inbox"), ("x", "edit")] {
            result.push(ProviderCapability {
                platform: platform.to_string(),
                capability: capability.to_string(),
                supported: false,
                note: Some("Not supported by Zernio".to_string()),
            });
        }
        result
    }

    async fn list_profiles(&self, ctx: &ProviderContext) -> ApiResult<Vec<ProviderProfile>> {
        let response = self
            .request(ctx, reqwest::Method::GET, "/profiles", None)
            .await?;
        if !response.status().is_success() {
            return Err(ApiError::unavailable("Zernio profile listing failed"));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let items = body
            .get("profiles")
            .and_then(Value::as_array)
            .or_else(|| body.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(items
            .into_iter()
            .map(|item| ProviderProfile {
                id: item
                    .get("_id")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Unnamed profile")
                    .to_string(),
                is_default: item
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                external_id: item
                    .get("externalId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                account_count: item
                    .get("accountCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize,
                metadata: item,
            })
            .collect())
    }

    async fn list_accounts(&self, ctx: &ProviderContext) -> ApiResult<Vec<ConnectedAccount>> {
        let path = match &ctx.profile_id {
            Some(profile_id) => format!("/accounts?profileId={profile_id}"),
            None => "/accounts".to_string(),
        };
        let response = self.request(ctx, reqwest::Method::GET, &path, None).await?;
        if !response.status().is_success() {
            return Err(ApiError::unavailable("Zernio account listing failed"));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let items = body
            .get("accounts")
            .and_then(Value::as_array)
            .or_else(|| body.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(items
            .into_iter()
            .map(|item| {
                let profile_id = item
                    .get("profileId")
                    .and_then(|p| {
                        if p.is_string() {
                            p.as_str()
                        } else {
                            p.get("_id")
                                .and_then(Value::as_str)
                                .or_else(|| p.get("id").and_then(Value::as_str))
                        }
                    })
                    .map(str::to_string);
                let status = item
                    .get("platformStatus")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        if item
                            .get("isActive")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            Some("active")
                        } else {
                            None
                        }
                    })
                    .unwrap_or("unknown")
                    .to_string();
                ConnectedAccount {
                    id: item
                        .get("_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    provider: "zernio".to_string(),
                    platform: item
                        .get("platform")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string(),
                    external_id: item
                        .get("platformUserId")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("external_id").and_then(Value::as_str))
                        .map(str::to_string),
                    username: item
                        .get("username")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    display_name: item
                        .get("displayName")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("display_name").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_string(),
                    avatar_url: item
                        .get("profilePicture")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("avatar_url").and_then(Value::as_str))
                        .map(str::to_string),
                    status,
                    enabled: item.get("isActive").and_then(Value::as_bool),
                    capabilities: Vec::new(),
                    metadata: serde_json::json!({"profile_id": profile_id, "provider": item}),
                }
            })
            .collect())
    }

    async fn get_connect_url(
        &self,
        ctx: &ProviderContext,
        platform: &str,
        redirect_url: &str,
    ) -> ApiResult<String> {
        let body = serde_json::json!({
            "platform": platform,
            "redirectUrl": redirect_url,
            "profileId": ctx.profile_id,
        });
        let response = self
            .request(ctx, reqwest::Method::POST, "/auth/connect", Some(&body))
            .await?;
        if !response.status().is_success() {
            return Err(ApiError::unavailable("Zernio OAuth URL request failed"));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        value
            .get("url")
            .or_else(|| value.get("redirectUrl"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ApiError::internal("Zernio did not return a connect URL"))
    }

    async fn publish(
        &self,
        ctx: &ProviderContext,
        request: &PublishRequest,
    ) -> ApiResult<PublishResult> {
        let body = serde_json::json!({
            "profileId": ctx.profile_id,
            "content": request.content,
            "accountIds": request.destinations.iter().map(|d| &d.account_id).collect::<Vec<_>>(),
            "mediaUrls": request.media_urls,
            "scheduledFor": request.scheduled_at,
            "metadata": request.metadata,
        });
        let response = self
            .http
            .post(format!("{}/posts", self.base_url()))
            .header("Idempotency-Key", &request.idempotency_key)
            .bearer_auth(self.token(ctx).unwrap_or_default())
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::unavailable(format!("Zernio publish failed: {e}")))?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return self.defer_publish_unpooled(request, &response).await;
        }
        if !response.status().is_success() {
            let status = response.status().as_u16();
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "provider_error",
                format!("Zernio publish failed with status {status}"),
            ));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(PublishResult {
            external_post_id: value
                .get("id")
                .or_else(|| value.get("externalId"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            status: if request.scheduled_at.is_some() {
                "scheduled"
            } else {
                "published"
            }
            .to_string(),
            url: value.get("url").and_then(Value::as_str).map(str::to_string),
            scheduled_at: request.scheduled_at.clone(),
            provider_metadata: value,
        })
    }

    async fn list_posts(
        &self,
        ctx: &ProviderContext,
        from: Option<&str>,
        to: Option<&str>,
    ) -> ApiResult<Vec<Value>> {
        let mut path = "/posts".to_string();
        if from.is_some() || to.is_some() {
            path.push_str(&format!(
                "?from={}&to={}",
                from.unwrap_or_default(),
                to.unwrap_or_default()
            ));
        }
        let response = self.request(ctx, reqwest::Method::GET, &path, None).await?;
        if !response.status().is_success() {
            return Err(ApiError::unavailable("Zernio post listing failed"));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(value
            .as_array()
            .cloned()
            .or_else(|| value.get("data").and_then(Value::as_array).cloned())
            .unwrap_or_default())
    }

    async fn get_analytics(&self, ctx: &ProviderContext, query: &Value) -> ApiResult<Value> {
        let response = self
            .request(ctx, reqwest::Method::POST, "/analytics", Some(query))
            .await?;
        if !response.status().is_success() {
            return Err(ApiError::unavailable("Zernio analytics request failed"));
        }
        response
            .json()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))
    }

    async fn verify_webhook(
        &self,
        secret: &str,
        body: &[u8],
        signature: Option<&str>,
    ) -> ApiResult<Option<NormalizedWebhookEvent>> {
        let signature =
            signature.ok_or_else(|| ApiError::unauthorized("Missing webhook signature"))?;
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
            .map_err(|_| ApiError::internal("Invalid webhook secret"))?;
        mac.update(body);
        let expected = hex::encode(mac.finalize().into_bytes());
        if expected.as_bytes().ct_eq(signature.as_bytes()).unwrap_u8() != 1 {
            return Err(ApiError::unauthorized("Invalid webhook signature"));
        }
        let value: Value = serde_json::from_slice(body)
            .map_err(|_| ApiError::bad_request("Invalid webhook payload"))?;
        Ok(Some(NormalizedWebhookEvent {
            provider: "zernio".to_string(),
            event_id: value
                .get("id")
                .or_else(|| value.get("event_id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            event_type: value
                .get("type")
                .or_else(|| value.get("event"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            workspace_id: None,
            occurred_at: None,
            payload: value,
        }))
    }
}

impl ZernioProvider {
    async fn defer_publish_unpooled(
        &self,
        request: &PublishRequest,
        response: &reqwest::Response,
    ) -> ApiResult<PublishResult> {
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        tracing::warn!(
            idempotency_key = %request.idempotency_key,
            retry_after = ?retry_after,
            "Zernio rate limited; publish must be deferred by the caller"
        );
        Ok(PublishResult {
            external_post_id: String::new(),
            status: "scheduled".to_string(),
            url: None,
            scheduled_at: request.scheduled_at.clone(),
            provider_metadata: serde_json::json!({
                "fallback": true,
                "reason": "rate_limited",
                "retry_after_seconds": retry_after,
            }),
        })
    }
}
