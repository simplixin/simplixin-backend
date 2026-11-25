// //! Zernio provider implementation backed by the official `zernio` Rust SDK.
// //! The previous hand-written HTTP implementation is kept in `http_zernio.rs`.
// use super::*;
// use crate::{
//     config::Config,
//     error::{ApiError, ApiResult},
// };
// use async_trait::async_trait;
// use hmac::{Hmac, Mac};
// use reqwest::StatusCode;
// use sha2::Sha256;
// use std::sync::Arc;
// use subtle::ConstantTimeEq;
// use zernio::apis::{Error as SdkError, configuration::Configuration};

// pub struct ZernioProvider {
//     http: reqwest::Client,
//     config: Arc<Config>,
// }

// impl ZernioProvider {
//     pub fn new(config: &Config, http: reqwest::Client) -> Self {
//         Self {
//             http,
//             config: Arc::new(config.clone()),
//         }
//     }

//     fn configuration(&self, ctx: &ProviderContext) -> Configuration {
//         // The SDK appends `/v1/...` itself, so strip it from the configured base.
//         let base_path = self
//             .config
//             .zernio_base_url
//             .trim_end_matches('/')
//             .trim_end_matches("/v1")
//             .to_string();
//         Configuration {
//             base_path,
//             client: self.http.clone(),
//             bearer_access_token: ctx
//                 .access_token
//                 .clone()
//                 .or_else(|| self.config.zernio_api_key.clone()),
//             ..Default::default()
//         }
//     }

//     /// The SDK signals rate limiting through `ResponseError.status == 429`;
//     /// the caller turns that marker into an R2 publish fallback.
//     fn sdk_error<E: std::fmt::Debug>(error: SdkError<E>, operation: &str) -> ApiError {
//         match &error {
//             SdkError::ResponseError(response)
//                 if response.status == StatusCode::TOO_MANY_REQUESTS =>
//             {
//                 ApiError::rate_limited("Zernio rate limited the request")
//             }
//             SdkError::ResponseError(response) => ApiError::new(
//                 StatusCode::BAD_GATEWAY,
//                 "provider_error",
//                 format!("Zernio {operation} failed with status {}", response.status),
//             ),
//             _ => ApiError::unavailable(format!("Zernio {operation} failed: {error}")),
//         }
//     }
// }

// #[async_trait]
// impl SocialProvider for ZernioProvider {
//     fn code(&self) -> &str {
//         "zernio"
//     }

//     fn display_name(&self) -> &str {
//         "Zernio"
//     }

//     async fn capabilities(&self) -> Vec<ProviderCapability> {
//         const PLATFORMS: &[&str] = &[
//             "x",
//             "linkedin",
//             "facebook",
//             "instagram",
//             "tiktok",
//             "threads",
//             "pinterest",
//             "youtube",
//             "bluesky",
//             "google_business",
//             "reddit",
//         ];
//         const CAPS: &[&str] = &["connect", "publish_now", "schedule", "analytics"];
//         let mut result = Vec::new();
//         for platform in PLATFORMS {
//             for capability in CAPS {
//                 result.push(ProviderCapability {
//                     platform: (*platform).to_string(),
//                     capability: (*capability).to_string(),
//                     supported: true,
//                     note: None,
//                 });
//             }
//         }
//         for (platform, capability) in [("x", "ads"), ("x", "inbox"), ("x", "edit")] {
//             result.push(ProviderCapability {
//                 platform: platform.to_string(),
//                 capability: capability.to_string(),
//                 supported: false,
//                 note: Some("Not supported by Zernio".to_string()),
//             });
//         }
//         result
//     }

//     async fn list_profiles(&self, ctx: &ProviderContext) -> ApiResult<Vec<ProviderProfile>> {
//         let configuration = self.configuration(ctx);
//         let response = zernio::apis::profiles_api::list_profiles(
//             &configuration,
//             None, // include_over_limit
//             None, // name
//             None, // external_id
//             None, // limit
//             None, // skip
//         )
//         .await
//         .map_err(|error| Self::sdk_error(error, "profile listing"))?;
//         let value = serde_json::to_value(response).unwrap_or_default();
//         let items = value
//             .get("profiles")
//             .and_then(Value::as_array)
//             .cloned()
//             .unwrap_or_default();
//         Ok(items
//             .into_iter()
//             .map(|item| ProviderProfile {
//                 id: item
//                     .get("_id")
//                     .or_else(|| item.get("id"))
//                     .and_then(Value::as_str)
//                     .unwrap_or_default()
//                     .to_string(),
//                 name: item
//                     .get("name")
//                     .and_then(Value::as_str)
//                     .unwrap_or("Unnamed profile")
//                     .to_string(),
//                 is_default: item
//                     .get("isDefault")
//                     .and_then(Value::as_bool)
//                     .unwrap_or(false),
//                 external_id: item
//                     .get("externalId")
//                     .and_then(Value::as_str)
//                     .map(str::to_string),
//                 account_count: item
//                     .get("accountCount")
//                     .and_then(Value::as_u64)
//                     .unwrap_or(0) as usize,
//                 metadata: item,
//             })
//             .collect())
//     }

