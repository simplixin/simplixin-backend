# Roadmap: replacing Supabase with a Rust server + Neon Postgres

**Status:** planning document. No implementation yet.
**Audience:** whoever builds the replacement server and database.
**Source of truth for today's app:** `docs/simplixin-architecture.md`, `docs/migration-inventory.md`, `supabase/migrations/20261117000001…11_*.sql`.

---

## 1. Goal and non-negotiables

Replace Supabase (Auth, PostgREST, Edge Functions, Realtime, Vault, pg_cron/pgmq) with:

- **Application server:** Rust (recommended `axum` + `tokio` + `sqlx`), deployed as a container.
- **Database:** Neon Postgres (serverless Postgres). Keep the existing SQL migrations — Neon is real Postgres, so most schema carries over.
- **Object storage:** Cloudflare R2 (already in use). Never move binaries into Postgres.
- **Execution:** keep Cloudflare Workers/Queues/Workflows where they already exist, or move them into Rust workers — decide in §3.
- **Social provider:** Zernio behind the provider-independent interface. Do not couple the app to Zernio response shapes.
- **Email:** Maileroo behind the email interface.
- **Payments:** provider-independent billing/entitlements. No Stripe dependency required.
- **MCP:** ~86 tools, Streamable HTTP, workspace-scoped.
- **AI/vector:** pgvector in Neon, configurable embedding provider (OpenAI initial).
- **Multi-tenancy:** organizations → workspaces → workspace-scoped rows. Authorization enforced server-side; DB RLS as a second boundary.

---

## 2. What exists today (inventory to replace)

| Current capability | Location | Replacement target |
| --- | --- | --- |
| SQL schema, RLS, triggers, RPCs | `supabase/migrations/01…11` | Neon migrations (reuse SQL with edits in §4) |
| Supabase Auth | `lib/supabase/client.ts`, `server.ts` | Rust auth module + auth tables |
| PostgREST CRUD | `lib/simplixin-services.ts` | Rust REST endpoints (§5) |
| `useInertiaPage`-style page loading | `usePageResource` in services | Dedicated page-data endpoints |
| Edge Function `_shared` | `supabase/functions/_shared/` | Rust middleware (auth, tenancy, errors, idempotency, Vault) |
| `zernio-webhook` | Edge Function | Rust webhook route |
| `media-presign` | Edge Function | Rust R2 presign route |
| `mcp` (mcp-lite, 86 tools) | Edge Function | Rust MCP server |
| Zernio adapter | `lib/integrations/` | Rust provider module |
| R2 adapter (SigV4) | `lib/storage/r2.ts` | Rust R2 client (`aws-sdk-s3` with R2 endpoint) |
| Maileroo adapter + React Email | `lib/email/` | Rust email module + server-rendered templates |
| Entitlement RPC | `has_entitlement()` | Rust entitlement service + DB functions |
| Embedding service | `lib/ai/embeddings.ts` | Rust embedding client |
| Queue/jobs | `job_runs`, `claim_jobs()` | Rust worker loop or keep Cloudflare |
| Realtime outbox | `realtime_events` | WebSocket broadcast / SSE |
| Vault secrets | `vault_read_secret()` | Environment/KMS/encrypted `private.secrets` |
| Cloudflare workers | `cloudflare/*` | Keep or port (decision §3) |

---

## 3. Decisions to settle before coding

1. **Auth:** roll your own (argon2 + JWT + refresh tokens) or adopt a Rust auth crate/service? Rolling your own requires careful email verification, reset, OAuth callback handling, session revocation.
2. **Realtime:** WebSocket server in Rust (broadcast per workspace), SSE, or polling `realtime_events`? RLS/authorization must apply to subscriptions.
3. **Scheduler/queues:** Neon may or may not offer `pg_cron`/`pgmq` on your plan. Safest design: DB-backed `job_runs` + Rust worker loop (or keep the existing Cloudflare cron workers). Do not rely on Supabase-only extensions.
4. **Cloudflare workers:** keep them (they already work with R2 and the DB via service credentials) or move execution into Rust workers. Keeping them avoids rewriting durable publishing/media logic.
5. **MCP library:** use a Rust MCP crate (e.g. `rmcp`) or implement JSON-RPC 2.0 + Streamable HTTP manually. Either way, port the 86 tools to call the same domain services as the REST API.
6. **Rust deployment target:** Fly.io / Railway / a container host. Neon auto-scales; the Rust server can be a single container with horizontal scaling later.

