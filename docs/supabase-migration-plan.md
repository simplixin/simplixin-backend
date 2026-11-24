# Laravel → Supabase backend migration plan

Inspection date: 2026-11-17. **Status: inspection only — no implementation yet.**

Sources inspected:
- Current app: `/home/byte/Documents/node/ola`
- Laravel source: `/home/byte/Documents/node/trypost`

---

## 1. What Inertia is

Inertia.js is a thin protocol that glues a server-rendered backend (Laravel) to a client-side component framework (Vue 3 here). It is **not** an API framework, a service, or a database — there is no Inertia server process.

How it behaves:

1. **First navigation** — Laravel renders a normal HTML document containing a `data-page` attribute with JSON: `{ component: "publish/Index", props: { ... }, url, version }`. The Vue app boots and renders that named page component with those props.
2. **Later navigations** — the Inertia client issues a fetch with `X-Inertia: true`. Instead of HTML, Laravel replies with just the JSON page object. The client swaps the Vue component and props and updates the browser URL with the History API. That is how you get an SPA without hand-writing a REST API.
3. **Mutations** — `router.post/put/delete` or `useForm()` post to ordinary Laravel routes with the CSRF token from a `<meta name="csrf-token">` tag. Laravel returns a redirect, which Inertia follows as another JSON page object. Validation failures come back as HTTP 422 with `{ message, errors: { field: [messages] } }`, exposed to the form as field errors.

Why it matters here: the Next.js port I just built deliberately **emulated** Inertia on the client. `lib/trypost-client.ts::laravelInertiaPage()` sends `X-Inertia: true` and returns `{ component, props }`; `lib/trypost-page.ts::useInertiaPage()` feeds those props into every page; `laravelRequest()` handles mutations and 422 error maps. `NEXT_PUBLIC_TRYPOST_BACKEND_URL` points at the Laravel origin, and `lib/supabase/proxy.ts` was changed to stop gating these Laravel-owned routes.

When Laravel is removed, **Inertia disappears entirely**: no page objects, no session cookie, no CSRF meta tag, no Laravel redirects. Next.js owns routing and rendering; Supabase owns data and authorization.

---

## 2. What is there today

### 2.1 Current Supabase side in `ola`

