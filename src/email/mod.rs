//! Provider-independent email delivery. Maileroo is the initial adapter.
pub mod templates;

use crate::{
    config::Config,
    error::{ApiError, ApiResult},
};
use async_trait::async_trait;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use templates::EmailRenderer;

#[derive(Debug, Clone, Default)]
pub struct EmailMessage {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub reply_to: Option<String>,
    pub subject: String,
    pub html: String,
    pub text: Option<String>,
    pub idempotency_key: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct EmailResult {
    pub provider: String,
    pub reference_id: String,
    pub accepted: bool,
}

#[derive(Debug)]
pub struct EmailDeliveryError {
    pub message: String,
    pub status: u16,
    pub retryable: bool,
}

#[async_trait]
pub trait EmailProvider: Send + Sync {
    fn code(&self) -> &str;
    async fn send(&self, message: &EmailMessage) -> Result<EmailResult, EmailDeliveryError>;
}

#[derive(Clone)]
pub struct EmailClient {
    provider: Arc<dyn EmailProvider>,
    renderer: Arc<EmailRenderer>,
}

impl EmailClient {
    pub fn new(config: &Config, http: reqwest::Client) -> Self {
        Self {
            renderer: Arc::new(
                EmailRenderer::new().expect("email templates must load from templates/email"),
            ),
            provider: Arc::new(MailerooProvider {
                http,
                api_key: config.maileroo_api_key.clone(),
                from_address: config.maileroo_from_address.clone(),
                from_name: config.maileroo_from_name.clone(),
            }),
        }
    }

    pub fn renderer(&self) -> &EmailRenderer {
        &self.renderer
    }

    pub async fn send(&self, message: EmailMessage) -> ApiResult<EmailResult> {
        let mut last_error = String::from("no email provider configured");
        let mut last_status = 503u16;
        for attempt in 0..3 {
            match self.provider.send(&message).await {
                Ok(result) => return Ok(result),
                Err(err) => {
                    last_error = err.message;
                    last_status = err.status;
                    if !err.retryable || attempt == 2 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1000 * (attempt + 1) as u64)).await;
                }
            }
        }
        Err(ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "email_delivery_failed",
            format!("{last_error} (status {last_status})"),
        ))
    }
}

struct MailerooProvider {
    http: reqwest::Client,
    api_key: Option<String>,
    from_address: Option<String>,
    from_name: String,
}

#[derive(Serialize)]
struct Recipient {
    address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
}

#[derive(Serialize)]
struct MailerooPayload<'a> {
    from: Recipient,
    to: Vec<Recipient>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cc: Vec<Recipient>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    bcc: Vec<Recipient>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<Recipient>,
    subject: &'a str,
    html: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference_id: Option<&'a str>,
}

#[async_trait]
impl EmailProvider for MailerooProvider {
    fn code(&self) -> &str {
        "maileroo"
    }

    async fn send(&self, message: &EmailMessage) -> Result<EmailResult, EmailDeliveryError> {
        let api_key = self.api_key.as_ref().ok_or_else(|| EmailDeliveryError {
            message: "MAILEROO_API_KEY is not configured".into(),
            status: 503,
            retryable: false,
        })?;
        let from_address = self
            .from_address
            .as_ref()
            .ok_or_else(|| EmailDeliveryError {
                message: "MAILEROO_FROM_ADDRESS is not configured".into(),
                status: 503,
                retryable: false,
            })?;
        // Maileroo accepts only a 24-character hex reference id. Derive a
        // stable one from our caller's key instead of passing arbitrary text.
        let reference_id = message
            .idempotency_key
            .as_deref()
            .map(|key| hex::encode(Sha256::digest(key.as_bytes()))[..24].to_string());
        let payload = MailerooPayload {
            from: Recipient {
                address: from_address.clone(),
                display_name: Some(self.from_name.clone()),
            },
            to: message.to.iter().map(|a| address(a)).collect(),
            cc: message.cc.iter().map(|a| address(a)).collect(),
            bcc: message.bcc.iter().map(|a| address(a)).collect(),
            reply_to: message.reply_to.as_deref().map(|a| Recipient {
                address: a.to_string(),
                display_name: None,
            }),
            subject: &message.subject,
            html: &message.html,
            text: message.text.as_deref(),
            reference_id: reference_id.as_deref(),
        };
        let response = self
            .http
            .post("https://smtp.maileroo.com/api/v2/emails")
            .header("X-Api-Key", api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| EmailDeliveryError {
                message: e.to_string(),
                status: 0,
                retryable: true,
            })?;
        let status = response.status().as_u16();
        let body: serde_json::Value = response.json().await.unwrap_or_default();
        let success = body
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if success {
            let reference_id = body
                .pointer("/data/reference_id")
                .and_then(|v| v.as_str())
                .or(message.idempotency_key.as_deref())
                .unwrap_or_default()
                .to_string();
            return Ok(EmailResult {
                provider: self.code().to_string(),
                reference_id,
                accepted: true,
            });
        }
        let retryable = status == 429 || status >= 500;
        Err(EmailDeliveryError {
            message: body
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Maileroo rejected the email")
                .to_string(),
            status,
            retryable: status != 413 && retryable,
        })
    }
}

fn address(address: &str) -> Recipient {
    Recipient {
        address: address.to_string(),
        display_name: None,
    }
}