//     async fn list_accounts(&self, ctx: &ProviderContext) -> ApiResult<Vec<ConnectedAccount>> {
//         let configuration = self.configuration(ctx);
//         let response = zernio::apis::accounts_api::list_accounts(
//             &configuration,
//             ctx.profile_id.as_deref(), // profile_id
//             None,                      // platform
//             None,                      // status
//             None,                      // search
//             None,                      // category
//             None,                      // sort
//             None,                      // order
//             None,                      // include_over_limit
//             None,                      // exclude_hidden
//             None,                      // platforms
//             None,                      // ad_account_rows
//             None,                      // include_creator_accounts
//             None,                      // include_sandbox
//             None,                      // include_status_counts
//             None,                      // page
//             None,                      // limit
//             None,                      // cursor
//             None,                      // profile_ids
//             None,                      // per_profile
//         )
//         .await
//         .map_err(|error| Self::sdk_error(error, "account listing"))?;
//         let value = serde_json::to_value(response).unwrap_or_default();
//         let items = value
//             .get("accounts")
//             .and_then(Value::as_array)
//             .cloned()
//             .unwrap_or_default();
//         Ok(items
//             .into_iter()
//             .map(|item| {
//                 let profile_id = item
//                     .get("profileId")
//                     .and_then(|profile| {
//                         profile
//                             .get("_id")
//                             .and_then(Value::as_str)
//                             .or_else(|| profile.as_str())
//                     })
//                     .map(str::to_string);
//                 let is_active = item
//                     .get("isActive")
//                     .and_then(Value::as_bool)
//                     .unwrap_or(false);
//                 ConnectedAccount {
//                     id: item
//                         .get("_id")
//                         .or_else(|| item.get("id"))
//                         .and_then(Value::as_str)
//                         .unwrap_or_default()
//                         .to_string(),
//                     provider: "zernio".to_string(),
//                     platform: item
//                         .get("platform")
//                         .and_then(Value::as_str)
//                         .unwrap_or("unknown")
//                         .to_string(),
//                     external_id: item
//                         .get("platformUserId")
//                         .and_then(Value::as_str)
//                         .map(str::to_string),
//                     username: item
//                         .get("username")
//                         .and_then(Value::as_str)
//                         .map(str::to_string),
//                     display_name: item
//                         .get("displayName")
//                         .and_then(Value::as_str)
//                         .unwrap_or_default()
//                         .to_string(),
//                     avatar_url: item
//                         .get("profilePicture")
//                         .and_then(Value::as_str)
//                         .map(str::to_string),
//                     status: if is_active { "active" } else { "disconnected" }.to_string(),
//                     enabled: Some(is_active),
//                     capabilities: Vec::new(),
//                     metadata: json!({"profile_id": profile_id, "provider": item}),
//                 }
//             })
//             .collect())
//     }

//     async fn get_connect_url(
//         &self,
//         ctx: &ProviderContext,
//         platform: &str,
//         redirect_url: &str,
//     ) -> ApiResult<String> {
//         let configuration = self.configuration(ctx);
//         let profile_id = ctx.profile_id.as_deref().ok_or_else(|| {
//             ApiError::bad_request("A Zernio profile id is required to start OAuth")
//         })?;
//         let response = zernio::apis::connect_api::get_connect_url(
//             &configuration,
//             platform,
//             profile_id,
//             None, // reconnect_account_id
//             None, // oauth_app_id
//             None, // purpose
//             None, // expected_platform_user_id
//             None, // expected_username
//             None, // expected_phone_number
//             None, // force_reauth
//             None, // allow_no_location
//             Some(redirect_url),
//             None, // scopes
//             None, // login_hint
//             None, // headless
//             None, // login_method
//             None, // onboarding
//             None, // signup
//             None, // brand_name
//             None, // primary_color
//             None, // welcome
//             None, // welcome_theme
//             None, // logo_url
//             None, // language
//             None, // handoff
//         )
//         .await
//         .map_err(|error| Self::sdk_error(error, "connect URL"))?;
//         response
//             .auth_url
//             .ok_or_else(|| ApiError::internal("Zernio did not return a connect URL"))
//     }