| Item | Current state |
| --- | --- |
| `supabase/config.toml` | project `ola`, Postgres 17, Auth/Realtime/Storage/Studio/Analytics enabled, Edge runtime Deno 2, Storage limit 50 MiB, `storage.vector` **disabled** (this is Storage's vector bucket feature, not pgvector) |
| Migrations | 2 imperative SQL files: `zernio_workspace_foundation` (workspaces, zernio_profiles, webhook events) and `zernio_provider_cache` (provider response cache). All Zernio-specific. |
| Edge Functions | 1: `zernio-webhook` (HMAC-SHA256 `X-Zernio-Signature`, event-id dedup, receipt metadata only, `verify_jwt = false`) |
| Server code | `lib/zernio.ts` (server-only Zernio REST adapter with TTL cache + refresh lease), `lib/workspaces.ts`, `lib/supabase/{client,server,proxy}.ts` |
| Env | `NEXT_PUBLIC_SUPABASE_*`, server-only `SUPABASE_SECRET_KEY`, `ZERNIO_API_KEY`, `APP_BASE_URL`, `ZERNIO_PROFILE_OWNER_USER_ID`, `NEXT_PUBLIC_TRYPOST_BACKEND_URL` |

The user will delete all Supabase tables, data, and functions — so the new migrations are written from scratch, not as deltas.

### 2.2 Laravel backend being replaced

| Dimension | Scale |
| --- | --- |
| Final DB schema | **53 tables** (≈42 domain + framework cache/jobs/session + Passport OAuth + Telescope debug). All domain IDs are UUID/UUIDv7; almost every domain table carries `workspace_id` → good RLS fit. |
| Migrations history | ~150 files; many tables were later dropped (`post_platforms` merged into `posts`, `post_comments`→`post_notes`, automations removed). |
| Pages / endpoints | 45 Inertia pages, ~150 controller/route endpoints |
| Tenancy | 3 levels: `accounts` (billing owner) → `workspaces` → all resources. `user_workspace` membership pivot (`is_admin`, `requires_approval`). ~30 policy classes; cross-tenant reads return **404** (`denyAsNotFound`). Web uses `current_workspace_id` switcher; API/MCP binds workspace to the **token** instead. |
| Background work | **19 scheduled commands**, ~50 job classes, Redis/Horizon with per-platform queues, retries (up to 20), backoff, `ShouldBeUnique` locks, `lockForUpdate`, conditional-UPDATE claiming, `afterCommit` side effects |
| Realtime | Laravel Reverb/Echo with 3 private channel families (`workspace.*`, `post.*`, `webhook.*.logs`) and 7 broadcast events |
| Media | local/S3/R2/Spaces disks, 5 MiB chunked multipart upload, 24 h temp retention, 730-day post-history pruning, Unsplash/Canva/Google imports |
| Billing | Stripe via Cashier: plans, subscriptions, offers, trials, portal, webhook listeners with 1-day event-id dedup |
| MCP | Laravel Passport OAuth + MCP server with ~80 tools mirroring web/API logic |
| AI | Text generation only (idea generator, alt text, writing assistant, shortener). **No embeddings, vector columns, semantic search, RAG, or full-text indexes anywhere.** `laravel/ai` has unused embedding/reranking config boilerplate. |

### 2.3 Frontend in `ola`

67 Next.js page files covering all 45 source pages, with shared shells and UI primitives. Its data layer (`lib/trypost-client.ts`, `lib/trypost-page.ts`) is still the Laravel/Inertia boundary and is the main thing that must be rewired.

---

## 3. What we will do — target architecture

### 3.1 Laravel → Supabase mapping

| Laravel | Supabase target |
| --- | --- |
| `users`, Passport OAuth | **Supabase Auth** (`auth.users`) + `public.profiles` for prefs/onboarding/attribution. Google/GitHub via Auth providers. |
| `accounts`, `workspaces`, `user_workspace`, `invites` | Postgres tables `accounts`, `workspaces`, `workspace_members`, `invitations` with **RLS on every table**; membership checked from `workspace_members`, never from client input or JWT metadata. |
| Policies / `denyAsNotFound` | RLS policies using `exists (select 1 from workspace_members …)` plus RPC helpers that return not-found for cross-tenant IDs. |
| `social_accounts` tokens, `media_source_connections`, `webhooks.signing_secret` | `private` schema tables (no anon/authenticated grants) + Vault for global secrets; Edge Functions read with service role. Never selectable by clients. |
| `posts`, `notes`, labels, ideas, feeds, templates, repurposes, analytics snapshots, changelog | Postgres tables with UUID keys, `workspace_id`, constraints, indexes, RLS, `updated_at` triggers. CRUD via PostgREST where policy-safe; complex operations via RPC/Edge Functions. |
| Controllers (≈150 endpoints) | Edge Functions grouped by domain: `_shared` (auth/tenancy/CORS/errors/idempotency), `posts`, `channels`, `publishing`, `analytics`, `media`, `billing`, `webhooks`, `mcp`, `admin`. |
| 19 cron commands | **pg_cron** (UTC), with `pg_advisory_xact_lock` to reproduce `withoutOverlapping`/`onOneServer`. |
| Redis/Horizon queues (~50 jobs) | **pgmq** queue tables (or a job table + `FOR UPDATE SKIP LOCKED`) with explicit status, attempts, backoff, unique keys, idempotency keys, dead-letter retention. Cron-invoked Edge Functions process bounded batches (Edge Functions are not long-lived workers). |
| Redis cache / `cache` table | Short-lived `provider_cache` table with TTL + `refreshing_until` lease (the existing Zernio cache pattern) and cron eviction. |
| `sessions`, `jobs`, `failed_jobs`, Telescope | Not ported — Supabase Auth owns sessions; pgmq owns queues; observability via Edge Function logs + event tables. |
| Reverb/Echo | **Supabase Realtime**: `postgres_changes` on `posts`, `post_notes`, `webhook_logs` with RLS; Broadcast for ephemeral connect/unlock signals. Preserve the 7 event payload shapes. |
| Local/S3 media + chunked upload | **Supabase Storage**: private `media` bucket + public bucket, signed/resumable uploads, `media_assets` metadata table, retention cron. Remote imports via Edge Functions with SSRF guards. |
| Stripe/Cashier | `checkout` + `billing-webhook` Edge Functions, `plans/subscriptions/subscription_items/offers` tables, Vault for Stripe keys, event-id receipt table for dedup. |
| Passport + MCP server | `api_keys` / `mcp_clients` / `mcp_grants` tables, Supabase Auth for consent, and an **MCP Edge Function** implementing Streamable HTTP with a tool registry (phase tools in by domain; ~80 tools total). |
| Outbound signed webhooks | `webhooks` + `webhook_logs` tables, `webhook-dispatch` Edge Function (HMAC-SHA256, 3 retries, 60 s backoff, pause after 5 failures, 7-day log retention), triggered by DB changes via queue. |
| Inbound Telegram/Stripe webhooks | `verify_jwt = false` Edge Functions with secret-token/HMAC verification, event-id receipt table, tolerate duplicates/out-of-order. |
| pgvector | **New capability, not a port.** Enable `vector` extension, embeddings table(s), HNSW index, RPC semantic search, and an embedding-generation Edge Function. Needs decisions (provider, what to embed). |

### 3.2 Authorization rules we must preserve

- One account per user; owner/admin/member roles; members with `requires_approval` cannot publish directly.
- Direct publish = owner OR admin OR member without approval requirement; approvals use a 120 s lock and record requester/approver.
- Cross-tenant resource access → 404, not 403.
- Workspace for web requests comes from membership + explicit `workspace_id` in the request; **never from client-supplied JWT metadata**.
- API/MCP tokens are workspace-bound with scopes; subscription gates where applicable.
- No `SECURITY DEFINER` as a blanket bypass; keep helpers narrow and use RLS as the enforcement layer.
- Provider tokens, signing secrets, and service-role keys never reach the browser, logs, analytics, or commits.

### 3.3 Frontend rewiring

- Replace `lib/trypost-client.ts` / `useInertiaPage` with typed Supabase data access: PostgREST queries + RPC calls via `@supabase/ssr` server client where possible, SWR for client-side revalidation where interaction needs it.
- Remove `NEXT_PUBLIC_TRYPOST_BACKEND_URL`, `ZERNIO_*`, and the Zernio adapter/functions/migrations if fully retired.
- Keep the existing pages, shells, and UI — only swap the data layer and error semantics (no more Inertia page objects).
- Update `AGENTS.md`, `README.md`, `PROGRESS.md`, `docs/`, and `.env.example`.

---

## 4. Decisions needed before implementation

1. **Social platform strategy (biggest scope fork).** Either (a) port TryPost's direct integrations — 13+ OAuth flows and per-platform publishers for X, LinkedIn, TikTok, Facebook, Instagram, Threads, Pinterest, Discord, Telegram, Bluesky, Mastodon, YouTube, Google Business — into Edge Functions; or (b) keep the existing single-provider **Zernio** adapter behind the Supabase boundary and drop direct integrations. Option (a) is a very large effort; option (b) is far smaller but keeps a third-party dependency.
2. **Billing.** Full Stripe port (checkout, portal, webhooks, trials/offers) or a simplified plan/subscription table?
3. **Vector embeddings.** Laravel has none. Confirm this is net-new; choose provider (OpenAI / Voyage / Supabase-hosted) and what to embed (ideas, templates, posts, feed items) and whether semantic search replaces any existing feature or is additive.
4. **MCP scope.** Implement all ~80 tools at parity, or start with the highest-value domains and expand?
5. **Auth/team model.** Confirm Supabase Auth for all users including Google/GitHub, and full invite/approval workflow parity.
6. **Data retention/backfill.** Existing Supabase data will be deleted; confirm there is nothing to preserve and that migrations should start clean.

---

## 5. Proposed implementation order

1. **Clean foundation** — new migrations from scratch: extensions (`pgcrypto`, `vector`, `pg_cron`, `pgmq`), `profiles`, `accounts`, `workspaces`, `workspace_members`, `invitations`, RLS policies, membership helpers, `updated_at` triggers, indexes.
2. **Auth + tenancy** — Supabase Auth providers, invite/accept RPCs, workspace switch, ability flags, not-found semantics.
3. **Core content tables** — channels, posts, notes, labels, signatures, ideas, feeds, templates, repurposes, analytics snapshots, webhooks, changelog. RLS + indexes + triggers.
4. **Shared Edge Function layer** — auth, tenancy, CORS, error mapping, idempotency, rate limits, Vault access.
5. **Publishing + provider integration** — decision #1 applies here; durable queue + publishing state machine + token refresh + reconciliation.
6. **Storage + media** — buckets, signed/resumable uploads, imports, retention jobs.
7. **pg_cron + pgmq** — port the 19 schedules and job contracts; advisory locks, retries, dead-letter handling.
8. **Realtime** — Realtime publications + RLS; wire the 7 event payloads into the existing UI.
9. **Analytics** — collectors/sync states, report RPCs, export Edge Function.
10. **Billing + webhooks + MCP** — decision #2/#4.
11. **pgvector** — decision #3, additive feature.
12. **Cutover** — rewire frontend, delete Laravel boundary/env vars, update docs, run full verification (`tsc`, `lint`, `build`, migration `db push --dry-run`, function smoke tests).
