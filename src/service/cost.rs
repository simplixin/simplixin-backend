//! Expense ledger service. Prices come from `cost_rates`, never from code.
//!
//! The database resolves an active, operator-configured rate inside
//! `public.record_cost_event()` and snapshots it onto the event, so historical
//! reports never change when a price is updated later.

use crate::error::{ApiError, ApiResult};
use serde_json::Value;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

/// Record one expense. `reference_id` makes the write idempotent per provider.
#[allow(clippy::too_many_arguments)]
pub async fn record(
    pool: &PgPool,
    workspace_id: Uuid,
    provider: &str,
    kind: &str,
    quantity: f64,
    unit: &str,
    reference_id: Option<&str>,
    metadata: Value,
    brand_id: Option<Uuid>,
    user_id: Option<Uuid>,
) -> ApiResult<Uuid> {
    if !quantity.is_finite() || quantity < 0.0 {
        return Err(ApiError::validation(
            "quantity must be a finite, non-negative number",
        ));
    }
    if provider.trim().is_empty() || kind.trim().is_empty() || unit.trim().is_empty() {
        return Err(ApiError::validation("provider, kind and unit are required"));
    }

    let id = sqlx::query_scalar::<_, Uuid>(
        "select public.record_cost_event($1, $2, $3, $4::numeric, $5, $6, $7::jsonb, $8, $9)",
    )
    .bind(workspace_id)
    .bind(provider)
    .bind(kind)
    .bind(quantity)
    .bind(unit)
    .bind(reference_id)
    .bind(metadata)
    .bind(brand_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Allowed grouping keys. The selected SQL fragment is a static constant, not
/// client text, so no user input is ever interpolated into SQL.
fn group_expression(group_by: &str) -> ApiResult<&'static str> {
    match group_by {
        "user" => Ok("coalesce(e2.user_id::text, 'unattributed')"),
        "brand" => Ok("coalesce(e2.brand_id::text, 'unattributed')"),
        "provider" => Ok("e2.provider"),
        "kind" => Ok("e2.kind"),
        "day" => Ok("to_char(e2.occurred_at at time zone 'UTC', 'YYYY-MM-DD')"),
        _ => Err(ApiError::validation(
            "group_by must be one of user, brand, provider, kind, day",
        )),
    }
}

/// Totals in cents for a workspace, optionally time-bounded and grouped.
pub async fn report(
    pool: &PgPool,
    workspace_id: Uuid,
    from: Option<OffsetDateTime>,
    to: Option<OffsetDateTime>,
    group_by: &str,
) -> ApiResult<Value> {
    let expression = group_expression(group_by)?;
    if from.is_some_and(|start| to.is_some_and(|end| end <= start)) {
        return Err(ApiError::validation("to must be after from"));
    }

    // `expression` comes from the allowlist above; every other value is bound.
    let sql = format!(
        r#"
        select jsonb_build_object(
          'workspace_id', $1,
          'group_by', $4,
          'from', $2,
          'to', $3,
          'total_cents', coalesce(sum(e.amount_cents), 0),
          'groups', coalesce((
            select jsonb_agg(jsonb_build_object('key', g.key, 'cents', g.cents)
                             order by g.cents desc, g.key)
            from (
              select {expression} as key, sum(e2.amount_cents) as cents
              from public.cost_events e2
              where e2.workspace_id = $1
                and ($2::timestamptz is null or e2.occurred_at >= $2)
                and ($3::timestamptz is null or e2.occurred_at < $3)
              group by {expression}
            ) g
          ), '[]'::jsonb)
        )
        from public.cost_events e
        where e.workspace_id = $1
          and ($2::timestamptz is null or e.occurred_at >= $2)
          and ($3::timestamptz is null or e.occurred_at < $3)
        "#
    );
    let value = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(workspace_id)
        .bind(from)
        .bind(to)
        .bind(group_by)
        .fetch_one(pool)
        .await?;
    Ok(value)
}

/// Month-to-date spend versus a caller-supplied budget, in cents.
pub async fn budget_status(
    pool: &PgPool,
    workspace_id: Uuid,
    limit_cents: i64,
) -> ApiResult<Value> {
    if limit_cents < 0 {
        return Err(ApiError::validation("limit_cents must be non-negative"));
    }
    let value = sqlx::query_scalar::<_, Value>(
        r#"
        select jsonb_build_object(
          'workspace_id', $1,
          'limit_cents', $2::numeric,
          'spent_cents', coalesce(sum(e.amount_cents), 0),
          'remaining_cents', $2::numeric - coalesce(sum(e.amount_cents), 0),
          'exceeded', coalesce(sum(e.amount_cents), 0) > $2::numeric,
          'period_start', (date_trunc('month', now() at time zone 'UTC')) at time zone 'UTC',
          'period_end', (date_trunc('month', now() at time zone 'UTC')
                         + interval '1 month') at time zone 'UTC'
        )
        from public.cost_events e
        where e.workspace_id = $1
          and e.occurred_at >= (date_trunc('month', now() at time zone 'UTC')) at time zone 'UTC'
        "#,
    )
    .bind(workspace_id)
    .bind(limit_cents)
    .fetch_one(pool)
    .await?;
    Ok(value)
}
