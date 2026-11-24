//! Zernio profiles are Simplixin brands. Each brand owns its social accounts.
//! Sync is provider-driven: no profile or account is invented locally.
use crate::{
    error::{ApiError, ApiResult},
    provider::ProviderContext,
    service::{entitlement, outbox},
    state::AppState,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

fn account_status(status: &str) -> &'static str {
    match status {
        "disconnected" => "disconnected",
        "error" => "error",
        "expired" => "expired",
        _ => "active",
    }
}

/// Returns None when the profile is already owned by a different workspace.
async fn upsert_brand(
    pool: &PgPool,
    workspace_id: Uuid,
    provider_code: &str,
    external_profile_id: &str,
    name: &str,
    is_default: bool,
    metadata: Value,
) -> ApiResult<Option<Uuid>> {
    let existing: Option<(Uuid, Uuid)> = sqlx::query_as(
        "select id, workspace_id from public.brands
         where provider_code = $1 and external_profile_id = $2",
    )
    .bind(provider_code)
    .bind(external_profile_id)
    .fetch_optional(pool)
    .await?;

    if let Some((id, owner)) = existing {
        if owner != workspace_id {
            return Ok(None);
        }
        sqlx::query(
            "update public.brands set name = $2, is_default = $3, metadata = $4,
             updated_at = now() where id = $1",
        )
        .bind(id)
        .bind(name)
        .bind(is_default)
        .bind(metadata)
        .execute(pool)
        .await?;
        return Ok(Some(id));
    }

    let id: Uuid = sqlx::query_scalar(
        r#"
        insert into public.brands
          (workspace_id, provider_code, external_profile_id, name, is_default, metadata)
        values ($1, $2, $3, $4, $5, $6)
        on conflict do nothing
        returning id
        "#,
    )
    .bind(workspace_id)
    .bind(provider_code)
    .bind(external_profile_id)
    .bind(name)
    .bind(is_default)
    .bind(metadata)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::conflict("Provider profile is already linked to another workspace"))?;
    Ok(Some(id))
}

async fn upsert_connection(
    pool: &PgPool,
    workspace_id: Uuid,
    brand_id: Uuid,
    user_id: Uuid,
    provider_code: &str,
    external_profile_id: &str,
    display_name: &str,
) -> ApiResult<Uuid> {
    let id: Uuid = sqlx::query_scalar(
        r#"
        insert into public.social_connections
          (workspace_id, provider_code, external_profile_id, brand_id, display_name,
           status, connected_by, connected_at, metadata)
        values ($1, $2, $3, $4, $5, 'active', $6, now(), $7)
        on conflict (provider_code, external_profile_id)
        do update set brand_id = excluded.brand_id,
                      display_name = excluded.display_name,
                      status = 'active',
                      updated_at = now()
        returning id
        "#,
    )
    .bind(workspace_id)
    .bind(provider_code)
    .bind(external_profile_id)
    .bind(brand_id)
    .bind(display_name)
    .bind(user_id)
    .bind(json!({"source": "provider_sync"}))
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Import provider profiles as brands and their accounts under those brands.
/// Individuals are limited to one brand; the rest are reported as skipped.
pub async fn sync_from_provider(
    state: &AppState,
    workspace_id: Uuid,
    user_id: Uuid,
) -> ApiResult<Value> {
    let provider = state.providers.get("zernio")?;
    let ctx = ProviderContext {
        provider_code_override: None,
        workspace_id,
        profile_id: None,
        access_token: None,
    };
    let profiles = provider.list_profiles(&ctx).await?;
    if profiles.is_empty() {
        return Err(ApiError::unavailable("The provider returned no profiles"));
    }

    let decision =
        entitlement::check(&state.pool, user_id, workspace_id, "multiple_brands").await?;
    let multi_brand = decision
        .get("allowed")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let selected: Vec<_> = if multi_brand {
        profiles.clone()
    } else {
        let primary = profiles
            .iter()
            .find(|p| p.is_default)
            .or_else(|| profiles.first())
            .cloned()
            .ok_or_else(|| ApiError::unavailable("No provider profile available"))?;
        vec![primary]
    };
    let skipped = profiles.len() - selected.len();

    let mut brands = 0usize;
    let mut accounts = 0usize;
    let mut conflicts = 0usize;
    for profile in selected {
        if profile.id.is_empty() {
            continue;
        }
        let brand_id = upsert_brand(
            &state.pool,
            workspace_id,
            "zernio",
            &profile.id,
            &profile.name,
            profile.is_default,
            profile.metadata.clone(),
        )
        .await?;
        let Some(brand_id) = brand_id else {
            conflicts += 1;
            continue;
        };
        brands += 1;

        let connection_id = upsert_connection(
            &state.pool,
            workspace_id,
            brand_id,
            user_id,
            "zernio",
            &profile.id,
            &profile.name,
        )
        .await?;

        let account_ctx = ProviderContext {
            provider_code_override: None,
            workspace_id,
            profile_id: Some(profile.id.clone()),
            access_token: None,
        };
        for account in provider.list_accounts(&account_ctx).await? {
            if account.id.is_empty() || account.platform.is_empty() {
                continue;
            }
            sqlx::query(
                r#"
                insert into public.social_accounts
                  (workspace_id, connection_id, provider_code, platform, external_account_id,
                   brand_id, username, display_name, status, metadata)
                values ($1, $2, 'zernio', $3, $4, $5, $6, $7, $8, $9)
                on conflict (workspace_id, provider_code, platform, external_account_id)
                do update set brand_id = excluded.brand_id,
                              username = excluded.username,
                              display_name = excluded.display_name,
                              status = excluded.status,
                              metadata = excluded.metadata,
                              updated_at = now()
                "#,
            )
            .bind(workspace_id)
            .bind(connection_id)
            .bind(&account.platform)
            .bind(account.external_id.unwrap_or(account.id))
            .bind(brand_id)
            .bind(&account.username)
            .bind(&account.display_name)
            .bind(account_status(&account.status))
            .bind(account.metadata)
            .execute(&state.pool)
            .await?;
            accounts += 1;
        }
    }

    outbox::publish(
        &state.pool,
        workspace_id,
        "brand.synced",
        json!({"brands": brands, "accounts": accounts, "skipped_profiles": skipped, "conflicts": conflicts}),
    )
    .await?;

    Ok(json!({
        "synced": true,
        "brands": brands,
        "accounts": accounts,
        "skipped_profiles": skipped,
        "conflicts": conflicts,
        "multi_brand": multi_brand,
        "reason": if multi_brand { "agency_plan" } else { "single_brand_plan" },
    }))
}
