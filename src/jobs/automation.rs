//! Comment-to-DM / keyword automation worker.
//!
//! One inbound comment/inbox event is processed at most once: the audit log's
//! unique `platform_comment_id` is claimed first, and every outcome (including
//! skips and failures) is written back to that log. No send is ever reported as
//! successful unless the provider returned success.

use super::payload_object;
use crate::{
    error::{ApiError, ApiResult},
    provider::ProviderContext,
    state::AppState,
};
use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

/// Case-insensitive keyword test shared by the worker and its tests.
///
/// `contains` matches a substring; `exact` compares the whole trimmed text.
/// An empty keyword never matches so a malformed rule cannot DM everyone.
pub(crate) fn keyword_matches(comment_text: &str, keyword: &str, match_type: &str) -> bool {
    let keyword = keyword.trim().to_lowercase();
    if keyword.is_empty() {
        return false;
    }
    let text = comment_text.trim().to_lowercase();
    match match_type {
        "exact" => text == keyword,
        _ => text.contains(&keyword),
    }
}

/// A user is eligible again once `cooldown_hours` have elapsed since the last
/// successful send. A zero/negative cooldown, or no prior send, always allows.
pub(crate) fn cooldown_allows(
    last_sent_at: Option<OffsetDateTime>,
    cooldown_hours: i64,
    now: OffsetDateTime,
) -> bool {
    let Some(last) = last_sent_at else {
        return true;
    };
    if cooldown_hours <= 0 {
        return true;
    }
    now >= last + Duration::hours(cooldown_hours)
}

fn first_text<'a>(body: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| body.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn payload_uuid(body: &Map<String, Value>, keys: &[&str]) -> Option<Uuid> {
    first_text(body, keys).and_then(|raw| raw.parse().ok())
}

#[derive(Debug, sqlx::FromRow)]
struct AccountInfo {
    workspace_id: Uuid,
    provider_code: String,
    brand_id: Option<Uuid>,
}

#[derive(Debug, sqlx::FromRow)]
struct RuleInfo {
    id: Uuid,
    trigger_type: String,
    keyword: Option<String>,
    match_type: String,
    reply_dm_text: String,
    reply_dm_link: Option<String>,
    cooldown_hours: i32,
}

#[derive(Debug, sqlx::FromRow)]
struct SettingsInfo {
    is_enabled: bool,
    daily_dm_limit: i32,
}

/// Which provider call a matched rule resolves to. `reply_to_comment` is the
/// default for keyword-triggered comment replies, `send_private_reply` for
/// "any comment" (the classic comment-to-DM), and `send_inbox_message` for a
/// DM keyword event that carries a conversation id. An explicit `action` in
/// the payload overrides the trigger default.
enum Delivery {
    PrivateReply,
    CommentReply,
    InboxMessage,
}

fn delivery_for(trigger_type: &str, body: &Map<String, Value>) -> Delivery {
    match first_text(body, &["action", "send_mode"]) {
        Some("private_reply") => Delivery::PrivateReply,
        Some("comment_reply" | "reply_to_comment") => Delivery::CommentReply,
        Some("inbox_message") => Delivery::InboxMessage,
        _ => match trigger_type {
            "comment_any" => Delivery::PrivateReply,
            "dm_keyword" => Delivery::InboxMessage,
            _ => Delivery::CommentReply,
        },
    }
}

/// Append a rule's link to text for calls that have no dedicated link field.
fn with_link(text: &str, link: Option<&str>) -> String {
    match link {
        Some(link) if !link.trim().is_empty() => format!("{text}\n{link}"),
        _ => text.to_string(),
    }
}