//     async fn publish(
//         &self,
//         ctx: &ProviderContext,
//         request: &PublishRequest,
//     ) -> ApiResult<PublishResult> {
//         let configuration = self.configuration(ctx);
//         let platforms: Vec<Value> = request
//             .destinations
//             .iter()
//             .map(|destination| {
//                 json!({
//                     "platform": destination.platform.as_deref().unwrap_or("x"),
//                     "accountId": destination.account_id,
//                     "customContent": destination.content,
//                 })
//             })
//             .collect();
//         let media_items: Vec<Value> = request
//             .media_urls
//             .iter()
//             .map(|url| json!({"url": url}))
//             .collect();
//         let mut body = json!({
//             "content": request.content,
//             "platforms": platforms,
//             "mediaItems": media_items,
//         });
//         if let Some(scheduled_at) = &request.scheduled_at {
//             body["scheduledFor"] = json!(scheduled_at);
//         } else {
//             body["publishNow"] = json!(true);
//         }
//         let payload: zernio::models::CreatePostRequest = serde_json::from_value(body)
//             .map_err(|error| ApiError::bad_request(format!("Invalid publish payload: {error}")))?;
//         let response = zernio::apis::posts_api::create_post(
//             &configuration,
//             payload,
//             Some(&request.idempotency_key),
//             None,
//         )
//         .await
//         .map_err(|error| Self::sdk_error(error, "publish"))?;
//         let value = serde_json::to_value(response).unwrap_or_default();
//         let post = value.get("post").cloned().unwrap_or_else(|| value.clone());
//         Ok(PublishResult {
//             external_post_id: post
//                 .get("id")
//                 .and_then(Value::as_str)
//                 .unwrap_or_default()
//                 .to_string(),
//             status: post
//                 .get("status")
//                 .and_then(Value::as_str)
//                 .unwrap_or("published")
//                 .to_string(),
//             url: post
//                 .get("platformPostUrl")
//                 .and_then(Value::as_str)
//                 .map(str::to_string),
//             scheduled_at: request.scheduled_at.clone(),
//             provider_metadata: value,
//         })
//     }

//     async fn list_posts(
//         &self,
//         ctx: &ProviderContext,
//         from: Option<&str>,
//         to: Option<&str>,
//     ) -> ApiResult<Vec<Value>> {
//         let configuration = self.configuration(ctx);
//         let response = zernio::apis::posts_api::list_posts(
//             &configuration,
//             ctx.profile_id.as_deref(),
//             None, // platform
//             None, // status
//             from.map(str::to_string),
//             to.map(str::to_string),
//             None, // search
//             None, // account_id
//             None, // sort
//             None, // order
//             None, // cursor
//             None, // limit
//             None, // tags
//         )
//         .await
//         .map_err(|error| Self::sdk_error(error, "post listing"))?;
//         let value = serde_json::to_value(response).unwrap_or_default();
//         Ok(value
//             .get("posts")
//             .and_then(Value::as_array)
//             .cloned()
//             .unwrap_or_default())
//     }

//     async fn get_analytics(&self, ctx: &ProviderContext, query: &Value) -> ApiResult<Value> {
//         let configuration = self.configuration(ctx);
//         let response = zernio::apis::analytics_api::get_analytics(
//             &configuration,
//             None, // post_id
//             None, // platform
//             ctx.profile_id.as_deref(),
//             None, // account_id
//             None, // source
//             query
//                 .get("from")
//                 .and_then(Value::as_str)
//                 .map(str::to_string),
//             query.get("to").and_then(Value::as_str).map(str::to_string),
//             query
//                 .get("limit")
//                 .and_then(Value::as_i64)
//                 .map(|value| value as i32),
//             None, // page
//             None, // sort_by
//             None, // order
//             None, // tags
//             None, // view
//         )
//         .await
//         .map_err(|error| Self::sdk_error(error, "analytics"))?;
//         serde_json::to_value(response).map_err(|error| ApiError::internal(error.to_string()))
//     }

//     async fn verify_webhook(
//         &self,
//         secret: &str,
//         body: &[u8],
//         signature: Option<&str>,
//     ) -> ApiResult<Option<NormalizedWebhookEvent>> {
//         let signature =
//             signature.ok_or_else(|| ApiError::unauthorized("Missing webhook signature"))?;
//         let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
//             .map_err(|_| ApiError::internal("Invalid webhook secret"))?;
//         mac.update(body);
//         let expected = hex::encode(mac.finalize().into_bytes());
//         if expected.as_bytes().ct_eq(signature.as_bytes()).unwrap_u8() != 1 {
//             return Err(ApiError::unauthorized("Invalid webhook signature"));
//         }
//         let value: Value = serde_json::from_slice(body)
//             .map_err(|_| ApiError::bad_request("Invalid webhook payload"))?;
//         Ok(Some(NormalizedWebhookEvent {
//             provider: "zernio".to_string(),
//             event_id: value
//                 .get("id")
//                 .or_else(|| value.get("event_id"))
//                 .and_then(Value::as_str)
//                 .unwrap_or_default()
//                 .to_string(),
//             event_type: value
//                 .get("type")
//                 .or_else(|| value.get("event"))
//                 .and_then(Value::as_str)
//                 .unwrap_or("unknown")
//                 .to_string(),
//             workspace_id: None,
//             occurred_at: None,
//             payload: value,
//         }))
//     }
// }
