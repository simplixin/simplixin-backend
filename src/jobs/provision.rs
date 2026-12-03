//! Provision the workspace's first Zernio profile (brand) after signup.
//! Scheduled as a durable job because Zernio limits profile creation.

use crate::{
    error::{ApiError, ApiResult},
    provider::ProviderContext,
    service::outbox,
    state::AppState,
};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) async fn provision_brand_profile(state: &AppState, payload: &Value) -> ApiResult<Value> {
    let workspace_id = payload
        .get("workspace_id")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Uuid>().ok())
        .ok_or_else(|| ApiError::bad_request("provision job requires workspace_id"))?;
    let user_id = payload
        .get("user_id")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Uuid>().ok())
        .ok_or_else(|| ApiError::bad_request("provision job requires user_id"))?;
    let brand_name = payload
        .get("brand_name")
        .and_then(Value::as_str)
        .unwrap_or("Default")
        .to_string();

    // Idempotent: a retry never creates a second brand/profile.
    let existing: Option<Uuid> = sqlx::query_scalar(
        "select id from public.brands
          where workspace_id = $1 and external_profile_id is not null limit 1",
    )
    .bind(workspace_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(id) = existing {
        return Ok(json!({"brand_id": id, "status": "already_provisioned"}));
    }

    let ctx = ProviderContext {
        provider_code_override: None,
        workspace_id,
        profile_id: None,
        access_token: None,
    };
    let idempotency_key = format!("profile-provision:{workspace_id}");
    let profile = state
        .providers
        .default_provider()
        .create_profile(
            &ctx,
            &brand_name,
            &workspace_id.to_string(),
            &idempotency_key,
        )
        .await?;
    let profile_id = profile
        .get("_id")
        .or_else(|| profile.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::internal("Zernio profile response contained no id"))?
        .to_string();

    let brand_id: Uuid = sqlx::query_scalar(
        r#"insert into public.brands
              (workspace_id, provider_code, external_profile_id, name, is_default, metadata)
           values ($1, 'zernio', $2, $3, true, $4)
           on conflict (workspace_id, provider_code, external_profile_id) do nothing
           returning id"#,
    )
    .bind(workspace_id)
    .bind(profile_id.as_str())
    .bind(brand_name.as_str())
    .bind(&profile)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::conflict("Brand for this profile already exists"))?;

    sqlx::query(
        r#"insert into public.social_connections
              (workspace_id, provider_code, external_profile_id, brand_id, display_name,
               status, connected_by, connected_at, metadata)
           values ($1, 'zernio', $2, $3, $4, 'active', $5, now(), $6)
           on conflict (provider_code, external_profile_id) do nothing"#,
    )
    .bind(workspace_id)
    .bind(profile_id.as_str())
    .bind(brand_id)
    .bind(brand_name.as_str())
    .bind(user_id)
    .bind(json!({"source": "onboarding"}))
    .execute(&state.pool)
    .await?;

    outbox::publish(
        &state.pool,
        workspace_id,
        "brand.provisioned",
        json!({"brand_id": brand_id, "profile_id": profile_id}),
    )
    .await?;

    Ok(json!({
        "brand_id": brand_id,
        "profile_id": profile_id,
        "status": "provisioned",
    }))
}