/// Record the terminal state of an audit log. All SQL is workspace-scoped.
#[allow(clippy::too_many_arguments)]
async fn finish_log(
    state: &AppState,
    log_id: Uuid,
    workspace_id: Uuid,
    status: &str,
    matched_keyword: Option<&str>,
    error_code: Option<&str>,
    error_message: Option<&str>,
    mark_sent: bool,
) -> ApiResult<()> {
    let message = error_message.map(|value| value.chars().take(2_000).collect::<String>());
    sqlx::query(
        r#"
        update public.automation_logs
           set status = $3::text::automation_logs_status,
               matched_keyword = $4,
               error_code = $5,
               error_message = $6,
               dm_sent_at = case when $7 then now() else dm_sent_at end,
               updated_at = now()
         where id = $1 and workspace_id = $2
        "#,
    )
    .bind(log_id)
    .bind(workspace_id)
    .bind(status)
    .bind(matched_keyword)
    .bind(error_code)
    .bind(message)
    .bind(mark_sent)
    .execute(&state.pool)
    .await?;
    Ok(())
}

fn counts(status: &str, matched: bool, log_id: Uuid) -> Value {
    json!({
        "processed": 1,
        "duplicate": false,
        "matched": matched,
        "sent": status == "sent",
        "skipped_cooldown": status == "skipped_cooldown",
        "skipped_no_match": status == "skipped_no_match",
        "failed_429": status == "failed_429",
        "failed_limit": status == "failed_limit",
        "failed": matches!(status, "failed_429" | "failed_limit" | "failed_other"),
        "status": status,
        "log_id": log_id,
    })
}

