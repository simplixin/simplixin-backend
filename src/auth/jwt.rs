use crate::error::{ApiError, ApiResult};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: Uuid,
    pub email: String,
    pub iat: i64,
    pub exp: i64,
    #[serde(default = "default_typ")]
    pub typ: String,
}

fn default_typ() -> String {
    "access".to_string()
}

#[derive(Clone)]
pub struct JwtKeys {
    encoding: Arc<EncodingKey>,
    decoding: Arc<DecodingKey>,
    ttl_seconds: i64,
}

impl JwtKeys {
    pub fn new(secret: &str, ttl_seconds: i64) -> Self {
        Self {
            encoding: Arc::new(
                EncodingKey::from_secret(secret.as_bytes()).expect("valid JWT secret"),
            ),
            decoding: Arc::new(
                DecodingKey::from_secret(secret.as_bytes()).expect("valid JWT secret"),
            ),
            ttl_seconds,
        }
    }

    pub fn issue(&self, user_id: Uuid, email: &str) -> ApiResult<String> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let claims = Claims {
            sub: user_id,
            email: email.to_string(),
            iat: now,
            exp: now + self.ttl_seconds,
            typ: "access".to_string(),
        };
        encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
            .map_err(|e| ApiError::internal(format!("Token signing failed: {e}")))
    }

    pub fn verify(&self, token: &str) -> ApiResult<Claims> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_required_spec_claims(&["exp", "iat", "sub"]);
        let data = decode::<Claims>(token, &self.decoding, &validation)
            .map_err(|_| ApiError::unauthorized("Invalid or expired access token"))?;
        if data.claims.typ != "access" {
            return Err(ApiError::unauthorized("Invalid token type"));
        }
        Ok(data.claims)
    }
}
