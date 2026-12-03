//! Email/password auth with JWT access tokens and rotating DB refresh sessions.
use crate::{
    auth::{AuthUser, password},
    email::{EmailMessage, templates::BareboneContext},
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct RegisterPayload {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub name: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Debug, Deserialize)]
pub struct LoginPayload {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct RefreshPayload {
    pub refresh_token: String,
}

#[derive(Debug, Deserialize)]
pub struct EmailPayload {
    pub email: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub redirect_to: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct VerifyPayload {
    pub token: String,
}

#[derive(Debug, Deserialize)]
pub struct ResetPayload {
    pub token: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub user: UserView,
}

#[derive(Debug, Serialize)]
pub struct UserView {
    pub id: Uuid,
    pub email: String,
    pub email_verified: bool,
    pub profile: Value,
    pub memberships: Vec<Value>,
}

#[allow(clippy::too_many_arguments)]
fn templated_message(
    state: &AppState,
    template: &str,
    to: &str,
    subject: &str,
    greeting: &str,
    heading: &str,
    message: &str,
    action_url: &str,
    action_text: &str,
    footer: &str,
    idempotency_key: String,
) -> ApiResult<EmailMessage> {
    let (html, text) = state.email.renderer().render(
        template,
        &BareboneContext {
            subject,
            preview: subject,
            to,
            greeting,
            heading,
            message,
            action_url,
            action_text,
            footer,
        },
    )?;
    Ok(EmailMessage {
        to: vec![to.to_string()],
        subject: subject.to_string(),
        html,
        text: Some(text),
        idempotency_key: Some(idempotency_key),
        ..Default::default()
    })
}

fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn random_token() -> String {
    Uuid::new_v4().to_string().replace('-', "") + &Uuid::new_v4().to_string().replace('-', "")
}

fn slug_from(email: &str) -> String {
    let base = email
        .split('@')
        .next()
        .unwrap_or("user")
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "user" } else { base };
    format!("{}-{}", base, &Uuid::new_v4().to_string()[..8])
}

fn validate_email(email: &str) -> ApiResult<()> {
    if !email.contains('@') || email.len() > 255 || email.starts_with('@') {
        return Err(ApiError::validation("Invalid email address"));
    }
    Ok(())
}

fn validate_password(password: &str) -> ApiResult<()> {
    if password.len() < 8 {
        return Err(ApiError::validation(
            "Password must be at least 8 characters",
        ));
    }
    Ok(())
}

async fn issue_session(
    state: &AppState,
    user_id: Uuid,
    email: &str,
    user_agent: Option<&str>,
    ip: Option<&str>,
) -> ApiResult<AuthResponse> {
    let access = state.keys.issue(user_id, email)?;
    let refresh = random_token();
    let expires = OffsetDateTime::now_utc() + time::Duration::days(state.config.refresh_ttl_days);
    sqlx::query(
        r#"insert into private.refresh_sessions (user_id, token_hash, user_agent, ip, expires_at)
           values ($1, $2, $3, $4::inet, $5)"#,
    )
    .bind(user_id)
    .bind(hash_token(&refresh))
    .bind(user_agent)
    .bind(
        ip.and_then(|value| value.parse::<std::net::IpAddr>().ok())
            .map(|v| v.to_string()),
    )
    .bind(expires)
    .execute(&state.pool)
    .await?;
    Ok(AuthResponse {
        access_token: access,
        refresh_token: refresh,
        token_type: "Bearer",
        expires_in: state.config.jwt_ttl_seconds,
        user: load_user_view(&state.pool, user_id).await?,
    })
}

async fn load_user_view(pool: &PgPool, user_id: Uuid) -> ApiResult<UserView> {
    let row: (String, Option<OffsetDateTime>, Value) = sqlx::query_as(
        r#"select u.email, u.email_verified_at,
                  coalesce((select to_jsonb(p) from public.profiles p where p.id = u.id), '{}'::jsonb)
           from auth.users u where u.id = $1"#,
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    let memberships: Vec<Value> = sqlx::query_scalar(
        r#"select jsonb_build_object('workspace_id', w.id, 'name', w.name, 'role', m.role)
           from public.workspace_members m join public.workspaces w on w.id = m.workspace_id
           where m.user_id = $1 and m.status = 'active' order by w.created_at"#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(UserView {
        id: user_id,
        email: row.0,
        email_verified: row.1.is_some(),
        profile: row.2,
        memberships,
    })
}

pub async fn register(
    State(state): State<AppState>,
    Json(payload): Json<RegisterPayload>,
) -> ApiResult<Json<AuthResponse>> {
    validate_email(&payload.email)?;
    validate_password(&payload.password)?;
    let password_hash = password::hash_password(&payload.password)?;
    let display_name = payload
        .name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| {
            payload
                .email
                .split('@')
                .next()
                .unwrap_or("User")
                .to_string()
        });
    let slug = slug_from(&payload.email);

