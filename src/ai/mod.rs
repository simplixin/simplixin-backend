//! Embedding provider client.
//!
//! Embeddings are only ever computed for text handed to us by the knowledge
//! endpoints (document chunks, search queries). Request handlers never await
//! this client directly: long-running work must be queued via `crate::jobs`.

pub(crate) mod rag;

use crate::{
    config::Config,
    error::{ApiError, ApiResult},
};
use serde_json::Value;

/// Client for an OpenAI-compatible `/embeddings` endpoint.
#[allow(dead_code)]
pub struct EmbeddingService {
    endpoint: String,
    model: String,
    dimensions: usize,
    provider: String,
    api_key: Option<String>,
    http: reqwest::Client,
}

#[allow(dead_code)]
impl EmbeddingService {
    pub fn new(config: &Config, http: reqwest::Client) -> Self {
        Self {
            endpoint: config.embedding_base_url.trim_end_matches('/').to_string(),
            model: config.embedding_model.clone(),
            dimensions: config.embedding_dimensions,
            provider: config.embedding_provider.clone(),
            api_key: config.embedding_api_key.clone(),
            http,
        }
    }

    /// Embed a batch of texts. The returned vectors are ordered to match the
    /// input `texts` slice, regardless of the order used by the provider.
    pub async fn embed(&self, texts: &[String]) -> ApiResult<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let api_key = self
            .api_key
            .as_ref()
            .ok_or_else(|| ApiError::unavailable("Embedding API key is not configured"))?;

        // Google's OpenAI-compatible endpoint does not accept `dimensions`.
        let mut body = serde_json::json!({"model": self.model, "input": texts});
        if self.provider != "google" {
            body["dimensions"] = serde_json::json!(self.dimensions);
        }
        let response = self
            .http
            .post(format!("{}/embeddings", self.endpoint))
            .bearer_auth(api_key)
            .json(&body)
            .send()
            .await
            .map_err(|err| {
                tracing::error!(error = %err, "embedding provider request failed");
                ApiError::unavailable("Embedding provider request failed")
            })?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            tracing::error!(%status, body = %body, "embedding provider returned an error");
            return Err(ApiError::unavailable(
                "Embedding provider returned an error",
            ));
        }

        let body: Value = response.json().await.map_err(|err| {
            tracing::error!(error = %err, "failed to decode embedding provider response");
            ApiError::unavailable("Invalid embedding provider response")
        })?;

        parse_embedding_response(&body, self.dimensions, texts.len())
    }
}

/// Render a vector as a pgvector literal, e.g. `[0.1,0.2,0.3]`.
pub fn to_pg_vector(values: &[f32]) -> String {
    let mut out = String::with_capacity(values.len() * 8 + 2);
    out.push('[');
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&value.to_string());
    }
    out.push(']');
    out
}

/// Pure decoding logic shared by the HTTP client and its unit tests.
///
/// Providers may return items out of order and may omit `index`; in that case
/// the array position is used. The result is always sorted by `index`.
#[allow(dead_code)]
fn parse_embedding_response(
    body: &Value,
    expected_dimensions: usize,
    expected_count: usize,
) -> ApiResult<Vec<Vec<f32>>> {
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::unavailable("Embedding response is missing 'data'"))?;

    if data.len() != expected_count {
        return Err(ApiError::unavailable(format!(
            "Embedding response contained {} vectors, expected {expected_count}",
            data.len()
        )));
    }

    let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
    for (position, item) in data.iter().enumerate() {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(position);
        if index >= expected_count {
            return Err(ApiError::unavailable(format!(
                "Embedding response has an out-of-range index: {index}"
            )));
        }

        let values = item
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or_else(|| ApiError::unavailable("Embedding item is missing 'embedding'"))?;
        if values.len() != expected_dimensions {
            return Err(ApiError::unavailable(format!(
                "Embedding has {} dimensions, expected {expected_dimensions}",
                values.len()
            )));
        }

        let mut vector = Vec::with_capacity(values.len());
        for value in values {
            let number = value
                .as_f64()
                .ok_or_else(|| ApiError::unavailable("Embedding contains a non-numeric value"))?;
            if !number.is_finite() {
                return Err(ApiError::unavailable(
                    "Embedding contains a non-finite value",
                ));
            }
            vector.push(number as f32);
        }
        indexed.push((index, vector));
    }

    indexed.sort_by_key(|(index, _)| *index);
    Ok(indexed.into_iter().map(|(_, vector)| vector).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pg_vector_literal_is_well_formed() {
        assert_eq!(to_pg_vector(&[]), "[]");
        assert_eq!(to_pg_vector(&[0.0, 1.5, -2.25]), "[0,1.5,-2.25]");
    }

    #[test]
    fn embedding_response_is_sorted_by_index() {
        let body = json!({
            "data": [
                {"index": 2, "embedding": [0.3, 0.4]},
                {"index": 0, "embedding": [0.1, 0.2]},
                {"index": 1, "embedding": [0.5, 0.6]}
            ]
        });
        let vectors = parse_embedding_response(&body, 2, 3).expect("valid response");
        assert_eq!(
            vectors,
            vec![vec![0.1, 0.2], vec![0.5, 0.6], vec![0.3, 0.4]]
        );
    }

    #[test]
    fn missing_index_falls_back_to_array_position() {
        let body = json!({
            "data": [
                {"embedding": [1.0, 0.0]},
                {"index": 2, "embedding": [0.0, 1.0]},
                {"embedding": [0.5, 0.5]}
            ]
        });
        let vectors = parse_embedding_response(&body, 2, 3).expect("valid response");
        // The explicit index 2 and the missing index at array position 2 tie;
        // a stable sort preserves their input order.
        assert_eq!(
            vectors,
            vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![0.5, 0.5]]
        );
    }

    #[test]
    fn embedding_dimension_mismatch_is_rejected() {
        let body = json!({"data": [{"index": 0, "embedding": [0.1, 0.2]}]});
        let error = parse_embedding_response(&body, 3, 1).expect_err("must fail");
        assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn wrong_vector_count_is_rejected() {
        let body = json!({"data": [{"index": 0, "embedding": [0.1]}]});
        assert!(parse_embedding_response(&body, 1, 2).is_err());
    }
}
