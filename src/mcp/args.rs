//! MCP tool argument parsing helpers.

use crate::error::{ApiError, ApiResult};
use serde_json::{Map, Value, json};
use time::{Duration, OffsetDateTime, Time, format_description::well_known::Rfc3339};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// argument helpers
// ---------------------------------------------------------------------------

pub(crate) fn object(args: &Value) -> ApiResult<&Map<String, Value>> {
    args.as_object()
        .ok_or_else(|| ApiError::bad_request("Tool arguments must be an object"))
}

pub(crate) fn str_arg<'a>(args: &'a Value, key: &str) -> ApiResult<&'a str> {
    object(args)?
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad_request(format!("'{key}' is required")))
}

pub(crate) fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.as_object()
        .and_then(|m| m.get(key))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub(crate) fn uuid_arg(args: &Value, key: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(str_arg(args, key)?)
        .map_err(|_| ApiError::bad_request(format!("'{key}' must be a UUID")))
}

pub(crate) fn opt_uuid_arg(args: &Value, key: &str) -> ApiResult<Option<Uuid>> {
    match opt_str(args, key) {
        Some(value) => Uuid::parse_str(value)
            .map(Some)
            .map_err(|_| ApiError::bad_request(format!("'{key}' must be a UUID"))),
        None => Ok(None),
    }
}

pub(crate) fn int_arg(args: &Value, key: &str, default: i64, min: i64, max: i64) -> i64 {
    let value = args
        .as_object()
        .and_then(|m| m.get(key))
        .and_then(Value::as_i64)
        .unwrap_or(default);
    value.clamp(min, max)
}

pub(crate) fn bool_arg(args: &Value, key: &str, default: bool) -> bool {
    args.as_object()
        .and_then(|m| m.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

pub(crate) fn str_array_arg(args: &Value, key: &str) -> Vec<String> {
    args.as_object()
        .and_then(|m| m.get(key))
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn value_arg(args: &Value, key: &str) -> Value {
    args.as_object()
        .and_then(|m| m.get(key))
        .cloned()
        .unwrap_or_else(|| json!({}))
}

pub(crate) fn page_of(args: &Value) -> i64 {
    int_arg(args, "page", 1, 1, 10_000)
}

pub(crate) fn offset_of(args: &Value) -> i64 {
    (page_of(args) - 1) * 30
}

/// Analytics/reporting date window. Derived from arguments only; never from
/// a provider response.
pub(crate) fn window_for(args: &Value) -> (String, String, String) {
    let range = opt_str(args, "range").unwrap_or("30d");
    let now = OffsetDateTime::now_utc();
    let from = match range {
        "7d" => now - Duration::days(7),
        "mtd" => now
            .replace_day(1)
            .unwrap_or(now)
            .replace_time(Time::MIDNIGHT),
        "custom" => opt_str(args, "start")
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
            .unwrap_or(now - Duration::days(30)),
        _ => now - Duration::days(30),
    };
    let to = if range == "custom" {
        opt_str(args, "end")
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
            .unwrap_or(now)
    } else {
        now
    };
    let fmt = |dt: OffsetDateTime| dt.format(&Rfc3339).unwrap_or_default();
    (fmt(from), fmt(to), range.to_owned())
}

/// Like [`str_array_arg`] but yields `None` when absent, so a partial webhook
/// update does not overwrite `events` with an empty array.
pub(crate) fn non_empty_str_array(args: &Value, key: &str) -> Option<Vec<String>> {
    let values = str_array_arg(args, key);
    (!values.is_empty()).then_some(values)
}
