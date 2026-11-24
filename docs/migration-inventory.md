# Simplixin migration inventory

Status legend: **M** migrated equivalently · **N** reimplemented with Supabase-native design · **R** intentionally replaced · **D** deferred with justification.

---

## 1. Database tables (53 legacy → new)

| Legacy table | New table(s) | Status | Notes |
| --- | --- | --- | --- |
| `users` | `auth.users`, `public.profiles` | N | Supabase Auth owns identity; prefs/attribution in profiles |
| `password_reset_tokens`, `sessions` | — | R | Supabase Auth handles both |
| `accounts` | `public.organizations` | N | Org = billing owner; agencies support many workspaces |
| `workspaces` | `public.workspaces` | M | Now belongs to an organization |
| `user_workspace` | `public.workspace_members` | M | Adds status, restricted role |
| `invites` | `public.invitations` | M | Token hash only; expiry; accept RPC |
| `notification_preferences` | `public.profiles` preferences jsonb | N | Folded into profile prefs |
| `plans` | `public.plans`, `plan_features` | N | Data-driven, provider-independent |
| `subscriptions`, `subscription_items` | `public.subscriptions`, `subscription_events` | N | No Cashier dependency |
| `offers`, `account_offer` | `public.discounts`, `discount_redemptions` | M | |
| `social_accounts` | `public.social_connections`, `social_accounts`, `private.social_connection_credentials` | N | Provider-independent; secrets in private schema |
| `posts` | `public.social_posts`, `social_post_destinations`, `social_post_events`, `publishing_jobs` | N | One normalized post + destinations; durable jobs |
| `post_notes` | `public.post_notes` | M | Polymorphic target |
| `post_note_reactions`, `post_note_mentions` | same names | M | |
| `workspace_labels`, `workspace_signatures` | `public.labels`, `public.signatures` | M | Soft delete preserved |
| `post_workspace_label` | `public.content_labels` | N | Polymorphic labels |
| `idea_stages`, `ideas`, `idea_workspace_label` | `public.idea_stages`, `content_ideas`, `content_labels` | M | |
| `post_templates` | `public.content_templates` | M | |
| `rss_feed_collections`, `rss_feeds`, `rss_feed_items` | `rss_collections`, `rss_feeds`, `rss_feed_items` | M | Same polling state fields |
| `repurposes`, `repurpose_items` | `repurposing_workflows`, `repurposing_items` | M | |
| `medias`, `media_source_connections` | `public.media_assets`, `media_asset_links`, `private.upload_sessions`, `private.media_import_jobs` | N | R2 object metadata only; no Supabase Storage |
| `analytics_account_daily_snapshots` | `public.analytics_*` (see migration 07/legacy compat) | D | Collector ports are Phase 2; schema foundation ready |
| `analytics_publications`, `analytics_publication_daily_snapshots`, `analytics_sync_states` | `public.social_post_events` + future analytics tables | D | Provider analytics available via interface today; full collector port deferred |
| `webhooks`, `webhook_logs` | `public.webhooks`, `webhook_deliveries` | M | Vault secret ref, HMAC, retries |
| `oauth_*` (Passport) | Supabase Auth + `mcp_clients`/`mcp_grants` (future) | R | |
| `changelog_entries`, `changelog_entry_views` | same names | M | |
| `cache`, `cache_locks` | `private.rate_limit_counters`, provider cache table | R | |
| `jobs`, `job_batches`, `failed_jobs` | `public.job_definitions`, `job_runs`, `dead_letters` + pgmq | N | Explicit status/retry/idempotency |
| `telescope_*` | — | R | Edge Function logs + audit_logs |
| New | `content_posts`, `content_post_publications` | N | Simplixin-owned content |
| New | `brands`, `products_services`, `campaigns`, `strategies` | N | Required for semantic memory |
| New | `inbox_conversations`, `inbox_messages`, `ad_campaigns`, `ad_campaign_metrics` | N | Provider-independent inbox/ads |
| New | `plans`, `entitlements`, `entitlement_grants`, `usage_*`, `invoices`, `payment_*` | N | Entitlement domain |
| New | `ai_*`, `knowledge_*`, `embeddings`, `workspace_memories` | N | AI foundation (net-new) |
| New | `realtime_events`, `scheduled_jobs`, `audit_logs` | N | Realtime outbox, scheduling, audit |

## 2. Endpoint groups (~150) → Edge Functions / RPC

