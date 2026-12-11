//! Process-wide tracing setup. With `OTEL_EXPORTER_OTLP_ENDPOINT` set, spans
//! are exported through the OpenTelemetry SDK over OTLP/gRPC to Jaeger.

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{SpanExporter, WithExportConfig};
use opentelemetry_sdk::Resource;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Initialise rustls and tracing once, at the start of every service binary.
pub fn init_telemetry(service_name: &str) -> Result<(), String> {
    super::init_crypto_provider();

    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let fmt = tracing_subscriber::fmt::layer();

    match std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT") {
        Ok(endpoint) if !endpoint.trim().is_empty() => {
            let exporter = SpanExporter::builder()
                .with_tonic()
                .with_endpoint(endpoint.trim().to_string())
                .build()
                .map_err(|err| format!("failed to build OTLP span exporter: {err}"))?;
            let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
                .with_resource(
                    Resource::builder()
                        .with_service_name(service_name.to_string())
                        .build(),
                )
                .with_batch_exporter(exporter)
                .build();
            let tracer = provider.tracer("simplixin");
            opentelemetry::global::set_tracer_provider(provider);
            tracing::info!(%service_name, %endpoint, "OTLP tracing enabled");
            tracing_subscriber::registry()
                .with(filter)
                .with(fmt)
                .with(tracing_opentelemetry::layer().with_tracer(tracer))
                .try_init()
                .map_err(|err| format!("failed to install tracing subscriber: {err}"))?;
        }
        _ => {
            tracing_subscriber::registry()
                .with(filter)
                .with(fmt)
                .try_init()
                .map_err(|err| format!("failed to install tracing subscriber: {err}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_name_is_valid_resource_attribute() {
        let resource = Resource::builder().with_service_name("api").build();
        let name = resource
            .get(&opentelemetry::Key::new("service.name"))
            .map(|value| value.as_str().to_string());
        assert_eq!(name.as_deref(), Some("api"));
    }
}
