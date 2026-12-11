//! Lightweight Prometheus text-format metrics shared by all services.
//! No extra runtime dependency: counters live in-process and each service
//! exposes them on `/metrics` for Prometheus to scrape.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Instant;

static METRICS: OnceLock<Metrics> = OnceLock::new();
static STARTED: OnceLock<Instant> = OnceLock::new();

pub fn metrics() -> &'static Metrics {
    STARTED.get_or_init(Instant::now);
    METRICS.get_or_init(Metrics::default)
}

#[derive(Default)]
pub struct Metrics {
    counters: Mutex<HashMap<String, u64>>,
}

impl Metrics {
    fn inc(&self, key: String) {
        let mut counters = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        *counters.entry(key).or_insert(0) += 1;
    }

    /// Record an HTTP request. Path segments that look like ids are collapsed
    /// so the label set stays bounded.
    pub fn record_http(&self, method: &str, path: &str, status: u16) {
        let path = normalize_path(path);
        self.inc(format!(
            "simplixin_http_requests_total{{method=\"{}\",path=\"{}\",status=\"{}\"}}",
            escape(method),
            escape(&path),
            status
        ));
    }

    pub fn record_job(&self, definition: &str, outcome: &str) {
        self.inc(format!(
            "simplixin_jobs_total{{definition=\"{}\",outcome=\"{}\"}}",
            escape(definition),
            escape(outcome)
        ));
    }

    pub fn record_dispatch(&self, service: &str) {
        self.inc(format!(
            "simplixin_redis_dispatched_total{{service=\"{}\"}}",
            escape(service)
        ));
    }

    pub fn record_reclaim(&self, service: &str) {
        self.inc(format!(
            "simplixin_redis_reclaimed_total{{service=\"{}\"}}",
            escape(service)
        ));
    }

    /// Render a Prometheus exposition payload.
    pub fn render(&self, service: &str) -> String {
        let uptime = STARTED.get_or_init(Instant::now).elapsed().as_secs_f64();
        let mut out = String::new();
        out.push_str("# HELP simplixin_http_requests_total HTTP requests handled.\n");
        out.push_str("# TYPE simplixin_http_requests_total counter\n");
        out.push_str("# HELP simplixin_jobs_total Job executions by definition and outcome.\n");
        out.push_str("# TYPE simplixin_jobs_total counter\n");
        out.push_str("# HELP simplixin_redis_dispatched_total Jobs published to Redis.\n");
        out.push_str("# TYPE simplixin_redis_dispatched_total counter\n");
        out.push_str("# HELP simplixin_redis_reclaimed_total Stale Redis entries reclaimed.\n");
        out.push_str("# TYPE simplixin_redis_reclaimed_total counter\n");
        out.push_str(&format!(
            "# HELP simplixin_up Service liveness.\n# TYPE simplixin_up gauge\nsimplixin_up{{service=\"{}\"}} 1\n",
            escape(service)
        ));
        out.push_str(&format!(
            "# HELP simplixin_uptime_seconds Seconds since process start.\n# TYPE simplixin_uptime_seconds gauge\nsimplixin_uptime_seconds{{service=\"{}\"}} {uptime:.3}\n",
            escape(service)
        ));
        let counters = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        let mut keys: Vec<_> = counters.keys().collect();
        keys.sort_unstable();
        for key in keys {
            out.push_str(&format!("{} {}\n", key, counters[key]));
        }
        out
    }
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn normalize_path(path: &str) -> String {
    let is_id = |segment: &str| {
        !segment.is_empty()
            && (segment.chars().all(|c| c.is_ascii_digit())
                || (segment.len() == 36
                    && segment.chars().all(|c| c.is_ascii_hexdigit() || c == '-')))
    };
    path.split('/')
        .map(|segment| if is_id(segment) { ":id" } else { segment })
        .collect::<Vec<_>>()
        .join("/")
}

/// axum middleware that records the method, normalized path and status of every
/// response. Uses the process-wide registry, so it needs no router state.
#[tracing::instrument(name = "http.request", skip_all, fields(
    otel.kind = "server",
    http.method = tracing::field::Empty,
    http.route = tracing::field::Empty,
    http.status_code = tracing::field::Empty
))]
pub async fn track_http_metrics(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let span = tracing::Span::current();
    span.record("http.method", method.as_str());
    span.record("http.route", path.as_str());
    let response = next.run(request).await;
    let status = response.status().as_u16();
    span.record("http.status_code", status);
    metrics().record_http(method.as_str(), &path, status);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_ids_in_paths() {
        assert_eq!(normalize_path("/v1/users/123/posts"), "/v1/users/:id/posts");
        assert_eq!(
            normalize_path("/v1/workspaces/550e8400-e29b-41d4-a716-446655440000/brands"),
            "/v1/workspaces/:id/brands"
        );
        assert_eq!(normalize_path("/health"), "/health");
    }

    #[test]
    fn renders_prometheus_payload() {
        let m = Metrics::default();
        m.record_job("publish_social_post", "succeeded");
        let body = m.render("api");
        assert!(body.contains("simplixin_up{service=\"api\"} 1"));
        assert!(body.contains(
            "simplixin_jobs_total{definition=\"publish_social_post\",outcome=\"succeeded\"} 1"
        ));
    }
}
