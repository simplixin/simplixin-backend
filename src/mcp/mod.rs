//! Model Context Protocol tool catalog and execution.
//!
//! The canonical list mirrors the Edge Function registrations in
//! `ola/supabase/functions/mcp/tools/*.ts`. The docs say 86 tools, but the
//! directory actually registers **92** tools (phase1 6 + social 17 + posts 18
//! + media 24 + analytics 4 + repurposes 11 + webhooks 12). Every real name is
//!   listed below; names are kept in their original kebab/snake casing.
//!
//! Tools either read/write their own workspace-scoped tables directly, or
//! enqueue a durable `job_runs` row for side effects that reach the outside
//! world (publishing, provider APIs, webhook delivery, key management,
//! analytics collection). Enqueued results never contain provider data or
//! secrets — they only report the queued job id. All SQL takes the workspace
//! id from the authenticated membership (`WorkspaceAccess`), never from an
//! argument.

mod args;
mod catalog;
mod execute;

#[allow(unused_imports)]
pub use catalog::{McpTool, Permission, TOOLS, find_tool, job_definition_for};
pub use execute::execute_tool;
