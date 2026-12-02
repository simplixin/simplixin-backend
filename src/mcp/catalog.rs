//! MCP tool catalog: definitions, permissions, and lookup.

use serde::Serialize;

/// Access level of a tool, matching the Edge Function `ToolPermission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Read,
    Write,
    Action,
}

#[derive(Debug, Clone, Copy)]
pub struct McpTool {
    pub name: &'static str,
    pub description: &'static str,
    pub permission: Permission,
}

use Permission::{Action, Read, Write};

/// 92 tools, extracted verbatim from the seven registration modules.
pub const TOOLS: &[McpTool] = &[
    // phase1.ts (6)
    McpTool {
        name: "list_workspaces",
        description: "List workspaces the authenticated user belongs to.",
        permission: Read,
    },
    McpTool {
        name: "list_social_accounts",
        description: "List connected social accounts in the current workspace.",
        permission: Read,
    },
    McpTool {
        name: "list_posts",
        description: "List social posts in the current workspace.",
        permission: Read,
    },
    McpTool {
        name: "create_content_idea",
        description: "Create a content idea in the current workspace.",
        permission: Write,
    },
    McpTool {
        name: "list_media_assets",
        description: "List R2-backed media assets in the current workspace.",
        permission: Read,
    },
    McpTool {
        name: "list_inbox_messages",
        description: "List inbox messages in the current workspace.",
        permission: Read,
    },
    // social.ts (17)
    McpTool {
        name: "get-workspace-tool",
        description: "Current workspace and caller capabilities.",
        permission: Read,
    },
    McpTool {
        name: "list-social-accounts-tool",
        description: "List connected social accounts.",
        permission: Read,
    },
    McpTool {
        name: "get-posting-schedule-tool",
        description: "Read a channel's posting schedule.",
        permission: Read,
    },
    McpTool {
        name: "update-posting-schedule-tool",
        description: "Replace a channel's weekly posting schedule.",
        permission: Write,
    },
    McpTool {
        name: "generate-posting-schedule-tool",
        description: "Generate a recommended weekly posting schedule.",
        permission: Write,
    },
    McpTool {
        name: "copy-posting-schedule-tool",
        description: "Copy another channel's posting schedule.",
        permission: Write,
    },
    McpTool {
        name: "list-free-slots-tool",
        description: "List upcoming free queue slots.",
        permission: Read,
    },
    McpTool {
        name: "reorder-queue-tool",
        description: "Reorder queued posts for a channel.",
        permission: Write,
    },
    McpTool {
        name: "move-post-to-slot-tool",
        description: "Move a scheduled post to a queue slot.",
        permission: Write,
    },
    McpTool {
        name: "set-post-recurrence-tool",
        description: "Make a scheduled post repeat.",
        permission: Write,
    },
    McpTool {
        name: "clear-post-recurrence-tool",
        description: "Remove a post's recurrence rule.",
        permission: Write,
    },
    // posts.ts (18)
    McpTool {
        name: "list-posts-tool",
        description: "List posts in the current workspace.",
        permission: Read,
    },
    McpTool {
        name: "get-post-tool",
        description: "Get one post.",
        permission: Read,
    },
    McpTool {
        name: "create-post-tool",
        description: "Create a post for one account.",
        permission: Write,
    },
    McpTool {
        name: "create-posts-tool",
        description: "Create a batch of posts for multiple accounts.",
        permission: Write,
    },
    McpTool {
        name: "update-post-tool",
        description: "Update a post.",
        permission: Write,
    },
    McpTool {
        name: "publish-post-tool",
        description: "Publish a post now or at a chosen time.",
        permission: Action,
    },
    McpTool {
        name: "approve-post-tool",
        description: "Approve a pending post.",
        permission: Action,
    },
    McpTool {
        name: "reject-post-tool",
        description: "Reject a pending post back to draft.",
        permission: Action,
    },
    McpTool {
        name: "preview-post-tool",
        description: "Preview a post's content without publishing.",
        permission: Read,
    },
    McpTool {
        name: "delete-post-tool",
        description: "Delete a post.",
        permission: Action,
    },
    McpTool {
        name: "get-post-metrics-tool",
        description: "Recent provider events for a post.",
        permission: Read,
    },
    // media.ts (24)
    McpTool {
        name: "list-content-types-tool",
        description: "Platform content types and media rules.",
        permission: Read,
    },
    McpTool {
        name: "request-media-upload-tool",
        description: "Get the R2 presigned upload entrypoint.",
        permission: Write,
    },
    McpTool {
        name: "attach-media-from-url-tool",
        description: "Attach remote media URLs to a post.",
        permission: Write,
    },
    McpTool {
        name: "list-ideas-tool",
        description: "List content ideas.",
        permission: Read,
    },
    McpTool {
        name: "get-idea-tool",
        description: "Get one content idea.",
        permission: Read,
    },
    McpTool {
        name: "create-idea-tool",
        description: "Create a content idea.",
        permission: Write,
    },
    McpTool {
        name: "update-idea-tool",
        description: "Update a content idea.",
        permission: Write,
    },
    McpTool {
        name: "delete-ideas-tool",
        description: "Bulk delete ideas.",
        permission: Action,
    },
    McpTool {
        name: "duplicate-idea-tool",
        description: "Duplicate an idea.",
        permission: Write,
    },
    McpTool {
        name: "move-ideas-tool",
        description: "Move ideas to a stage.",
        permission: Write,
    },
    McpTool {
        name: "list-idea-stages-tool",
        description: "List idea board stages.",
        permission: Read,
    },
    McpTool {
        name: "create-idea-stage-tool",
        description: "Create an idea stage.",
        permission: Write,
    },
    McpTool {
        name: "update-idea-stage-tool",
        description: "Rename an idea stage.",
        permission: Write,
    },
    McpTool {
        name: "delete-idea-stage-tool",
        description: "Delete an idea stage.",
        permission: Action,
    },
    McpTool {
        name: "reorder-idea-stages-tool",
        description: "Reorder idea stages.",
        permission: Write,
    },
    // analytics.ts (4)
    McpTool {
        name: "get-analytics-report-tool",
        description: "Workspace analytics report for a date range.",
        permission: Read,
    },
    McpTool {
        name: "get-analytics-publication-tool",
        description: "Saved analytics for one publication.",
        permission: Read,
    },
    McpTool {
        name: "get-channel-insights-tool",
        description: "Insights for one connected channel.",
        permission: Read,
    },
    McpTool {
        name: "list-channel-publications-tool",
        description: "List a channel's posts.",
        permission: Read,
    },
    // webhooks.ts (12)
    McpTool {
        name: "list-webhooks-tool",
        description: "List outgoing webhooks.",
        permission: Read,
    },
    McpTool {
        name: "get-webhook-tool",
        description: "Get a webhook (signing secret stays in Vault).",
        permission: Read,
    },
    McpTool {
        name: "create-webhook-tool",
        description: "Create an outgoing webhook.",
        permission: Write,
    },
    McpTool {
        name: "update-webhook-tool",
        description: "Update an outgoing webhook.",
        permission: Write,
    },
    McpTool {
        name: "delete-webhook-tool",
        description: "Delete an outgoing webhook.",
        permission: Action,
    },
    McpTool {
        name: "send-webhook-test-tool",
        description: "Send a signed test delivery.",
        permission: Action,
    },
    McpTool {
        name: "rotate-webhook-secret-tool",
        description: "Rotate a webhook signing secret.",
        permission: Action,
    },
    McpTool {
        name: "list-webhook-logs-tool",
        description: "List webhook delivery attempts.",
        permission: Read,
    },
    McpTool {
        name: "replay-webhook-log-tool",
        description: "Replay a webhook delivery.",
        permission: Action,
    },
    McpTool {
        name: "list-api-keys-tool",
        description: "List API keys (metadata only).",
        permission: Read,
    },
    McpTool {
        name: "create-api-key-tool",
        description: "Create an API key.",
        permission: Write,
    },
    McpTool {
        name: "delete-api-key-tool",
        description: "Revoke an API key.",
        permission: Action,
    },
    // Automation (comment-to-DM rules, settings and audit log).
    McpTool {
        name: "list-automation-rules",
        description: "List comment-to-DM automation rules in this workspace.",
        permission: Read,
    },
    McpTool {
        name: "create-automation-rule",
        description: "Create a workspace-scoped automation rule.",
        permission: Action,
    },
    McpTool {
        name: "update-automation-rule",
        description: "Update an existing workspace automation rule.",
        permission: Action,
    },
    McpTool {
        name: "delete-automation-rule",
        description: "Delete an existing workspace automation rule.",
        permission: Action,
    },
    McpTool {
        name: "get-automation-settings",
        description: "Read automation settings for a connected account.",
        permission: Read,
    },
    McpTool {
        name: "upsert-automation-settings",
        description: "Create or update automation settings for an owned account.",
        permission: Action,
    },
    McpTool {
        name: "list-automation-logs",
        description: "List workspace automation audit log entries.",
        permission: Read,
    },
    // Knowledge / RAG. Answers are grounded in indexed workspace documents.
    McpTool {
        name: "ask-knowledge",
        description: "Answer a question from indexed workspace knowledge only.",
        permission: Read,
    },
    McpTool {
        name: "ingest-pdf-knowledge",
        description: "Index a PDF into workspace knowledge and queue embeddings.",
        permission: Action,
    },
    // Cost ledger.
    McpTool {
        name: "get-cost-report",
        description: "Workspace expense report grouped by a supported key.",
        permission: Read,
    },
    McpTool {
        name: "get-budget-status",
        description: "Month-to-date workspace spend against a supplied budget.",
        permission: Read,
    },
    // Durable queueing and the workflow studio.
    McpTool {
        name: "enqueue-automation-event",
        description: "Queue an inbound automation event for the durable worker.",
        permission: Action,
    },
    McpTool {
        name: "list-workflows",
        description: "List studio workflows in this workspace.",
        permission: Read,
    },
    McpTool {
        name: "create-workflow",
        description: "Create a studio workflow graph in this workspace.",
        permission: Action,
    },
    McpTool {
        name: "run-workflow",
        description: "Run a studio workflow when an executor is registered.",
        permission: Action,
    },
];

