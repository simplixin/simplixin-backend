//! Durable executor for studio workflows saved from the React Flow canvas.
//! The graph contract mirrors `lib/workflows/*` in the Next.js frontend.

use crate::{
    error::{ApiError, ApiResult},
    provider::{ProviderContext, PublishDestination, PublishRequest},
    state::AppState,
};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct StepResult {
    node_id: String,
    kind: String,
    status: &'static str,
    message: String,
    duration_ms: u64,
}

/// Replace `{{variables.x}}`, `{{json variables.x}}` and `{{node.value}}`
/// placeholders from the current variable scope. Unknown paths resolve to an
/// empty string rather than failing the whole run.
fn interpolate(template: &str, variables: &Value) -> String {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            output.push_str(&rest[start..]);
            return output;
        };
        let expression = after[..end].trim();
        let (as_json, path) = match expression.strip_prefix("json ") {
            Some(path) => (true, path.trim()),
            None => (false, expression),
        };
        let path = path
            .strip_prefix("variables.")
            .or_else(|| path.strip_prefix('$'))
            .unwrap_or(path);
        let mut cursor = variables;
        for segment in path.split('.') {
            cursor = cursor.get(segment).unwrap_or(&Value::Null);
        }
        let rendered = if as_json {
            cursor.to_string()
        } else {
            match cursor {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            }
        };
        output.push_str(&rendered);
        rest = &after[end + 2..];
    }
    output.push_str(rest);
    output
}

fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' || first == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn edge_targets<'a>(edges: &'a Value, source: &str) -> Vec<&'a str> {
    edges
        .as_array()
        .into_iter()
        .flatten()
        .filter(|edge| edge.get("source").and_then(Value::as_str) == Some(source))
        .filter_map(|edge| edge.get("target").and_then(Value::as_str))
        .collect()
}

fn node_by_id<'a>(nodes: &'a Value, id: &str) -> Option<&'a Value> {
    nodes
        .as_array()?
        .iter()
        .find(|node| node.get("id").and_then(Value::as_str) == Some(id))
}