---

## 4. Database migration notes (Supabase → Neon)

Reuse `supabase/migrations/*.sql` as the starting point, with these changes:

- **Remove Supabase-only objects:** `auth.uid()`, `auth.jwt()`, `auth.users`, `vault.*`, `storage.*`. Replace `auth.uid()` with a session variable such as `current_setting('app.user_id', true)::uuid`, set by the Rust server with `SET LOCAL app.user_id = …` inside a transaction. Keep `auth.users` as a normal `public.users` table if you roll your own auth.
- **Extensions:** `pgcrypto`, `vector` (pgvector) are available on Neon. Verify `pg_cron`/`pgmq`; if unavailable, drop them and rely on `job_runs` + external workers.
- **RLS:** Neon supports RLS. Keep the policies but rewrite predicates to use `app.user_id` / `app.workspace_id` session settings. The Rust server remains the primary authorization layer.
- **Roles/grants:** Supabase roles `anon`, `authenticated`, `service_role` do not exist. Either create equivalent roles or grant to a single app role and rely on server-side authorization.
- **RPCs:** `has_entitlement`, `record_usage`, `claim_jobs`, `claim_publish_fallback`, `list_due_publish_fallbacks`, `accept_invitation`, `get_invitation_by_token`, `register_media_asset`, `get_media_download_token` — port to Rust service functions; keep thin SQL equivalents only where they simplify atomic operations.
- **Seed data:** reuse `20261117000009_seed_data.sql` (plans, entitlements, providers, capability matrix, job definitions, buckets).
- **Legacy files:** the old `20261112*` Zernio migrations were removed — do not restore them.
- **Caveat already found:** partial-unique constraints must be partial *indexes* (fixed in current migrations); keep that shape.

Verified baseline: the 11 migrations apply cleanly in order and the RLS isolation test (`tests/sql/rls_tests.sql`) passes.

---

## 5. Endpoint catalog (Rust HTTP API)

All endpoints require a Bearer JWT except explicitly public ones. Every workspace-scoped request must resolve membership **server-side** from the token; never accept a workspace id as proof of membership (an `X-Simplixin-Workspace` header may select among workspaces the user actually belongs to).

### 5.1 Auth & identity (public unless noted)

| Method | Path | Purpose |
| --- | --- | --- |
| POST | `/v1/auth/register` | email/password signup → create user, organization, default workspace, owner membership; send verification email |
| POST | `/v1/auth/login` | password → JWT access + refresh token; rate limit |
| POST | `/v1/auth/refresh` | refresh token rotation |
| POST | `/v1/auth/logout` | revoke refresh session |
| POST | `/v1/auth/verify-email` | consume signed token |
| POST | `/v1/auth/resend-verification` | Maileroo |
| POST | `/v1/auth/forgot-password` | send reset link |
| POST | `/v1/auth/reset-password` | consume reset token, set new password |
| GET | `/v1/auth/me` | current user + profile + memberships |
| GET | `/v1/auth/oauth/{google\|github}` | provider redirect |
| GET | `/v1/auth/oauth/{google\|github}/callback` | link/login, create user if new |
| DELETE | `/v1/auth/connected-accounts/{provider}` | unlink (refuse if last login method) |
| GET | `/v1/invitations/{token}` | public invite preview by token hash |
| POST | `/v1/invitations/{token}/accept` | create/link user, add memberships |
| POST | `/v1/invitations/{token}/decline` | delete invite |

