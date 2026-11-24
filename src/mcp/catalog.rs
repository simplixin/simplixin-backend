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
    McpTool {
        name: "list-pinterest-boards-tool",
        description: "List Pinterest boards for an account.",
        permission: Read,
    },
    McpTool {
        name: "create-pinterest-board-tool",
        description: "Create a Pinterest board.",
        permission: Action,
    },
    McpTool {
        name: "list-discord-channels-tool",
        description: "List Discord channels for an account.",
        permission: Read,
    },
    McpTool {
        name: "search-instagram-audio-tool",
        description: "Search Instagram audio.",
        permission: Read,
    },
    McpTool {
        name: "get-instagram-audio-tool",
        description: "Get one Instagram audio asset.",
        permission: Read,
    },
    McpTool {
        name: "get-tiktok-creator-info-tool",
        description: "Get TikTok creator posting limits.",
        permission: Read,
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
    McpTool {
        name: "list-post-notes-tool",
        description: "List internal notes on a post.",
        permission: Read,
    },
    McpTool {
        name: "create-post-note-tool",
        description: "Add an internal note to a post.",
        permission: Write,
    },
    McpTool {
        name: "update-post-note-tool",
        description: "Edit your own note.",
        permission: Write,
    },
    McpTool {
        name: "delete-post-note-tool",
        description: "Delete your own note.",
        permission: Action,
    },
    McpTool {
        name: "list-post-note-mentionables-tool",
        description: "List members who can be mentioned on a post.",
        permission: Read,
    },
    McpTool {
        name: "add-post-note-reaction-tool",
        description: "React to a note with an emoji.",
        permission: Write,
    },
    McpTool {
        name: "remove-post-note-reaction-tool",
        description: "Remove your emoji reaction from a note.",
        permission: Write,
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
        name: "attach-media-from-upload-tool",
        description: "Attach a previously uploaded file to a post.",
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
    McpTool {
        name: "list-labels-tool",
        description: "List workspace labels.",
        permission: Read,
    },
    McpTool {
        name: "create-label-tool",
        description: "Create a label.",
        permission: Write,
    },
    McpTool {
        name: "update-label-tool",
        description: "Update a label.",
        permission: Write,
    },
    McpTool {
        name: "delete-label-tool",
        description: "Delete a label.",
        permission: Action,
    },
    McpTool {
        name: "list-signatures-tool",
        description: "List signatures.",
        permission: Read,
    },
    McpTool {
        name: "create-signature-tool",
        description: "Create a signature.",
        permission: Write,
    },
    McpTool {
        name: "update-signature-tool",
        description: "Update a signature.",
        permission: Write,
    },
    McpTool {
        name: "delete-signature-tool",
        description: "Delete a signature.",
        permission: Action,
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
    // repurposes.ts (11)
    McpTool {
        name: "list-repurposes-tool",
        description: "List repurposing workflows.",
        permission: Read,
    },
    McpTool {
        name: "get-repurpose-tool",
        description: "Get one repurposing workflow.",
        permission: Read,
    },
    McpTool {
        name: "create-repurpose-tool",
        description: "Create a draft repurposing workflow.",
        permission: Write,
    },
    McpTool {
        name: "update-repurpose-tool",
        description: "Update a repurposing workflow.",
        permission: Write,
    },
    McpTool {
        name: "activate-repurpose-tool",
        description: "Activate a repurposing workflow.",
        permission: Action,
    },
    McpTool {
        name: "pause-repurpose-tool",
        description: "Pause a repurposing workflow.",
        permission: Write,
    },
    McpTool {
        name: "resume-repurpose-tool",
        description: "Resume a repurposing workflow.",
        permission: Action,
    },
    McpTool {
        name: "disable-repurpose-tool",
        description: "Disable a repurposing workflow.",
        permission: Write,
    },
    McpTool {
        name: "delete-repurpose-tool",
        description: "Delete a repurposing workflow.",
        permission: Action,
    },
    McpTool {
        name: "list-repurpose-items-tool",
        description: "List items discovered by a workflow.",
        permission: Read,
    },
    McpTool {
        name: "list-repurpose-source-formats-tool",
        description: "Valid source formats for repurposing.",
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
];

/// Job definitions seeded by the roadmap (none of the names are hardcoded
/// plan limits; they are stable catalog slugs).
#[allow(dead_code)]
const SEEDED_JOBS: &[&str] = &[
    "publish_social_post",
    "sync_provider_status",
    "refresh_social_tokens",
    "collect_analytics",
    "fetch_rss_feed",
    "poll_repurposing",
    "generate_embeddings",
    "dispatch_webhook",
    "cleanup_media",
];

/// The durable job associated with a tool that has an external side effect.
/// Action tools that are local writes still map to the catalog entry that
/// owns the follower work (e.g. an activated repurposing workflow is polled
/// by `poll_repurposing`).
#[allow(dead_code)]
pub fn job_definition_for(name: &str) -> Option<&'static str> {
    let job = match name {
        "publish-post-tool" | "approve-post-tool" => Some("publish_social_post"),
        "copy-posting-schedule-tool"
        | "reorder-queue-tool"
        | "move-post-to-slot-tool"
        | "list-pinterest-boards-tool"
        | "create-pinterest-board-tool"
        | "list-discord-channels-tool"
        | "search-instagram-audio-tool"
        | "get-instagram-audio-tool"
        | "get-tiktok-creator-info-tool"
        | "attach-media-from-url-tool"
        | "create-api-key-tool"
        | "delete-api-key-tool"
        | "reject-post-tool"
        | "delete-post-tool"
        | "delete-post-note-tool"
        | "delete-ideas-tool"
        | "delete-idea-stage-tool"
        | "delete-label-tool"
        | "delete-signature-tool" => Some("sync_provider_status"),
        "get-analytics-report-tool" => Some("collect_analytics"),
        "activate-repurpose-tool" | "resume-repurpose-tool" | "delete-repurpose-tool" => {
            Some("poll_repurposing")
        }
        "send-webhook-test-tool"
        | "rotate-webhook-secret-tool"
        | "replay-webhook-log-tool"
        | "delete-webhook-tool" => Some("dispatch_webhook"),
        "attach-media-from-upload-tool" => Some("cleanup_media"),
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
            92,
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
        for tool in TOOLS.iter().filter(|tool| tool.permission == Action) {
            let job = job_definition_for(tool.name)
                .unwrap_or_else(|| panic!("action tool {} has no job definition", tool.name));
            assert!(
                SEEDED_JOBS.contains(&job),
                "{} maps to unknown job '{job}'",
                tool.name
            );
        }
    }
}