    let mut tx = state.pool.begin().await?;
    sqlx::query("select set_config('app.user_id', $1, true)")
        .bind(Uuid::new_v4().to_string())
        .execute(&mut *tx)
        .await?;
    let user_id: Uuid = sqlx::query_scalar(
        "insert into auth.users (email, encrypted_password) values ($1, $2) returning id",
    )
    .bind(payload.email.to_lowercase())
    .bind(password_hash)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("select set_config('app.user_id', $1, true)")
        .bind(user_id.to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into public.profiles (id, display_name) values ($1, $2)")
        .bind(user_id)
        .bind(&display_name)
        .execute(&mut *tx)
        .await?;
    let org_id: Uuid = sqlx::query_scalar(
        "insert into public.organizations (owner_id, name, slug) values ($1, $2, $3) returning id",
    )
    .bind(user_id)
    .bind(format!("{display_name}'s organization"))
    .bind(format!("org-{slug}"))
    .fetch_one(&mut *tx)
    .await?;
    let workspace_id: Uuid = sqlx::query_scalar(
        "insert into public.workspaces (organization_id, name, slug) values ($1, $2, $3) returning id",
    )
    .bind(org_id)
    .bind("My Workspace")
    .bind(slug)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let token = random_token();
    sqlx::query(
        "insert into private.email_tokens (token_hash, user_id, kind, expires_at)
         values ($1, $2, 'verify', now() + interval '24 hours')",
    )
    .bind(hash_token(&token))
    .bind(user_id)
    .execute(&state.pool)
    .await?;
    let verify_url = format!(
        "{}/auth/verify-email?token={token}",
        state.config.app_base_url.trim_end_matches('/')
    );
    let message = templated_message(
        &state,
        "verify_email",
        &payload.email,
        "Verify your Simplixin email",
        &format!("Hi {},", display_name),
        "Verify your email",
        "Confirm your address to finish setting up your workspace.",
        &verify_url,
        "Verify email",
        "If you did not request this, you can ignore this email.",
        format!("verify-{user_id}"),
    )?;
    state.email.send(message).await?;

    // Onboarding profile creation is scheduled, not inline: Zernio limits
    // profile creation and the durable job provides retries/idempotency.
    let idempotency_key = format!("provision-profile:{workspace_id}");
    if let Err(error) = crate::jobs::enqueue(
        &state.pool,
        workspace_id,
        "provision_brand_profile",
        &idempotency_key,
        serde_json::json!({
            "workspace_id": workspace_id,
            "user_id": user_id,
            "brand_name": "Default",
        }),
    )
    .await
    {
        tracing::warn!(?error, "could not schedule brand profile provisioning");
    }

    let response = issue_session(&state, user_id, &payload.email, None, None).await?;
    Ok(Json(response))
}

pub async fn login(
    State(state): State<AppState>,
    Json(payload): Json<LoginPayload>,
) -> ApiResult<Json<AuthResponse>> {
    let row: Option<(Uuid, String, String)> =
        sqlx::query_as("select id, email, encrypted_password from auth.users where email = $1")
            .bind(payload.email.to_lowercase())
            .fetch_optional(&state.pool)
            .await?;
    let (user_id, email, stored_hash) =
        row.ok_or_else(|| ApiError::unauthorized("Invalid credentials"))?;
    if !password::verify_password(&payload.password, &stored_hash) {
        return Err(ApiError::unauthorized("Invalid credentials"));
    }
    let response = issue_session(&state, user_id, &email, None, None).await?;
    Ok(Json(response))
}

pub async fn refresh(
    State(state): State<AppState>,
    Json(payload): Json<RefreshPayload>,
) -> ApiResult<Json<AuthResponse>> {
    let user_id: Uuid = sqlx::query_scalar(
        r#"update private.refresh_sessions set revoked_at = now()
           where token_hash = $1 and revoked_at is null and expires_at > now()
           returning user_id"#,
    )
    .bind(hash_token(&payload.refresh_token))
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::unauthorized("Invalid or expired refresh token"))?;
    let email: String = sqlx::query_scalar("select email from auth.users where id = $1")
        .bind(user_id)
        .fetch_one(&state.pool)
        .await?;
    let response = issue_session(&state, user_id, &email, None, None).await?;
    Ok(Json(response))
}

