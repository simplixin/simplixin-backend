# MASTER PROMPT — Build the Simplixin Rust + Neon backend

> Copy this entire file into a fresh OpenCode session as the first message. It is self-contained: it gives the new agent the product context, the exact current state of the repo, the authoritative decisions, the full build scope, and the verification bar. The agent should treat this as its working agreement and start implementing, not re-plan.

---

## 0. Your task

Build a **production-oriented Rust HTTP server + Neon Postgres database** that replaces the current Supabase backend for the **Simplixin** project at `/home/byte/Documents/node/ola`. The Next.js frontend is already migrated and must keep working against your new API. Do not rebuild the frontend, do not touch the Laravel source, and do not ask for approval on decisions that are already settled below.

Work in `/home/byte/Rust/simplixin`. Run tests as you go.

## 1. Product context (read this first)

Simplixin is a social-media marketing automation workspace (the evolved successor to a Laravel app called TryPost). It lets teams plan, approve, publish and learn from multi-channel campaigns. Priorities: calm capable UX, human control over publishing and spend, reviewable automation with clear status/provenance/failures, accurate schedules/timezones, honest delivery status.

**Hard product constraints:** no engagement spam, no deceptive behavior, no bulk unsolicited messaging, no artificial amplification, no scraping that violates platform terms, no evasion of platform safeguards. Preserve human approval gates.