/// Process one automation event. `workspace_id` in the payload is only
/// validated against the account's authoritative workspace; all queries use
/// the latter so a caller cannot smuggle another workspace into the job.
pub(crate) async fn process_automation_event(
    state: &AppState,
    payload: &Value,
) -> ApiResult<Value> {
    let body = payload_object(payload)?;

    let account_id = payload_uuid(body, &["account_id", "social_account_id"])
        .ok_or_else(|| ApiError::bad_request("automation event requires account_id"))?;
    let account: AccountInfo = sqlx::query_as::<_, AccountInfo>(
        r#"select workspace_id, provider_code, brand_id
             from public.social_accounts
            where id = $1 and status = 'active'"#,
    )
    .bind(account_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Active social account not found"))?;
    let workspace_id = account.workspace_id;

    if let Some(requested) = payload_uuid(body, &["workspace_id"])
        && requested != workspace_id
    {
        return Err(ApiError::forbidden(
            "Automation event workspace does not match the account workspace",
        ));
    }

    let comment_id = first_text(body, &["comment_id", "platform_comment_id", "id"])
        .ok_or_else(|| ApiError::bad_request("automation event requires a comment id"))?
        .to_string();
    let post_id = first_text(body, &["post_id", "platform_post_id"]).map(str::to_string);
    let user_id = first_text(body, &["user_id", "platform_user_id", "commenter_id"])
        .ok_or_else(|| ApiError::bad_request("automation event requires a platform user id"))?
        .to_string();
    let username = first_text(body, &["username", "platform_username"]).map(str::to_string);
    let comment_text = first_text(body, &["comment_text", "text", "message"])
        .ok_or_else(|| ApiError::bad_request("automation event requires comment text"))?
        .to_string();

    // Claim idempotency first. The partial unique index requires the explicit
    // predicate in the conflict target.
    let log_id: Option<Uuid> = sqlx::query_scalar::<_, Uuid>(
        r#"
        insert into public.automation_logs
          (workspace_id, account_id, platform_comment_id, platform_post_id,
           platform_user_id, platform_username, comment_text, status)
        values ($1, $2, $3, $4, $5, $6, $7, 'queued')
        on conflict (platform_comment_id) where platform_comment_id is not null
        do nothing
        returning id
        "#,
    )
    .bind(workspace_id)
    .bind(account_id)
    .bind(&comment_id)
    .bind(post_id.as_deref())
    .bind(&user_id)
    .bind(username.as_deref())
    .bind(&comment_text)
    .fetch_optional(&state.pool)
    .await?;
    let Some(log_id) = log_id else {
        return Ok(json!({
            "processed": 0,
            "duplicate": true,
            "status": "skipped_duplicate",
            "comment_id": comment_id,
        }));
    };

    let settings: SettingsInfo = sqlx::query_as::<_, SettingsInfo>(
        r#"select is_enabled, daily_dm_limit
             from public.automation_settings
            where account_id = $1 and workspace_id = $2"#,
    )
    .bind(account_id)
    .bind(workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or(SettingsInfo {
        is_enabled: true,
        daily_dm_limit: 1_000,
    });

    if !settings.is_enabled {
        finish_log(
            state,
            log_id,
            workspace_id,
            "skipped_no_match",
            None,
            Some("automation_disabled"),
            Some("Automation is disabled for this account"),
            false,
        )
        .await?;
        return Ok(counts("skipped_no_match", false, log_id));
    }

    let rules: Vec<RuleInfo> = sqlx::query_as::<_, RuleInfo>(
        r#"
        select id, trigger_type::text as trigger_type, keyword, match_type,
               reply_dm_text, reply_dm_link, cooldown_hours
          from public.automation_rules
         where workspace_id = $1 and account_id = $2 and is_active = true
         order by priority, created_at
        "#,
    )
    .bind(workspace_id)
    .bind(account_id)
    .fetch_all(&state.pool)
    .await?;

    let matched = rules
        .into_iter()
        .find(|rule| match rule.trigger_type.as_str() {
            "comment_any" => true,
            "comment_keyword" | "dm_keyword" => rule
                .keyword
                .as_deref()
                .is_some_and(|keyword| keyword_matches(&comment_text, keyword, &rule.match_type)),
            _ => false,
        });

    let Some(rule) = matched else {
        finish_log(
            state,
            log_id,
            workspace_id,
            "skipped_no_match",
            None,
            Some("no_matching_rule"),
            Some("No active rule matched this event"),
            false,
        )
        .await?;
        return Ok(counts("skipped_no_match", false, log_id));
    };

    let last_sent: Option<OffsetDateTime> = sqlx::query_scalar::<_, OffsetDateTime>(
        r#"select dm_sent_at
             from public.automation_logs
            where workspace_id = $1 and account_id = $2 and platform_user_id = $3
              and status = 'sent' and dm_sent_at is not null
            order by dm_sent_at desc
            limit 1"#,
    )
    .bind(workspace_id)
    .bind(account_id)
    .bind(&user_id)
    .fetch_optional(&state.pool)
    .await?;
    if !cooldown_allows(
        last_sent,
        rule.cooldown_hours as i64,
        OffsetDateTime::now_utc(),
    ) {
        finish_log(
            state,
            log_id,
            workspace_id,
            "skipped_cooldown",
            rule.keyword.as_deref(),
            Some("cooldown"),
            Some("The user is inside the rule cooldown window"),
            false,
        )
        .await?;
        return Ok(counts("skipped_cooldown", true, log_id));
    }

    let sent_today: i64 = sqlx::query_scalar::<_, i64>(
        r#"select count(*)::bigint
             from public.automation_logs
            where workspace_id = $1 and account_id = $2
              and status = 'sent' and dm_sent_at >= now() - interval '24 hours'"#,
    )
    .bind(workspace_id)
    .bind(account_id)
    .fetch_one(&state.pool)
    .await?;
    if sent_today >= settings.daily_dm_limit as i64 {
        finish_log(
            state,
            log_id,
            workspace_id,
            "failed_limit",
            rule.keyword.as_deref(),
            Some("daily_dm_limit"),
            Some("The account daily DM limit has been reached"),
            false,
        )
        .await?;
        return Ok(counts("failed_limit", true, log_id));
    }

    let profile_id: Option<String> = match account.brand_id {
        Some(brand_id) => sqlx::query_scalar::<_, Option<String>>(
            "select external_profile_id from public.brands
                  where id = $1 and workspace_id = $2",
        )
        .bind(brand_id)
        .bind(workspace_id)
        .fetch_optional(&state.pool)
        .await?
        .flatten(),
        None => None,
    };
    // Tokens are resolved by the provider from server configuration only;
    // payload-supplied credentials are never trusted or persisted here.
    let ctx = ProviderContext {
        provider_code_override: Some(account.provider_code.clone()),
        workspace_id,
        profile_id,
        access_token: None,
    };
    let link = rule.reply_dm_link.as_deref();
    let text = &rule.reply_dm_text;

    // Build the whole send as a fallible value so validation and provider
    // errors take the same path as upstream failures and are recorded below.
    let outcome: ApiResult<Value> = match state.providers.get(&account.provider_code) {
        Err(err) => Err(err),
        Ok(provider) => match delivery_for(&rule.trigger_type, body) {
            Delivery::PrivateReply => match post_id.as_deref() {
                Some(post_id) => {
                    provider
                        .send_private_reply(&ctx, post_id, &comment_id, text, link)
                        .await
                }
                None => Err(ApiError::bad_request(
                    "private_reply requires a post id in the automation event",
                )),
            },
            Delivery::CommentReply => match post_id.as_deref() {
                Some(post_id) => {
                    provider
                        .reply_to_comment(&ctx, post_id, &with_link(text, link))
                        .await
                }
                None => Err(ApiError::bad_request(
                    "comment_reply requires a post id in the automation event",
                )),
            },
            Delivery::InboxMessage => {
                match first_text(body, &["conversation_id", "inbox_conversation_id"]) {
                    Some(conversation_id) => {
                        provider
                            .send_inbox_message(&ctx, conversation_id, &with_link(text, link))
                            .await
                    }
                    None => Err(ApiError::bad_request(
                        "dm_keyword requires a conversation id in the event",
                    )),
                }
            }
        },
    };

    match outcome {
        Ok(_) => {
            finish_log(
                state,
                log_id,
                workspace_id,
                "sent",
                rule.keyword.as_deref(),
                None,
                None,
                true,
            )
            .await?;
            let result = counts("sent", true, log_id);
            // Realtime audit is best-effort: it must not turn a delivered DM
            // into a failed job.
            if let Err(err) = crate::service::outbox::publish(
                &state.pool,
                workspace_id,
                "automation.dm_sent",
                json!({"log_id": log_id, "account_id": account_id, "rule_id": rule.id}),
            )
            .await
            {
                tracing::warn!(error = %err.body.error, "automation outbox publish failed");
            }
            Ok(result)
        }
        Err(err) => {
            let status =
                if err.status == StatusCode::TOO_MANY_REQUESTS || err.body.code == "rate_limited" {
                    "failed_429"
                } else if err.body.code == "daily_dm_limit" {
                    "failed_limit"
                } else {
                    "failed_other"
                };
            let reason = err.body.error.clone();
            finish_log(
                state,
                log_id,
                workspace_id,
                status,
                rule.keyword.as_deref(),
                Some(err.body.code.as_str()),
                Some(reason.as_str()),
                false,
            )
            .await?;
            Ok(counts(status, true, log_id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_contains_is_case_insensitive() {
        assert!(keyword_matches(
            "I love PRICING details",
            "pricing",
            "contains"
        ));
        assert!(keyword_matches("Send me the LINK", "link", "contains"));
        assert!(!keyword_matches("hello world", "pricing", "contains"));
    }

    #[test]
    fn keyword_exact_compares_whole_trimmed_text() {
        assert!(keyword_matches("  PRICE  ", "price", "exact"));
        assert!(!keyword_matches("the price please", "price", "exact"));
        assert!(!keyword_matches("price.", "price", "exact"));
    }

    #[test]
    fn empty_keyword_never_matches() {
        assert!(!keyword_matches("anything", "   ", "contains"));
        assert!(!keyword_matches("anything", "", "exact"));
    }

    #[test]
    fn cooldown_allows_when_no_prior_send_or_zero_cooldown() {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(10);
        assert!(cooldown_allows(None, 24, now));
        assert!(cooldown_allows(Some(now - Duration::hours(1)), 0, now));
    }

    #[test]
    fn cooldown_blocks_until_the_window_elapses() {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(10);
        assert!(!cooldown_allows(Some(now - Duration::hours(23)), 24, now));
        assert!(cooldown_allows(Some(now - Duration::hours(24)), 24, now));
        assert!(cooldown_allows(Some(now - Duration::hours(48)), 24, now));
    }
}
