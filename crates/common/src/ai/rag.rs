//! Pure helpers for the PDF knowledge / RAG pipeline.
//!
//! Text extraction and chunking are deterministic and side-effect free. Network
//! calls are confined to the embedding and chat helpers, both of which talk to
//! the OpenAI-compatible provider configured in `Config`. Long-running work is
//! never started here: callers persist chunks and queue a job instead.

use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};
use serde_json::{Value, json};

/// Extract plain text from an in-memory PDF.
#[allow(dead_code)]
pub fn extract_pdf_text(bytes: &[u8]) -> ApiResult<String> {
    let text = pdf_extract::extract_text_from_mem(bytes).map_err(|err| {
        tracing::error!(error = %err, "PDF text extraction failed");
        ApiError::validation(format!("Unable to extract text from PDF: {err}"))
    })?;
    Ok(text.trim().to_string())
}

/// Split text into deterministic, overlapping chunks on character boundaries.
///
/// `overlap` is clamped below `max_chars` so the cursor always advances; chunk
/// boundaries never split a UTF-8 code point. Whitespace-only chunks are
/// dropped, so an empty or blank input yields an empty vector rather than
/// fabricated chunks.
#[allow(dead_code)]
pub fn chunk_text(text: &str, max_chars: usize, overlap: usize) -> Vec<String> {
    if max_chars == 0 {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }

    let overlap = overlap.min(max_chars.saturating_sub(1));
    let step = max_chars - overlap; // always >= 1
    let mut chunks = Vec::new();
    let mut start = 0_usize;
    while start < chars.len() {
        let end = start.saturating_add(max_chars).min(chars.len());
        let candidate: String = chars[start..end].iter().collect();
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            chunks.push(trimmed.to_string());
        }
        if end == chars.len() {
            break;
        }
        start += step;
    }
    chunks
}

/// Embed a batch of texts with the configured provider.
///
/// Vectors are returned in input order and are validated against
/// `Config::embedding_dimensions` before being handed to storage.
pub async fn embed_texts(state: &AppState, texts: &[String]) -> ApiResult<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let vectors = super::EmbeddingService::new(&state.config, state.http.clone())
        .embed(texts)
        .await?;
    let expected = state.config.embedding_dimensions;
    if vectors.iter().any(|vector| vector.len() != expected) {
        return Err(ApiError::unavailable(format!(
            "Embedding provider returned a vector with unexpected dimensions (expected {expected})"
        )));
    }
    Ok(vectors)
}

/// Answer a question strictly from the supplied context excerpts.
///
/// The system prompt forbids outside knowledge and requires the literal answer
/// "I don't know" when the contexts are insufficient.
/// Send a chat completion to the configured provider and return the assistant
/// text together with the provider's `usage` object (for metering).
pub async fn chat_completion(
    state: &AppState,
    system: &str,
    user: &str,
) -> ApiResult<(String, Value)> {
    let api_key = state
        .config
        .chat_api_key
        .as_ref()
        .ok_or_else(|| ApiError::unavailable("Chat API key is not configured"))?;
    let endpoint = format!(
        "{}/chat/completions",
        state.config.chat_base_url.trim_end_matches('/')
    );
    let response = state
        .http
        .post(endpoint)
        .bearer_auth(api_key)
        .json(&json!({
            "model": state.config.chat_model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
        }))
        .send()
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "chat completion request failed");
            ApiError::unavailable("Chat completion request failed")
        })?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        tracing::error!(%status, body = %body, "chat provider returned an error");
        return Err(ApiError::unavailable("Chat provider returned an error"));
    }

    let body: Value = response.json().await.map_err(|err| {
        tracing::error!(error = %err, "failed to decode chat completion response");
        ApiError::unavailable("Invalid chat completion response")
    })?;
    let answer = body
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ApiError::unavailable("Chat completion response contained no assistant message")
        })?;
    let usage = body.get("usage").cloned().unwrap_or_else(|| json!({}));
    Ok((answer.trim().to_string(), usage))
}

/// Answer a question strictly from the supplied context excerpts.
#[allow(dead_code)]
pub async fn chat_answer(
    state: &AppState,
    question: &str,
    contexts: &[String],
) -> ApiResult<String> {
    let excerpts = contexts
        .iter()
        .enumerate()
        .map(|(index, context)| format!("[{}]\n{}", index + 1, context))
        .collect::<Vec<_>>()
        .join("\n\n");
    let system = "You answer questions using only the numbered context excerpts supplied with the question. \
                  Do not use outside knowledge and never invent, guess, or assume facts that are not in the excerpts. \
                  If the excerpts do not contain enough information to answer, reply with exactly: I don't know. \
                  Otherwise be concise and stick to what the excerpts actually say.";
    let user = format!(
        "Context excerpts:\n{excerpts}\n\nQuestion: {question}\n\nAnswer using the excerpts only."
    );
    let (answer, _usage) = chat_completion(state, system, &user).await?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_overlap_and_are_deterministic() {
        let chunks = chunk_text("abcdefghij", 5, 2);
        assert_eq!(chunks, vec!["abcde", "defgh", "ghij"]);
        assert_eq!(chunks, chunk_text("abcdefghij", 5, 2));
    }

    #[test]
    fn blank_chunks_are_skipped() {
        assert!(chunk_text("  \n\t  \n", 4, 1).is_empty());
        assert_eq!(chunk_text("a   b    c", 3, 0), vec!["a", "b", "c"]);
    }

    #[test]
    fn oversized_overlap_cannot_stall_the_cursor() {
        assert_eq!(chunk_text("abcde", 3, 9), vec!["abc", "bcd", "cde"]);
        assert!(chunk_text("abc", 0, 0).is_empty());
    }
}