Target architecture:
- **Frontend:** Next.js App Router, TypeScript strict, React 19, Tailwind + shadcn/Radix UI, SWR. Already built (67 route files). Do not reimplement UI.
- **Backend you are building:** Rust (recommended `axum` + `tokio` + `sqlx`) already setted up just add what you miss if not you are good, Neo(n) Postgres as the transactional database, for development we have our local postgres you can find everything in the docker files.
- **Object storage:** Cloudflare R2 only (S3-compatible API), never Postgres, never Supabase Storage. Client uploads via presigned URLs.
- **Social provider:** Zernio behind a provider-independent interface. Zernio's limits/pricing are unrelated to Simplixin entitlements. note that zernio is not the final provider we want to use, we may change the provider and we may use our own direct integrations with social platforms so keep it configurable.
- **Email:** Maileroo REST API. we may also change the email provider in the future so also make it configurable.
- **Billing:** provider-independent. A subscription is NOT an entitlement. No Stripe dependency required.
- **AI:** three models — Assistant (human-in-loop), Growth (permission-controlled autonomous), Bring Your Own Agent (external via MCP). pgvector in Neon, OpenAI embeddings initial, model/dims configurable.
- **Execution:** long-running publishing/media/agent work must NOT run in request handlers. Use durable `job_runs` + workers. Cloudflare Workers already exist for some of this — decide whether to keep them or port to Rust (§8 decision D4), i prefer port to rust.
- **MCP:** ~86 tools, Streamable HTTP, workspace-scoped, supports managed and customer-owned agents. we have rmcp.
- **DOC:** always document everything your progress in PROGRESS.md file, the project decription and essensials in README.md, and the api endpoints and server capability in an appropret documentation under doc/api/* , doc/something/* you get it!

## 2. Authoritative documents in the repo — READ ALL BEFORE CODING

| File | Why |
| --- | --- |
| `docs/simplixin-architecture.md` | The settled architectural decisions. Do not reopen them. |
| `docs/rust-neon-server-roadmap.md` | **Your primary build spec**: endpoint catalog (~120 endpoints), schema changes, phases, acceptance criteria. |
| `docs/migration-inventory.md` | What Laravel had and what replaced it — use to avoid dropping behavior. |
| `docs/deployment.md` | Current env/secrets/Edge Function deployment conventions to translate. |
| `reference.migrations/20261117000001…11_*.sql` | The 11 existing migrations — your schema starting point. |
| `docs/zernio-supabase-integration.md` | Zernio API details (rate limits, idempotency, TTLs, webhook contract). Historical but accurate on provider behavior. |

The Laravel source at `/home/byte/Documents/node/trypost`, or the Next.js pages/components. You own the new Rust server, its DB migrations, its tests, and new docs you create.

## 3. Existing state you are replacing (concrete facts)

**Database (96 tables in 11 migrations, all apply cleanly today):**
- Public tables: `organizations`, `organization_members`, `workspaces`, `workspace_members`, `invitations`, `profiles`, `plans`, `plan_features`, `subscriptions`, `subscription_events`, `entitlements`, `entitlement_grants`, `usage_allowances`, `usage_meters`, `usage_records`, `overage_records`, `invoices`, `invoice_lines`, `payment_transactions`, `discounts`, `discount_redemptions`, `manual_adjustments`, `social_providers`, `social_platform_capabilities`, `social_provider_settings`, `social_connections`, `social_accounts`, `social_posts`, `social_post_destinations`, `social_post_events`, `publishing_jobs`, `publish_fallbacks`, `provider_webhook_receipts`, `inbox_conversations`, `inbox_messages`, `ad_campaigns`, `ad_campaign_metrics`, `brands`, `products_services`, `campaigns`, `strategies`, `content_ideas`, `idea_stages`, `content_templates`, `content_posts`, `content_post_publications`, `labels`, `signatures`, `post_notes`, `post_note_reactions`, `post_note_mentions`, `rss_collections`, `rss_feeds`, `rss_feed_items`, `repurposing_workflows`, `repurposing_items`, `media_assets`, `media_asset_links`, `media_retention_policies`, `webhooks`, `webhook_deliveries`, `realtime_events`, `audit_logs`, `changelog_entries`, `changelog_entry_views`, `ai_providers`, `ai_models`, `agents`, `agent_versions`, `agent_configs`, `agent_sessions`, `agent_messages`, `agent_executions`, `agent_tool_calls`, `agent_approvals`, `knowledge_sources`, `knowledge_documents`, `knowledge_chunks`, `embeddings` (vector(1536) + HNSW), `embedding_jobs`, `workspace_memories`, `ai_usage_records`, `job_definitions`, `job_runs`, `dead_letters`, `scheduled_jobs`, `role_permissions`.
- Private tables (never client-readable): `idempotency_keys`, `rate_limit_counters`, `social_connection_credentials`, `oauth_states`, `payment_provider_refs`, `upload_sessions`, `media_import_jobs`, `storage_bucket_config`.
- SQL functions to port or keep thin SQL equivalents of: `new_id`, `set_updated_at`, `jsonb_merge`, `write_audit_log`, `is_org_member`, `is_org_admin`, `is_workspace_member`, `is_workspace_admin`, `has_workspace_permission`, `workspace_org_id`, `shares_workspace_with`, `accept_invitation`, `get_invitation_by_token`, `has_entitlement`, `get_entitlements`, `record_usage`, `enqueue_job`, `claim_jobs`, `retry_dead_letters`, `cleanup_expired_artifacts`, `dispatch_due_scheduled_jobs`, `cron_heartbeat`, `normalize_provider_error`, `register_media_asset`, `get_media_download_token`, `search_knowledge`, `mark_document_reindex`, `claim_idempotency_key`, `complete_idempotency_key`, `consume_rate_limit`, `claim_publish_fallback`, `list_due_publish_fallbacks`, `create_default_idea_stages`.

**Existing adapters to port to Rust (keep their contracts):**
- `/home/byte/Documents/node/ola/lib/integrations/types.ts` — provider interfaces (`SocialProvider`, capability matrix, normalized domain models, `PublishRequest/Result`, webhook normalization). Zernio implements it in `/home/byte/Documents/node/ola/lib/integrations/zernio-provider.ts`; orchestration with 429 fallback is in `/home/byte/Documents/node/ola/lib/integrations/publishing.ts`.
- `/home/byte/Documents/node/ola/lib/storage/r2.ts` — SigV4 signer (presign PUT/GET/part, multipart start/complete/abort, delete, `putObject`, SSRF guard) here we have aws-sdk-s3.
- `/home/byte/Documents/node/ola/lib/email/` — `EmailProvider` interface, `maileroo.ts` (endpoint `POST https://smtp.maileroo.com/api/v2/emails`, header `X-Api-Key`, `200` returns `{success, data.reference_id}`, `413` not retryable), templates and retry.
- `/home/byte/Documents/node/ola/lib/billing/entitlements.ts` — entitlement check/usage contracts.
- `/home/byte/Documents/node/ola/lib/ai/embeddings.ts` — configurable embedding service, `toPgVector()`.
- `/home/byte/Documents/node/ola/lib/simplixin-services.ts` — the frontend's current expected data shapes (read it to know what the API must return).

**Existing Edge Functions to port:** `_shared` (auth/tenancy/Vault/idempotency/CORS/errors), `media-presign` (R2 presign), `zernio-webhook` (HMAC-SHA256 lowercase-hex signature, event-id dedup into `provider_webhook_receipts`, normalized events/realtime outbox), `mcp` (mcp-lite + Hono, 86 tools across `/home/byte/Documents/node/ola/supabase/functions/mcp/tools/{phase1,social,posts,media,analytics,repurposes,webhooks}.ts`).

**Cloudflare Workers already written:** `/home/byte/Documents/node/ola/cloudflare/{publish-fallback,rss-fetcher,analytics-collector,repurpose-poller,media-importer}/`. Each has a `wrangler.toml` and reads/writes the DB via service credentials. Decide D4 (keep vs port). remember we prefer rust port of this, workers only when needed.

**Secrets (names, never values):** `DATABASE_URL` (Neon), JWT signing key, `ZERNIO_API_KEY`, `ZERNIO_WEBHOOK_SECRET`, R2 (`R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, `R2_BUCKET`, `R2_PUBLIC_BUCKET`, `R2_PUBLIC_BASE_URL`), `MAILEROO_API_KEY`, `MAILEROO_FROM_ADDRESS`, `MAILEROO_FROM_NAME`, embedding provider key/model/dims, optional AI provider keys. Never put any in source, logs, responses, or commits.

## 4. Decisions already made — DO NOT REOPEN

1. Zernio stays primary; no porting of 13+ direct platform integrations now. Provider-independent interface must remain.
2. Billing is provider-independent; entitlements separate from subscriptions; no hardcoded plan names/limits in code; org-level subscription, workspace-level usage; support future agency billing.
3. pgvector in Postgres; no separate vector DB; OpenAI embeddings initial; model/dims/provider configurable; async embedding; selective embedding targets only (brand, products, strategy/campaign, ideas, templates, published posts, conversation summaries, performance insights) — never embed arbitrary rows/comments/events.
4. MCP phased by domain but all 86 tools preserved by name; tools call the same authorized domain services as REST; Streamable HTTP; per-tool permission (read/write/action), rate limits, usage/audit logs, revocable access.
5. Supabase Auth replaced by your own auth; org/workspace membership in Postgres; membership resolved server-side; browser-supplied org/workspace IDs are never proof of membership. we will do jwt for this.
6. R2 mandatory; no Supabase Storage equivalent; client uploads via presigned URLs; server-side R2 only for fallback payloads/media imports.
7. Long-running work off the request path; every job has idempotency, retries, backoff, failure tracking, dead-letter, execution history, workspace attribution.
8. Direct publish to Zernio normally; R2 + Workers only on Zernio 429 (or when `social_provider_settings.store_on_first_request = true` for a self-owned provider). Reuse the same idempotency key.
9. Keep human approval/publishing control; no spam/deception/evasion.
10. Do not delete the Laravel source until functional parity passes.

## 5. Your implementation scope (from the roadmap)

Implement in this order; each phase must compile and have tests before moving on.

**Phase 0 — Foundation:** Rust workspace (`axum`, `tokio`, `sqlx`, `serde`, `jsonwebtoken` or session lib, `argon2`, `tower-http`, `tracing`, `reqwest`, `aws-sdk-s3` pointed at R2, `uuid`, `chrono`/`time`, `utoipa`). Neon-compatible migrations derived from the 11 SQL files (see `docs/rust-neon-server-roadmap.md` §4 — replace `auth.uid()` with `SET LOCAL app.user_id`, drop Supabase-only roles/Vault, keep RLS as second boundary). Config from env. `/health`, `/ready`. Structured errors with JSON shape `{error, code, details?}`. OpenAPI from the endpoint catalog.

**Phase 1 — Auth + tenancy:** users, organizations, workspaces, memberships, invitations, passwords (argon2), email/password register/login, JWT access + rotating refresh sessions stored in DB, email verification/reset via Maileroo, Google/GitHub OAuth, profile/preferences, role permissions, workspace select among actual memberships. Adapt `tests/sql/rls_tests.sql` to `app.user_id` and keep it passing.

**Phase 2 — Core CRUD + media:** all endpoints in roadmap §5.2–§5.6 implemented with sqlx queries including `workspace_id` predicates. R2 adapter + presign route; client-side upload contract unchanged. Labels/signatures soft delete. Ideas/feeds/templates/repurposing with the same payload shapes the frontend already sends (read `lib/simplixin-services.ts` and the relevant components).

**Phase 3 — Provider boundary:** `SocialProvider` trait in Rust, Zernio implementation (profiles, accounts, connect URL, list posts, analytics, publish with `Idempotency-Key`), capability matrix, direct publish + 429 → R2 fallback with same key, webhook verification and normalized events.

**Phase 4 — Billing/entitlements:** plans/features/subscriptions/entitlement grants/usage/overages/invoices/payment transactions/discounts/manual adjustments; `has_entitlement` service used by auth middleware; idempotent usage records; payment webhook abstraction with event-id dedup.

**Phase 5 — Jobs/scheduler:** `job_runs` worker loop with `FOR UPDATE SKIP LOCKED`, retries/backoff/dead letters/execution history/workspace attribution. Port `claim_jobs`, `enqueue_job`, `retry_dead_letters`. Port `claim_publish_fallback` worker or keep the existing Cloudflare worker (D4). DB-local cleanup jobs.

**Phase 6 — Realtime:** `realtime_events` outbox + SSE (or WebSocket) with workspace authorization; preserve the 7 legacy event payload shapes (`post.created`, `post.deleted`, `post.platform.status.updated`, `post.note.changed`, `webhook.log.updated`, plus telegram connect signals) in normalized form.

**Phase 7 — Webhooks + MCP:** inbound (`/v1/webhooks/zernio`, optional Stripe) with HMAC verification and dedup; outbound webhook dispatcher with signing secret in KMS/encrypted private table, 3 retries, pause after 5 failures, 7-day log retention. MCP Streamable HTTP server with all 86 tools ported by name from `supabase/functions/mcp/tools/*.ts`, each calling the same domain services as REST; per-tool permission, audit, rate limit, usage logging.

**Phase 8 — AI/knowledge:** providers/models/agents/versions/configs/sessions/messages/executions/tool calls/approvals; knowledge sources/documents/chunks with versioning and re-embed; async embedding jobs calling configured provider; pgvector HNSW similarity RPC scoped by workspace; usage/cost records.

**Phase 9 — Cutover support:** point the frontend at the Rust API (env base URL), run parity checks, document migration/rollback. Do not delete the Laravel source.

## 6. Required invariants (test these)

- Every workspace-scoped query includes `workspace_id` derived from the authenticated user's membership.
- Cross-workspace access → 404/403, never another tenant's data.
- Publishing operations are idempotent (stable keys persisted before retry); no fake successes.
- Webhooks verify signatures in constant time, dedupe by event id, tolerate duplicates/out-of-order.
- Entitlements gate features server-side; values from DB, not code constants.
- Secrets never appear in responses, logs, errors, analytics, or commits.
- All timestamps UTC at rest; display uses workspace timezone.
- Long-running work is queued, never inline in a request.
- No `unsafe` where avoidable, no panics on user input, no swallowed errors.

## 7. Verification bar before declaring done

- `cargo test` green, including auth/tenant isolation, entitlement enforcement, idempotency, webhook signature/dedup, job retry/backoff, R2 presign shape, and MCP tool permission tests.
- `cargo clippy -- -D warnings` clean; `cargo fmt --check` clean.
- All 11 (adapted) migrations apply to a clean Neon-compatible Postgres; the adapted RLS test passes.
- `pnpm exec tsc --noEmit`, `pnpm lint`, `pnpm build` still pass in the frontend repo with the new API base URL (no frontend rewrites needed beyond env).
- A short `docs/rust-api-status.md` you maintain: endpoint coverage checklist vs roadmap §5, MCP tool coverage 86/86, known gaps.
- Do not claim completion while any §5 endpoint is a stub that fabricates data. Honest "not implemented"/queued states are acceptable only where the roadmap explicitly defers provider work.

## 8. Decisions you SHOULD make (flag briefly, then proceed)

- **D1** auth library vs hand-rolled JWT/session (recommend: hand-rolled with `argon2` + JWT + DB refresh sessions, because Supabase Auth specifics must be replaced exactly).
- **D2** SSE vs WebSocket for realtime (recommend SSE first — simpler, sufficient for the outbox).
- **D3** Neon plan support for `pg_cron`/`pgmq` (recommend: don't rely on them; use Rust worker + `job_runs`).
- **D4** keep existing Cloudflare workers vs port them to Rust (recommend: port them to rust).
- **D5** MCP Rust library vs hand-rolled JSON-RPC 2.0 (recommend: a maintained crate like `rmcp` if it supports Streamable HTTP cleanly, otherwise hand-roll per the MCP spec).

## 9. Start now

Read the documents in §2, inspect the files named in §3, make the D1–D6 choices, write a one-paragraph plan into `docs/rust-api-status.md`, then begin Phase 0. Do not ask the user to re-approve any settled decision. If you hit a genuinely irreversible choice (e.g. deleting data, changing the schema in a way that breaks frontend queries), flag it explicitly before doing it.

## 10. Note

for testing we wont use docker, we will run the database image seprate and the app will use the .env DATABASE_URL to connect to it.