### 5.2 Organizations, workspaces, members

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/v1/workspaces` | workspaces the caller belongs to |
| POST | `/v1/workspaces` | create workspace in caller's org (plan limit check) |
| GET | `/v1/workspaces/{id}` | workspace detail + role |
| PATCH | `/v1/workspaces/{id}` | rename/settings |
| DELETE | `/v1/workspaces/{id}` | guarded delete (cannot delete last workspace) |
| GET | `/v1/workspaces/{id}/members` | list members/invites |
| POST | `/v1/workspaces/{id}/invites` | invite by email (admin) |
| DELETE | `/v1/workspaces/{id}/invites/{invite}` | cancel invite |
| PATCH | `/v1/workspaces/{id}/members/{user}` | change role/requires_approval |
| DELETE | `/v1/workspaces/{id}/members/{user}` | remove member; revoke tokens |
| GET/PATCH | `/v1/profile` | profile fields/preferences |
| PATCH | `/v1/profile/notifications` | notification switches |
| GET | `/v1/organizations/{id}/subscription` | subscription + entitlements |

### 5.3 Social providers (Zernio via interface)

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/v1/providers` | provider catalog + capability matrix |
| GET | `/v1/connections` | connected profiles |
| POST | `/v1/connections/{platform}/connect` | create OAuth URL via provider |
| GET | `/v1/connections/{platform}/callback` | finish provider OAuth |
| DELETE | `/v1/connections/{id}` | disconnect |
| GET | `/v1/social-accounts` | list accounts (filtered by workspace) |
| GET/PATCH | `/v1/social-accounts/{id}` | account detail / posting schedule |
| POST | `/v1/social-accounts/{id}/schedule/generate` | generate weekly slots |
| POST | `/v1/social-accounts/{id}/schedule/copy` | copy from another account |
| POST | `/v1/social-accounts/{id}/sync` | enqueue provider sync |
| GET | `/v1/social-accounts/{id}/pinterest-boards` | queued provider request |
| GET | `/v1/social-accounts/{id}/discord-channels` | queued provider request |
| GET | `/v1/social-accounts/{id}/instagram-audio` | queued provider request |

### 5.4 Posts, publishing, notes

| Method | Path | Purpose |
| --- | --- | --- |
| GET/POST | `/v1/posts` | list/create posts (draft/scheduled/queued/publish-now) |
| GET/PATCH/DELETE | `/v1/posts/{id}` | detail/update/delete |
| POST | `/v1/posts/batch` | one post per destination, shared group id |
| POST | `/v1/posts/{id}/publish` | enqueue publish (Zernio direct, R2 fallback on 429) |
| POST | `/v1/posts/{id}/approve` / `/reject` | approval workflow |
| POST | `/v1/posts/{id}/recurrence` / DELETE | set/clear recurrence |
| PATCH | `/v1/posts/{id}/schedule` | reschedule/queue move |
| GET | `/v1/posts/{id}/events` | normalized provider events |
| POST | `/v1/posts/link-preview` | enqueue preview retrieval |
| POST | `/v1/posts/ai-assist` | enqueue AI suggestion |
| GET/POST | `/v1/posts/{id}/notes` | internal notes |
| PATCH/DELETE | `/v1/posts/{id}/notes/{note}` | edit/delete own note |
| PUT/DELETE | `/v1/posts/{id}/notes/{note}/reactions` | emoji reaction |
| GET | `/v1/posts/{id}/mentionables` | workspace members |

### 5.5 Media (R2 metadata only)

| Method | Path | Purpose |
| --- | --- | --- |
| POST | `/v1/media/presign` | workspace-scoped presigned PUT/GET/part URL (client uploads directly to R2) |
| POST | `/v1/media/multipart` | start/complete/abort multipart upload |
| GET | `/v1/media` | list `media_assets` |
| DELETE | `/v1/media/{id}` | delete R2 object + metadata |
| POST | `/v1/media/import` | enqueue HTTPS-only SSRF-guarded import |
| GET | `/v1/media/{id}/download-url` | signed download URL (private/public) |

### 5.6 Content, labels, feeds, templates, repurposing