| Legacy area | New surface | Status |
| --- | --- | --- |
| Auth, register, reset, verify, invites | Supabase Auth + `accept_invitation` RPC | N |
| Workspaces, members, switching | `organizations`, `workspaces`, `workspace_members` + RLS/RPCs | N |
| Channels connect/reconnect/disconnect | `lib/integrations` → Zernio adapter + `social_connections` | N |
| Posts CRUD, approvals, scheduling, recurrence | `social_posts` + `publishing_jobs` + Cloudflare Workers | N |
| Notes, reactions, mentions | `post_notes` + RLS | M |
| Ideas / stages / feeds / templates | PostgREST + RLS, XML fetch in Cloudflare Worker | N |
| Insights / analytics | `getAnalytics` provider interface; collectors deferred | D |
| Repurposing | `repurposing_*` + Cloudflare Workflows | N |
| Media upload/import | `media-presign` Edge Function + R2 adapter | N |
| Webhooks in/out | `social-webhook` + `webhook_deliveries` | M |
| API keys / MCP | Supabase Auth + `mcp` Edge Function | N |
| Billing | entitlement RPCs + Cloudflare/Edge payment webhooks | N |
| Settings/preferences/notifications | `profiles` + RLS | M |

## 3. Scheduled commands (19) → pg_cron / Cloudflare

| Legacy command | New implementation | Status |
| --- | --- | --- |
| `posts:process-scheduled` | `publishing_jobs` claim RPC + Cloudflare Workflow worker | N |
| `social:check-connections`, `social:check-upcoming-connections` | Cloudflare scheduled worker | D |
| `social:refresh-expiring-tokens` | Cloudflare scheduled worker + Vault | D |
| `social:recover-stuck-posts`, reconcilers | Cloudflare Workflow retry/reconcile | D |
| `app:prune-webhook-logs` | pg_cron cleanup job | M |
| `posts:prune-history`, `media:prune-uploads` | pg_cron cleanup + R2 lifecycle | N |
| `repurpose:poll`, `rss-feeds:poll` | Cloudflare Queues/Workflows | D |
| analytics dispatchers (5 entries) | `scheduled_jobs` + analytics workers | D |
| `posthog:sync-lifecycle-stages` | — | R (telemetry not ported) |

## 4. Jobs (~50) → definitions

Seeded `job_definitions`: `publish_social_post`, `sync_provider_status`, `refresh_social_tokens`, `collect_analytics`, `fetch_rss_feed`, `poll_repurposing`, `generate_embeddings`, `dispatch_webhook`, `cleanup_media`. Each carries attempts/backoff/timeout/concurrency; idempotency through `job_runs.idempotency_key`; failure through `dead_letters`. Provider-specific publishers are not ported; Zernio covers publishing through the adapter.

## 5. Authorization policies (~30) → RLS + helpers

| Legacy policy area | New mechanism |
| --- | --- |
| Cross-tenant 404 hiding | RLS returns no rows; Edge Functions map to 404 |
| Owner/admin/member/approval roles | `workspace_members.role`, `requires_approval`, `has_workspace_permission()` |
| Workspace switcher | Client-local only; never used for authorization |
| API/MCP token-bound workspace | Supabase Auth JWT + membership + entitlement RPC |
| Admin-only writes (labels, stages, members, billing) | Admin RLS policies on those tables |

## 6. Realtime events (7) → `realtime_events` + Supabase Realtime

`post.created`, `post.deleted`, `post.platform.status.updated`, `post.note.changed`, `telegram.channel.connected`, `telegram.connect.failed`, `webhook.log.updated` → rows in `public.realtime_events` published via `postgres_changes`; RLS restricts to workspace members. Telegram-specific connect events are **deferred** (no Telegram direct integration with Zernio-first strategy).

## 7. MCP tools — 86 of 86 implemented

The legacy server exposes **86** tools (not ~80). All are reimplemented by exact kebab-case name in `supabase/functions/mcp/tools/{social,posts,media,analytics,repurposes,webhooks}.ts`, plus 6 convenience aliases in `phase1.ts`:

| Legacy group | Count | Module |
| --- | --- | --- |
| Workspace, social accounts, scheduling, queue | 17 | `social.ts` |
| Posts/publishing, post notes | 18 | `posts.ts` |
| Media, ideas/stages, labels/signatures | 28 | `media.ts` |
| Analytics/reporting | 4 | `analytics.ts` |
| Repurposing workflows | 11 | `repurposes.ts` |
| Webhooks, API keys | 12 | `webhooks.ts` |

Provider-specific legacy tools (Pinterest boards, Discord channels, Instagram audio, TikTok creator info) and external side effects (webhook send/rotate/replay, API key create/delete, media URL import) enqueue `job_runs` and return an explicit queued result — they never fabricate external data. Secrets (webhook signing keys, API tokens) are never returned through tools.