pub async fn logout(
    State(state): State<AppState>,
    Json(payload): Json<RefreshPayload>,
) -> ApiResult<axum::http::StatusCode> {
    sqlx::query("update private.refresh_sessions set revoked_at = now() where token_hash = $1")
        .bind(hash_token(&payload.refresh_token))
        .execute(&state.pool)
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn me(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<UserView>> {
    Ok(Json(load_user_view(&state.pool, user.id).await?))
}

pub async fn verify_email(
    State(state): State<AppState>,
    Json(payload): Json<VerifyPayload>,
) -> ApiResult<Json<Value>> {
    let user_id: Uuid = sqlx::query_scalar(
        r#"update private.email_tokens set consumed_at = now()
           where token_hash = $1 and kind = 'verify' and consumed_at is null and expires_at > now()
           returning user_id"#,
    )
    .bind(hash_token(&payload.token))
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::bad_request("Invalid or expired verification token"))?;
    sqlx::query("update auth.users set email_verified_at = now() where id = $1")
        .bind(user_id)
        .execute(&state.pool)
        .await?;
    Ok(Json(serde_json::json!({"verified": true})))
}

pub async fn resend_verification(
    State(state): State<AppState>,
    Json(payload): Json<EmailPayload>,
) -> ApiResult<Json<Value>> {
    let user_id: Uuid = sqlx::query_scalar("select id from auth.users where email = $1")
        .bind(payload.email.to_lowercase())
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("User not found"))?;
    let recent: bool = sqlx::query_scalar(
        "select exists(select 1 from private.email_tokens
         where user_id = $1 and kind = 'verify' and consumed_at is null
           and expires_at > now() and created_at > now() - interval '10 minutes')",
    )
    .bind(user_id)
    .fetch_one(&state.pool)
    .await?;
    if recent {
        return Ok(Json(serde_json::json!({
            "sent": false,
            "reason": "recent_verification_pending",
        })));
    }
    let token = random_token();
    sqlx::query(
        "insert into private.email_tokens (token_hash, user_id, kind, expires_at)
         values ($1, $2, 'verify', now() + interval '24 hours')",
    )
    .bind(hash_token(&token))
    .bind(user_id)
    .execute(&state.pool)
    .await?;
    let verify_url = format!(
        "{}/auth/verify-email?token={token}",
        state.config.app_base_url.trim_end_matches('/')
    );
    let name = payload.email.split('@').next().unwrap_or("there");
    let message = templated_message(
        &state,
        "verify_email",
        &payload.email,
        "Verify your Simplixin email",
        &format!("Hi {name},"),
        "Verify your email",
        "Confirm your address to finish setting up your workspace.",
        &verify_url,
        "Verify email",
        "If you did not request this, you can ignore this email.",
        format!("verify-{user_id}"),
    )?;
    state.email.send(message).await?;
    Ok(Json(serde_json::json!({"sent": true})))
}

pub async fn forgot_password(
    State(state): State<AppState>,
    Json(payload): Json<EmailPayload>,
) -> ApiResult<Json<Value>> {
    let user_id: Option<Uuid> = sqlx::query_scalar("select id from auth.users where email = $1")
        .bind(payload.email.to_lowercase())
        .fetch_optional(&state.pool)
        .await?;
    if let Some(user_id) = user_id {
        let token = random_token();
        sqlx::query(
            "insert into private.email_tokens (token_hash, user_id, kind, expires_at)
             values ($1, $2, 'reset', now() + interval '2 hours')",
        )
        .bind(hash_token(&token))
        .bind(user_id)
        .execute(&state.pool)
        .await?;
        let reset_url = format!(
            "{}/auth/reset-password?token={token}",
            state.config.app_base_url.trim_end_matches('/')
        );
        // Keep the response identical for unknown and known addresses, but
        // make delivery failures visible in the server log.
        let name = payload.email.split('@').next().unwrap_or("there");
        let result = templated_message(
            &state,
            "reset_password",
            &payload.email,
            "Reset your Simplixin password",
            &format!("Hi {name},"),
            "Reset your password",
            "We received a request to reset your Simplixin password.",
            &reset_url,
            "Reset password",
            "If you did not request this, you can ignore this email.",
            format!("reset-{user_id}-{token}"),
        );
        match result {
            Ok(message) => {
                if let Err(error) = state.email.send(message).await {
                    tracing::warn!(?error, "password reset email delivery failed");
                }
            }
            Err(error) => tracing::warn!(?error, "password reset template render failed"),
        }
    }
    Ok(Json(serde_json::json!({"sent": true})))
}