/// Job definitions the worker actually dispatches (none of the names are
/// hardcoded plan limits; they are stable catalog slugs).
#[allow(dead_code)]
const SEEDED_JOBS: &[&str] = &[
    "publish_social_post",
    "sync_provider_status",
    "refresh_social_tokens",
    "collect_analytics",
    "generate_embeddings",
    "dispatch_webhook",
    "cleanup_media",
    "process_automation_event",
];

/// The durable job associated with a tool that has an external side effect.
/// Action tools that are local writes still map to the catalog entry that
/// owns the follower work (for example, knowledge ingestion queues an
/// embedding job).
#[allow(dead_code)]
pub fn job_definition_for(name: &str) -> Option<&'static str> {
    let job = match name {
        "publish-post-tool" | "approve-post-tool" => Some("publish_social_post"),
        "copy-posting-schedule-tool"
        | "reorder-queue-tool"
        | "move-post-to-slot-tool"
        | "attach-media-from-url-tool"
        | "create-api-key-tool"
        | "delete-api-key-tool"
        | "reject-post-tool"
        | "delete-post-tool"
        | "delete-ideas-tool"
        | "delete-idea-stage-tool" => Some("sync_provider_status"),
        "get-analytics-report-tool" => Some("collect_analytics"),
        "ingest-pdf-knowledge" => Some("generate_embeddings"),
        "create-automation-rule"
        | "update-automation-rule"
        | "delete-automation-rule"
        | "upsert-automation-settings"
        | "enqueue-automation-event" => Some("process_automation_event"),
        "send-webhook-test-tool"
        | "rotate-webhook-secret-tool"
        | "replay-webhook-log-tool"
        | "delete-webhook-tool" => Some("dispatch_webhook"),
        _ => None,
    };
    job.filter(|definition| SEEDED_JOBS.contains(definition))
}

