//! OpenAPI document generated from the endpoint catalog in the roadmap.
use serde_json::{Value, json};

pub fn document() -> Value {
    let mut paths = serde_json::Map::new();
    let endpoints: &[(&str, &[&str], &str)] = &[
        (
            "/v1/auth/register",
            &["post"],
            "Register with email/password",
        ),
        ("/v1/auth/login", &["post"], "Password login"),
        ("/v1/auth/refresh", &["post"], "Rotate refresh token"),
        ("/v1/auth/logout", &["post"], "Revoke refresh session"),
        (
            "/v1/auth/me",
            &["get"],
            "Current user, profile and memberships",
        ),
        (
            "/v1/auth/verify-email",
            &["post"],
            "Consume verification token",
        ),
        (
            "/v1/auth/forgot-password",
            &["post"],
            "Send password reset email",
        ),
        ("/v1/auth/reset-password", &["post"], "Set a new password"),
        ("/v1/workspaces", &["get", "post"], "List/create workspaces"),
        (
            "/v1/workspaces/{id}",
            &["get", "patch", "delete"],
            "Workspace detail",
        ),
        ("/v1/posts", &["get", "post"], "Posts"),
        ("/v1/posts/{id}", &["get", "patch", "delete"], "Post detail"),
        ("/v1/media/presign", &["post"], "R2 presigned upload URL"),
        (
            "/v1/entitlements",
            &["get"],
            "Resolved workspace entitlements",
        ),
        ("/v1/usage", &["post"], "Idempotent usage record"),
        (
            "/v1/webhooks/zernio",
            &["post"],
            "HMAC-verified provider webhook",
        ),
        ("/mcp", &["post"], "MCP Streamable HTTP"),
        ("/health", &["get"], "Liveness"),
        ("/ready", &["get"], "Readiness"),
    ];
    for (path, methods, summary) in endpoints {
        let mut item = serde_json::Map::new();
        for method in *methods {
            item.insert(
                (*method).to_string(),
                json!({
                    "summary": summary,
                    "responses": {"200": {"description": "Success"}, "400": {"description": "Error"}}
                }),
            );
        }
        paths.insert(path.to_string(), Value::Object(item));
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Simplixin API",
            "version": "0.1.0",
            "description": "Rust replacement for the Supabase backend. Full catalog: docs/rust-neon-server-roadmap.md §5."
        },
        "servers": [{"url": "/"}],
        "paths": paths,
        "components": {
            "securitySchemes": {"bearerAuth": {"type": "http", "scheme": "bearer", "bearerFormat": "JWT"}},
            "schemas": {
                "Error": {
                    "type": "object",
                    "properties": {
                        "error": {"type": "string"},
                        "code": {"type": "string"},
                        "details": {"type": "object"}
                    },
                    "required": ["error", "code"]
                }
            }
        },
        "security": [{"bearerAuth": []}]
    })
}
