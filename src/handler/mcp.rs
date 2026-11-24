//! JSON-RPC 2.0 / Streamable HTTP transport for the MCP tool surface.
//!
//! The MCP spec permits a direct JSON response in place of an SSE stream when
//! the client advertises `Accept: text/event-stream, application/json`, so a
//! single `application/json` response is always returned here. Tool calls are
//! authenticated with the same `AuthUser` extractor as the REST API; the
//! workspace is resolved from the `x-simplixin-workspace` header through
//! `tenancy::resolve` and is never taken from tool arguments.

use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    mcp::{self, Permission},
    service::{entitlement, tenancy},
    state::AppState,
};
use axum::{Json, extract::State, http::HeaderMap};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const WORKSPACE_HEADER: &str = "x-simplixin-workspace";

pub async fn mcp_post(
    State(state): State<AppState>,
    user: AuthUser,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let requested = headers
        .get(WORKSPACE_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            Uuid::parse_str(value)
                .map_err(|_| ApiError::bad_request("Invalid x-simplixin-workspace header"))
        })
        .transpose()?;

    let access = tenancy::resolve(&state.pool, user.id, requested).await?;
    entitlement::require(&state.pool, user.id, access.workspace_id, "mcp").await?;

    Ok(Json(handle_rpc(&state.pool, &user, &access, body).await))
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()},
    })
}

async fn handle_rpc(
    pool: &PgPool,
    user: &AuthUser,
    access: &tenancy::WorkspaceAccess,
    body: Value,
) -> Value {
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = match body.get("method").and_then(Value::as_str) {
        Some(method) => method,
        None => return rpc_error(id, -32602, "Missing 'method'"),
    };

    match method {
        "initialize" => rpc_result(
            id,
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "simplixin-mcp", "version": "0.1.0"},
            }),
        ),
        "notifications/initialized" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(
            id,
            json!({
                "tools": mcp::TOOLS
                    .iter()
                    .map(|tool| {
                        json!({
                            "name": tool.name,
                            "description": tool.description,
                            "inputSchema": {
                                "type": "object",
                                "properties": {},
                                "additionalProperties": true,
                            },
                        })
                    })
                    .collect::<Vec<_>>(),
            }),
        ),
        "tools/call" => call_tool(pool, user, access, id, body.get("params")).await,
        other => rpc_error(id, -32601, format!("Method not found: {other}")),
    }
}

async fn call_tool(
    pool: &PgPool,
    user: &AuthUser,
    access: &tenancy::WorkspaceAccess,
    id: Value,
    params: Option<&Value>,
) -> Value {
    let params = match params {
        Some(params) if params.is_object() => params,
        _ => return rpc_error(id, -32602, "Invalid params"),
    };
    let name = match params.get("name").and_then(Value::as_str) {
        Some(name) => name,
        None => return rpc_error(id, -32602, "Missing tool 'name'"),
    };
    let tool = match mcp::find_tool(name) {
        Some(tool) => tool,
        None => return rpc_error(id, -32602, format!("Unknown tool: {name}")),
    };
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(args) if args.is_object() => args.clone(),
        Some(_) => return rpc_error(id, -32602, "'arguments' must be an object"),
    };

    // Action tools are restricted to workspace admins. The check happens
    // before execution so no side effect is attempted by a restricted caller.
    let outcome = if tool.permission == Permission::Action && !access.admin() {
        Err(ApiError::forbidden(
            "This tool requires workspace owner or admin role",
        ))
    } else {
        mcp::execute_tool(pool, user.id, access, tool, &args).await
    };

    // Every resolved tools/call is audited, including permission failures and
    // tool errors. Errors in the audit write fail the RPC rather than silently
    // dropping the audit record.
    let status = if outcome.is_ok() {
        "succeeded"
    } else {
        "failed"
    };
    let metadata = json!({
        "permission": tool.permission,
        "status": status,
        "domain": tool.name.split('-').next().unwrap_or(tool.name),
    });
    let audit = sqlx::query(
        r#"insert into public.audit_logs
               (workspace_id, organization_id, actor_id, action,
                entity_type, entity_id, metadata)
           values ($1, $2, $3, $4, 'mcp_tool_call', $5, $6)"#,
    )
    .bind(access.workspace_id)
    .bind(access.organization_id)
    .bind(user.id)
    .bind(format!("mcp.tool.{}", tool.name))
    .bind(tool.name)
    .bind(&metadata)
    .execute(pool)
    .await;
    if let Err(error) = audit {
        return rpc_error(id, -32603, error.to_string());
    }

    match outcome {
        Ok(value) => rpc_result(
            id,
            json!({
                "content": [{"type": "text", "text": value.to_string()}],
                "isError": false,
            }),
        ),
        Err(error) => rpc_error(id, -32603, error.body.error),
    }
}