fn node_config(node: &Value) -> Value {
    node.get("data")
        .and_then(|data| data.get("config"))
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn config_string(config: &Value, key: &str) -> String {
    config
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

async fn social_action(
    state: &AppState,
    workspace_id: Uuid,
    config: &Value,
    input: &Value,
) -> ApiResult<Value> {
    let account_id = config_string(config, "accountId");
    let account_uuid: Uuid = account_id
        .parse()
        .map_err(|_| ApiError::validation("social_action requires a valid accountId"))?;
    let account: (String, Uuid, String) = sqlx::query_as(
        r#"select sa.provider_code, sa.connection_id, sa.external_account_id
             from public.social_accounts sa
            where sa.id = $1 and sa.workspace_id = $2 and sa.status = 'active'"#,
    )
    .bind(account_uuid)
    .bind(workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Social account not found"))?;
    let profile_id: Option<String> = sqlx::query_scalar(
        "select external_profile_id from public.social_connections where id = $1 and workspace_id = $2",
    )
    .bind(account.1)
    .bind(workspace_id)
    .fetch_optional(&state.pool)
    .await?;
    let ctx = ProviderContext {
        provider_code_override: Some(account.0.clone()),
        workspace_id,
        profile_id,
        access_token: None,
    };
    let provider = state.providers.get(&account.0)?;
    let operation = config_string(config, "operation");
    match operation.as_str() {
        "publish" | "schedule" => {
            let content = config_string(config, "content");
            let content = if content.is_empty() {
                input
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            } else {
                content
            };
            let scheduled_at = if operation == "schedule" {
                Some(
                    config
                        .get("scheduledAt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                )
                .filter(|value| !value.is_empty())
            } else {
                None
            };
            let request = PublishRequest {
                post_id: None,
                workspace_id,
                content,
                destinations: vec![PublishDestination {
                    account_id: account.2,
                    platform: Some(config_string(config, "platform")),
                    content_type: None,
                    content: None,
                    metadata: json!({"source": "workflow"}),
                }],
                media_urls: Vec::new(),
                scheduled_at,
                idempotency_key: config_string(config, "idempotencyKey"),
                metadata: json!({"source": "workflow"}),
            };
            if request.idempotency_key.is_empty() {
                return Err(ApiError::validation(
                    "social_action publish requires an idempotencyKey",
                ));
            }
            let result = provider.publish(&ctx, &request).await?;
            serde_json::to_value(result).map_err(|e| ApiError::internal(e.to_string()))
        }
        "list_posts" => {
            let posts = provider.list_posts(&ctx, None, None).await?;
            Ok(json!({"posts": posts}))
        }
        "analytics" => provider.get_analytics(&ctx, &json!({})).await,
        other => Err(ApiError::validation(format!(
            "unknown social_action operation: {other}"
        ))),
    }
}

pub(crate) async fn run_workflow(state: &AppState, payload: &Value) -> ApiResult<Value> {
    let workspace_id = payload
        .get("workspace_id")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Uuid>().ok())
        .ok_or_else(|| ApiError::bad_request("workflow job requires workspace_id"))?;
    let workflow_id = payload
        .get("workflow_id")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Uuid>().ok())
        .ok_or_else(|| ApiError::bad_request("workflow job requires workflow_id"))?;
    let execution_id = payload
        .get("execution_id")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Uuid>().ok())
        .ok_or_else(|| ApiError::bad_request("workflow job requires execution_id"))?;

    let workflow: (Value, Value) = sqlx::query_as(
        "select nodes, edges from public.workflows where id = $1 and workspace_id = $2",
    )
    .bind(workflow_id)
    .bind(workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Workflow not found"))?;
    let (nodes, edges) = workflow;

    let mut variables = payload.get("input").cloned().unwrap_or_else(|| json!({}));
    if !variables.is_object() {
        variables = json!({});
    }
    let mut steps: Vec<StepResult> = Vec::new();
    let mut visited = std::collections::HashSet::new();
    let mut queue: Vec<String> = nodes
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| node.get("type").and_then(Value::as_str) == Some("manual_trigger"))
        .filter_map(|node| node.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();

    let mut failure: Option<String> = None;
    while let Some(node_id) = queue.pop() {
        if !visited.insert(node_id.clone()) {
            continue;
        }
        let Some(node) = node_by_id(&nodes, &node_id) else {
            continue;
        };
        let kind = node
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let config = node_config(node);
        let started = std::time::Instant::now();
        let (status, message, output): (&'static str, String, Value) = match kind {
            "initial" | "manual_trigger" => ("success", "trigger reached".to_string(), json!({})),
            "delay" => {
                let raw_ms = config_string(&config, "milliseconds")
                    .parse::<u64>()
                    .unwrap_or(0)
                    .min(60_000);
                tokio::time::sleep(Duration::from_millis(raw_ms)).await;
                ("success", format!("delayed {raw_ms}ms"), json!({}))
            }
            "http_request" => {
                let method = config_string(&config, "method");
                let method = method.to_uppercase();
                let endpoint = interpolate(&config_string(&config, "endpoint"), &variables);
                let body_raw = config_string(&config, "body");
                let body = if body_raw.is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(&interpolate(&body_raw, &variables))
                        .unwrap_or_else(|_| json!({}))
                };
                let mut request = state
                    .http
                    .request(method.parse().unwrap_or(reqwest::Method::GET), &endpoint);
                if matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
                    request = request.json(&body);
                }
                match request.send().await {
                    Ok(response) => {
                        let status_code = response.status().as_u16();
                        let text = response.text().await.unwrap_or_default();
                        let data = serde_json::from_str(&text)
                            .unwrap_or_else(|_| Value::String(text.clone()));
                        (
                            "success",
                            format!("HTTP {status_code}"),
                            json!({"httpResponse": {"status": status_code, "data": data}}),
                        )
                    }
                    Err(error) => ("error", error.to_string(), json!({})),
                }
            }
            "social_action" => {
                match social_action(state, workspace_id, &config, &variables).await {
                    Ok(value) => ("success", "provider call succeeded".to_string(), value),
                    Err(error) => ("error", error.body.error, json!({})),
                }
            }
            other => ("error", format!("unknown node kind: {other}"), json!({})),
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        if status == "error" {
            failure = Some(message.clone());
        }
        let variable_name = config_string(&config, "variableName");
        let result_variable = config_string(&config, "resultVariable");
        let target = if !variable_name.is_empty() {
            variable_name
        } else {
            result_variable
        };
        if !target.is_empty() && identifier(&target) {
            variables
                .as_object_mut()
                .expect("variables is an object")
                .insert(target, output);
        }
        steps.push(StepResult {
            node_id,
            kind: kind.to_string(),
            status,
            message,
            duration_ms,
        });

        if status == "error" {
            break;
        }

        let mut next = edge_targets(&edges, &steps.last().expect("step exists").node_id);
        next.reverse();
        queue.extend(next.into_iter().map(str::to_string));
    }

    let status = if failure.is_some() {
        "failed"
    } else {
        "success"
    };
    let steps_value: Vec<Value> = steps
        .into_iter()
        .map(|step| {
            json!({
                "nodeId": step.node_id,
                "kind": step.kind,
                "status": step.status,
                "message": step.message,
                "durationMs": step.duration_ms,
            })
        })
        .collect();
    let output = json!({
        "status": status,
        "variables": variables,
        "steps": steps_value,
        "error": failure,
    });
    sqlx::query(
        r#"update public.workflow_executions
              set status = $2, output = $3, error = $4, finished_at = now()
            where id = $1 and workspace_id = $5"#,
    )
    .bind(execution_id)
    .bind(status)
    .bind(&output)
    .bind(failure.as_deref())
    .bind(workspace_id)
    .execute(&state.pool)
    .await?;

    Ok(output)
}