pub async fn reset_password(
    State(state): State<AppState>,
    Json(payload): Json<ResetPayload>,
) -> ApiResult<Json<Value>> {
    validate_password(&payload.password)?;
    let user_id: Uuid = sqlx::query_scalar(
        r#"update private.email_tokens set consumed_at = now()
           where token_hash = $1 and kind = 'reset' and consumed_at is null and expires_at > now()
           returning user_id"#,
    )
    .bind(hash_token(&payload.token))
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::bad_request("Invalid or expired reset token"))?;
    let hash = password::hash_password(&payload.password)?;
    sqlx::query("update auth.users set encrypted_password = $1, updated_at = now() where id = $2")
        .bind(hash)
        .bind(user_id)
        .execute(&state.pool)
        .await?;
    sqlx::query("update private.refresh_sessions set revoked_at = now() where user_id = $1")
        .bind(user_id)
        .execute(&state.pool)
        .await?;
    Ok(Json(serde_json::json!({"reset": true})))
}

pub async fn oauth_redirect(
    State(state): State<AppState>,
    axum::extract::Path(provider): axum::extract::Path<String>,
) -> ApiResult<axum::response::Redirect> {
    let (client_id, authorize_url, scopes) = match provider.as_str() {
        "google" => (
            state.config.google_client_id.as_ref(),
            "https://accounts.google.com/o/oauth2/v2/auth",
            "openid email profile",
        ),
        "github" => (
            state.config.github_client_id.as_ref(),
            "https://github.com/login/oauth/authorize",
            "user:email",
        ),
        _ => return Err(ApiError::not_found("Unknown OAuth provider")),
    };
    let client_id =
        client_id.ok_or_else(|| ApiError::unavailable("OAuth provider is not configured"))?;
    let url = format!(
        "{authorize_url}?client_id={client_id}&redirect_uri={}&response_type=code&scope={scopes}&state={}",
        urlencoding::encode(&format!(
            "{}/v1/auth/oauth/{provider}/callback",
            state.config.app_base_url.trim_end_matches('/')
        )),
        Uuid::new_v4()
    );
    Ok(axum::response::Redirect::temporary(&url))
}

pub async fn profile_get(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    let profile: Value =
        sqlx::query_scalar("select to_jsonb(p) from public.profiles p where p.id = $1")
            .bind(user.id)
            .fetch_one(&state.pool)
            .await?;
    Ok(Json(profile))
}

pub async fn profile_patch(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, None).await?;
    let existing: Value =
        sqlx::query_scalar("select to_jsonb(p) from public.profiles p where p.id = $1")
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?;
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    if let Some(patch) = payload.as_object() {
        for (key, value) in patch {
            if merged.contains_key(key) && key != "id" && key != "created_at" && key != "updated_at"
            {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    let profile: Value = sqlx::query_scalar(
        "update public.profiles set display_name = $2, timezone = $3, locale = $4, goals = $5,
            theme = $6, time_format = $7, week_starts_on = $8, default_post_action = $9,
            persona = $10, updated_at = now() where id = $1 returning to_jsonb(profiles)",
    )
    .bind(user.id)
    .bind(merged.get("display_name").and_then(Value::as_str))
    .bind(
        merged
            .get("timezone")
            .and_then(Value::as_str)
            .unwrap_or("UTC"),
    )
    .bind(merged.get("locale").and_then(Value::as_str).unwrap_or("en"))
    .bind(
        merged
            .get("goals")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
    )
    .bind(merged.get("theme").and_then(Value::as_str))
    .bind(merged.get("time_format").and_then(Value::as_str))
    .bind(merged.get("week_starts_on").and_then(Value::as_str))
    .bind(merged.get("default_post_action").and_then(Value::as_str))
    .bind(merged.get("persona").and_then(Value::as_str))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(profile))
}