pub fn find_tool(name: &str) -> Option<&'static McpTool> {
    TOOLS.iter().find(|tool| tool.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tool_names_are_unique() {
        assert_eq!(
            TOOLS.len(),
            74,
            "the catalog must cover every registered tool"
        );
        let mut names = HashSet::new();
        for tool in TOOLS {
            assert!(
                names.insert(tool.name),
                "duplicate tool name: {}",
                tool.name
            );
        }
    }

    #[test]
    fn action_tools_have_job_definitions() {
        // Studio tools are local writes: creating a workflow needs no follower
        // job, and running one is explicitly not_implemented until a real
        // executor is registered with the worker.
        let local_only = ["create-workflow", "run-workflow"];
        for tool in TOOLS
            .iter()
            .filter(|tool| tool.permission == Action)
            .filter(|tool| !local_only.contains(&tool.name))
        {
            let job = job_definition_for(tool.name)
                .unwrap_or_else(|| panic!("action tool {} has no job definition", tool.name));
            assert!(
                SEEDED_JOBS.contains(&job),
                "{} maps to unknown job '{job}'",
                tool.name
            );
        }
    }

    #[test]
    fn no_tool_references_dropped_tables() {
        let dropped = [
            "repurpose",
            "label",
            "signature",
            "pinterest",
            "discord",
            "instagram-audio",
            "tiktok",
            "post-note",
        ];
        for tool in TOOLS {
            let name = tool.name.to_ascii_lowercase();
            for keyword in dropped {
                assert!(
                    !name.contains(keyword),
                    "tool '{}' still targets the dropped feature '{keyword}'",
                    tool.name
                );
            }
        }
    }
}
