//! Cloudflare R2 storage abstraction. All binary data lives in R2; Postgres
//! holds metadata only. The client uploads through presigned URLs.
use crate::{
    config::Config,
    error::{ApiError, ApiResult},
};
use aws_sdk_s3::{
    Client,
    config::{BehaviorVersion, Credentials, Region},
};
use serde::Serialize;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct PresignedUpload {
    pub url: String,
    pub method: String,
    pub headers: std::collections::BTreeMap<String, String>,
    pub object_key: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PresignedDownload {
    pub url: String,
    pub expires_in_seconds: u64,
}

#[derive(Clone)]
pub struct R2Client {
    client: Option<Client>,
    bucket: Option<String>,
    public_bucket: Option<String>,
    public_base_url: Option<String>,
}

impl R2Client {
    pub fn new(config: &Config, _http: reqwest::Client) -> Self {
        let client = match (
            &config.r2_account_id,
            &config.r2_access_key_id,
            &config.r2_secret_access_key,
        ) {
            (Some(account), Some(access), Some(secret)) => {
                let credentials = Credentials::new(access, secret, None, None, "simplixin-r2");
                let sdk_config = aws_sdk_s3::Config::builder()
                    .behavior_version(BehaviorVersion::latest())
                    .credentials_provider(credentials)
                    .region(Region::new("auto"))
                    .endpoint_url(format!("https://{account}.r2.cloudflarestorage.com"))
                    .force_path_style(true)
                    .build();
                Some(Client::from_conf(sdk_config))
            }
            _ => None,
        };
        Self {
            client,
            bucket: config.r2_bucket.clone(),
            public_bucket: config.r2_public_bucket.clone(),
            public_base_url: config.r2_public_base_url.clone(),
        }
    }

    pub fn configured(&self) -> bool {
        self.client.is_some() && self.bucket.is_some()
    }

    /// Reject traversal and force a per-workspace prefix.
    pub fn workspace_object_key(&self, workspace_id: Uuid, raw: &str) -> ApiResult<String> {
        let trimmed = raw.trim_start_matches('/');
        if trimmed.is_empty()
            || trimmed
                .split('/')
                .any(|segment| segment.is_empty() || segment == "." || segment == "..")
        {
            return Err(ApiError::bad_request("Invalid object key"));
        }
        Ok(format!("workspaces/{workspace_id}/{trimmed}"))
    }

    fn client_and_bucket(&self) -> ApiResult<(&Client, &str)> {
        match (&self.client, &self.bucket) {
            (Some(client), Some(bucket)) => Ok((client, bucket)),
            _ => Err(ApiError::unavailable(
                "R2 storage is not configured (set R2_ACCOUNT_ID, R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY, R2_BUCKET)",
            )),
        }
    }

    fn clamp_ttl(seconds: Option<u64>) -> u64 {
        seconds.unwrap_or(900).clamp(30, 3600)
    }

    pub async fn presign_upload(
        &self,
        object_key: &str,
        content_type: Option<&str>,
        expires_in_seconds: Option<u64>,
    ) -> ApiResult<PresignedUpload> {
        let (client, bucket) = self.client_and_bucket()?;
        let ttl = Self::clamp_ttl(expires_in_seconds);
        let mut request = client.put_object().bucket(bucket).key(object_key);
        let content_type = content_type.unwrap_or("application/octet-stream");
        request = request.content_type(content_type);
        let presigned = request
            .presigned(
                aws_sdk_s3::presigning::PresigningConfig::expires_in(Duration::from_secs(ttl))
                    .map_err(|e| ApiError::internal(format!("R2 presign config failed: {e}")))?,
            )
            .await
            .map_err(|e| ApiError::internal(format!("R2 presign failed: {e}")))?;
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("Content-Type".to_string(), content_type.to_string());
        let now = time::OffsetDateTime::now_utc() + time::Duration::seconds(ttl as i64);
        Ok(PresignedUpload {
            url: presigned.uri().to_string(),
            method: presigned.method().to_string(),
            headers,
            object_key: object_key.to_string(),
            expires_at: now
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
        })
    }

    pub async fn presign_download(
        &self,
        object_key: &str,
        expires_in_seconds: Option<u64>,
    ) -> ApiResult<PresignedDownload> {
        let (client, bucket) = self.client_and_bucket()?;
        let ttl = Self::clamp_ttl(expires_in_seconds);
        let presigned = client
            .get_object()
            .bucket(bucket)
            .key(object_key)
            .presigned(
                aws_sdk_s3::presigning::PresigningConfig::expires_in(Duration::from_secs(ttl))
                    .map_err(|e| ApiError::internal(format!("R2 presign config failed: {e}")))?,
            )
            .await
            .map_err(|e| ApiError::internal(format!("R2 presign failed: {e}")))?;
        Ok(PresignedDownload {
            url: presigned.uri().to_string(),
            expires_in_seconds: ttl,
        })
    }

    pub async fn presign_part(
        &self,
        object_key: &str,
        upload_id: &str,
        part_number: i32,
        expires_in_seconds: Option<u64>,
    ) -> ApiResult<serde_json::Value> {
        if !(1..=10_000).contains(&part_number) {
            return Err(ApiError::bad_request(
                "part_number must be between 1 and 10000",
            ));
        }
        let (client, bucket) = self.client_and_bucket()?;
        let ttl = Self::clamp_ttl(expires_in_seconds);
        let presigned = client
            .upload_part()
            .bucket(bucket)
            .key(object_key)
            .upload_id(upload_id)
            .part_number(part_number)
            .presigned(
                aws_sdk_s3::presigning::PresigningConfig::expires_in(Duration::from_secs(ttl))
                    .map_err(|e| ApiError::internal(format!("R2 presign config failed: {e}")))?,
            )
            .await
            .map_err(|e| ApiError::internal(format!("R2 presign failed: {e}")))?;
        Ok(serde_json::json!({
            "url": presigned.uri().to_string(),
            "part_number": part_number,
        }))
    }

    /// Server-side write used only for deferred publish payloads and imports.
    pub async fn put_object(&self, object_key: &str, body: serde_json::Value) -> ApiResult<()> {
        let (client, bucket) = self.client_and_bucket()?;
        let bytes = serde_json::to_vec(&body)
            .map_err(|e| ApiError::internal(format!("Payload serialization failed: {e}")))?;
        client
            .put_object()
            .bucket(bucket)
            .key(object_key)
            .body(aws_sdk_s3::primitives::ByteStream::from(bytes))
            .content_type("application/json")
            .send()
            .await
            .map_err(|e| ApiError::internal(format!("R2 write failed: {e}")))?;
        Ok(())
    }

    pub async fn start_multipart(
        &self,
        object_key: &str,
        content_type: Option<&str>,
    ) -> ApiResult<serde_json::Value> {
        let (client, bucket) = self.client_and_bucket()?;
        let result = client
            .create_multipart_upload()
            .bucket(bucket)
            .key(object_key)
            .content_type(content_type.unwrap_or("application/octet-stream"))
            .send()
            .await
            .map_err(|e| ApiError::internal(format!("R2 multipart start failed: {e}")))?;
        Ok(serde_json::json!({
            "upload_id": result.upload_id().unwrap_or_default(),
            "object_key": object_key,
            "part_size": 5 * 1024 * 1024,
        }))
    }

    pub async fn complete_multipart(
        &self,
        object_key: &str,
        upload_id: &str,
        parts: Vec<(i32, String)>,
    ) -> ApiResult<()> {
        use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
        let (client, bucket) = self.client_and_bucket()?;
        let completed = CompletedMultipartUpload::builder()
            .set_parts(Some(
                parts
                    .into_iter()
                    .map(|(number, etag)| {
                        CompletedPart::builder()
                            .part_number(number)
                            .e_tag(etag)
                            .build()
                    })
                    .collect(),
            ))
            .build();
        client
            .complete_multipart_upload()
            .bucket(bucket)
            .key(object_key)
            .upload_id(upload_id)
            .multipart_upload(completed)
            .send()
            .await
            .map_err(|e| ApiError::internal(format!("R2 multipart complete failed: {e}")))?;
        Ok(())
    }

    pub async fn abort_multipart(&self, object_key: &str, upload_id: &str) -> ApiResult<()> {
        let (client, bucket) = self.client_and_bucket()?;
        client
            .abort_multipart_upload()
            .bucket(bucket)
            .key(object_key)
            .upload_id(upload_id)
            .send()
            .await
            .map_err(|e| ApiError::internal(format!("R2 multipart abort failed: {e}")))?;
        Ok(())
    }

    pub async fn delete_object(&self, object_key: &str) -> ApiResult<()> {
        let (client, bucket) = self.client_and_bucket()?;
        client
            .delete_object()
            .bucket(bucket)
            .key(object_key)
            .send()
            .await
            .map_err(|e| ApiError::internal(format!("R2 delete failed: {e}")))?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn public_url(&self, object_key: &str) -> Option<String> {
        self.public_base_url
            .as_ref()
            .map(|base| format!("{}/{}", base.trim_end_matches('/'), object_key))
    }

    #[allow(dead_code)]
    pub fn public_bucket(&self) -> Option<&str> {
        self.public_bucket.as_deref()
    }
}