| Method | Path | Purpose |
| --- | --- | --- |
| GET/POST | `/v1/ideas`, `/v1/ideas/{id}` | ideas CRUD |
| DELETE | `/v1/ideas` | bulk delete |
| POST | `/v1/ideas/{id}/duplicate` / `/move` | duplicate / stage move |
| GET/POST/PATCH/DELETE | `/v1/idea-stages[/{id}]` | idea board columns/reorder |
| GET/POST | `/v1/feeds`, `/v1/feed-collections` | RSS feeds + collections |
| POST | `/v1/feeds/{id}/refresh` | enqueue fetch |
| GET/POST | `/v1/feed-items/{id}/idea`, `/import-image` | save as idea/media |
| GET/POST | `/v1/templates[/{id}]` | content templates |
| GET/POST | `/v1/labels[/{id}]`, `/v1/signatures[/{id}]` | soft-deletable labels/signatures |
| GET/POST | `/v1/repurposes[/{id}]` | repurposing workflows |
| POST | `/v1/repurposes/{id}/{activate\|pause\|resume\|disable}` | lifecycle |
| GET | `/v1/repurposes/{id}/items` | discovered items |

### 5.7 Analytics, inbox, ads

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/v1/analytics/report` | workspace report from stored data |
| GET | `/v1/analytics/publications/{id}` | publication metrics |
| GET | `/v1/analytics/channels/{id}` | channel insights |
| GET | `/v1/analytics/channels/{id}/publications` | ranked posts |
| POST | `/v1/analytics/collect` | enqueue collector |
| GET | `/v1/inbox/conversations`, `/v1/inbox/messages` | provider-independent inbox |
| POST | `/v1/inbox/messages/{id}/reply` | outbound reply (queued) |
| GET | `/v1/ads/campaigns` | campaigns/metrics |

### 5.8 Billing, entitlements, webhooks, API keys

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/v1/plans` | plan catalog (data-driven) |
| GET | `/v1/subscriptions` | current subscription |
| POST | `/v1/subscriptions/manual` | admin activation/adjustment |
| GET | `/v1/entitlements` | resolved entitlements for workspace |
| POST | `/v1/usage` | idempotent usage record |
| GET | `/v1/invoices`, `/v1/payment-transactions` | billing history |
| POST | `/v1/payments/webhook` | provider-agnostic webhook + dedup |
| GET/POST/PATCH/DELETE | `/v1/webhooks[/{id}]` | outbound webhooks (secret in KMS, never returned) |
| POST | `/v1/webhooks/{id}/test`, `/rotate-secret` | queued actions |
| GET/POST | `/v1/webhook-logs` | delivery logs + replay |
| GET/POST/DELETE | `/v1/api-keys` | server-only tokens; one-time display |

### 5.9 AI, knowledge, embeddings

| Method | Path | Purpose |
| --- | --- | --- |
| GET/POST | `/v1/ai/providers`, `/v1/ai/models` | provider/model config |
| GET/POST | `/v1/agents[/{id}]`, `/{version}` | agent definitions/versions |
| POST | `/v1/agents/{id}/sessions` | start session |
| POST | `/v1/agents/{id}/execute` | enqueue execution (async job) |
| GET | `/v1/agents/executions/{id}` | status/tool calls/approvals |
| POST | `/v1/agents/approvals/{id}/{approve\|reject}` | human-in-the-loop gate |
| GET/POST | `/v1/knowledge/sources`, `/documents` | versioned documents |
| POST | `/v1/knowledge/documents/{id}/reindex` | async embedding job |
| POST | `/v1/knowledge/search` | workspace-scoped pgvector similarity RPC |
| GET | `/v1/ai/usage` | usage/cost records |

### 5.10 MCP, jobs, realtime, ops

| Method | Path | Purpose |
| --- | --- | --- |
| ANY | `/mcp` | MCP Streamable HTTP (JSON-RPC 2.0), Supabase/own JWT auth, 86 tools |
| GET | `/health`, `/ready` | liveness/readiness |
| GET | `/v1/jobs` | job status/history (workspace-scoped) |
| POST | `/v1/jobs/{id}/retry` | requeue dead-letter job |
| GET | `/v1/events/stream` | SSE/WebSocket realtime stream (workspace auth) |
| POST | `/v1/webhooks/zernio` | HMAC-verified, idempotent provider webhook |
| POST | `/v1/webhooks/stripe` (optional) | payment provider webhook |

---

## 6. Cross-cutting behaviors to implement

