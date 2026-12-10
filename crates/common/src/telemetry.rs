//! Tracing setup and a small OTLP/JSON trace emitter.
//!
//! The subscriber writes structured logs locally. When
//! `OTEL_EXPORTER_OTLP_ENDPOINT` is set, key operations additionally emit an
//! OTLP trace over HTTP/JSON to Jaeger using the already-present `reqwest`
//! dependency — no separate OpenTelemetry SDK is required.

use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

static SERVICE: OnceLock<String> = OnceLock::new();
static ENDPOINT: OnceLock<Option<String>> = OnceLock::new();
static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

/// Initialise rustls and the tracing subscriber once, at binary start-up.
pub fn init_telemetry(service_name: &str) -> Result<(), String> {
    super::init_crypto_provider();
    SERVICE.set(service_name.to_string()).ok();

    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .try_init()
        .map_err(|err| format!("failed to install tracing subscriber: {err}"))?;

    let endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| traces_endpoint(&value));
    if let Some(endpoint) = endpoint.as_ref() {
        tracing::info!(%service_name, %endpoint, "OTLP JSON tracing enabled");
    }
    ENDPOINT.set(endpoint).ok();
    Ok(())
}

/// Emit one span for a key operation. A no-op when no OTLP endpoint is set or
/// no tokio runtime is available (e.g. in unit tests).
pub fn emit_trace(name: &str, attributes: Vec<(&str, String)>) {
    let Some(endpoint) = ENDPOINT.get().and_then(|value| value.as_ref()) else {
        return;
    };
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let service = SERVICE.get().map(String::as_str).unwrap_or("simplixin");
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .expect("failed to build OTLP client")
    });

    let trace_id = uuid::Uuid::new_v4().simple().to_string();
    let span_id = &trace_id[..16];
    let start = now_nanos();
    let end = start + 1_000;
    let attrs: Vec<Value> = attributes
        .iter()
        .map(|(key, value)| json!({"key": key, "value": {"stringValue": value}}))
        .collect();
    let payload = json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [{"key": "service.name", "value": {"stringValue": service}}]
            },
            "scopeSpans": [{
                "scope": {"name": "simplixin"},
                "spans": [{
                    "traceId": trace_id,
                    "spanId": span_id,
                    "name": name,
                    "startTimeUnixNano": start.to_string(),
                    "endTimeUnixNano": end.to_string(),
                    "status": {"code": 1},
                    "attributes": attrs
                }]
            }]
        }]
    });

    let endpoint = endpoint.clone();
    let client = client.clone();
    let name = name.to_string();
    tokio::spawn(async move {
        if let Err(err) = client.post(&endpoint).json(&payload).send().await {
            tracing::debug!(error = %err, %name, "OTLP export failed");
        }
    });
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

/// Jaeger's OTLP/gRPC port is 4317; the HTTP/JSON receiver is 4318.
fn traces_endpoint(raw: &str) -> String {
    let base = raw.trim_end_matches('/');
    if base.ends_with("/v1/traces") {
        return base.to_string();
    }
    if base.ends_with(":4317") {
        let host = base.trim_end_matches(":4317");
        return format!("{host}:4318/v1/traces");
    }
    format!("{base}/v1/traces")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_grpc_endpoint_to_http_json() {
        assert_eq!(
            traces_endpoint("http://jaeger:4317"),
            "http://jaeger:4318/v1/traces"
        );
        assert_eq!(
            traces_endpoint("http://jaeger:4318"),
            "http://jaeger:4318/v1/traces"
        );
        assert_eq!(
            traces_endpoint("http://jaeger:4318/v1/traces"),
            "http://jaeger:4318/v1/traces"
        );
    }
}