- **Tenancy:** resolve org/workspace from JWT + membership table. Every query includes `workspace_id`. DB RLS second boundary via `SET LOCAL app.user_id`.
- **Idempotency:** `private.idempotency_keys` claim/complete pattern; publishing uses stable keys; webhook event-id receipts; usage records unique key.
- **Rate limits:** per workspace/user/IP buckets (`private.rate_limit_counters`): API 60/min, media import 30/min, AI 10/min, MCP OAuth 30/min IP.
- **Retries/backoff:** `job_runs` with attempts, max_attempts, next_run_at, dead_letter; `publish_fallbacks` with Retry-After aware backoff and max attempts.
- **Audit:** `audit_logs` for writes, MCP tool calls, admin actions.
- **Secrets:** store provider/payment/AI secrets in a KMS or encrypted `private.secrets`; never return decrypted values.
- **Time:** canonical timestamps UTC; display workspace timezone.
- **Email:** Maileroo REST adapter; React Email templates ported to Rust-rendered HTML (or Tera/Askama templates) with the same copy.
- **Webhook verification:** HMAC-SHA256 lowercase hex over raw body; constant-time compare; tolerate duplicates/out-of-order.

---

## 7. Build order (phases)

1. **Foundation:** Neon project, migrations (§4), Rust skeleton (axum, sqlx, JWT middleware, error model, tracing), health endpoints.
2. **Auth + tenancy:** users, orgs, workspaces, memberships, invites, JWT/refresh, email verification/reset via Maileroo, RLS session vars.
3. **Core CRUD:** social accounts, posts, labels, signatures, ideas, feeds, templates, repurposing, media presign/R2.
4. **Provider boundary:** Zernio adapter, capability matrix, direct publish, 429 → R2 fallback worker.
5. **Billing/entitlements:** plans, subscriptions, usage metering, entitlement service used by middleware.
6. **Jobs/queues:** `job_runs` worker, dead letters, retry; move or keep Cloudflare workers.
7. **Realtime:** `realtime_events` outbox + SSE/WebSocket with workspace authorization.
8. **Webhooks/MCP:** inbound/outbound webhooks; MCP server + 86 tools calling domain services.
9. **AI/vector:** knowledge documents/chunks, embedding jobs, pgvector HNSW search, agent foundation.
10. **Verification & cutover:** run parity suite, then delete Laravel source (only after parity).

---

## 8. Acceptance criteria

- Every endpoint in §5 exists and is covered by tests.
- Cross-workspace reads/writes return 404/403; RLS test adapted to `app.user_id` session variable passes.
- Auth register/login/verify/reset/invite work end to end with Maileroo.
- Zernio publish works directly; 429 path stores in R2 and retries with the same idempotency key.
- R2 presigned upload works from the browser; server never proxies media bytes or holds R2 credentials in the browser.
- Entitlements gate features server-side; plan names/limits come from DB, not code.
- MCP tools respect workspace permissions; no service credentials exposed.
- Realtime events reach only members of the workspace.
- Background jobs retry, dead-letter, and record workspace attribution.
- `pnpm build` (frontend) still passes with the Rust API base URL configured.

---

## 9. Suggested Rust crate set (not mandatory)

`axum`, `tokio`, `sqlx` (Postgres + migrations), `serde`, `jsonwebtoken`, `argon2`, `tower-http` (CORS/tracing), `reqwest`, `aws-sdk-s3` (R2 S3 API), `utoipa` (OpenAPI from the §5 catalog), `tracing`/`opentelemetry`, `rmcp` (or hand-rolled JSON-RPC for MCP), `tera`/`askama` (email templates), `uuid`, `chrono`/`time`.

---

## 10. Things NOT to redo

- Do not build a Supabase Storage replacement — R2 already covers it.
- Do not port Laravel controllers or Passport — the service layer is the source of truth.
- Do not hardcode plan names/limits or embed provider response shapes in handlers.
- Do not store OAuth tokens, signing secrets, or service credentials in client-readable tables/responses.
- Do not delete `docs/zernio-supabase-integration.md` or the Laravel source until parity passes (historical reference).
