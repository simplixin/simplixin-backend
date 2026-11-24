# Simplixin — authoritative architecture decisions

These decisions supersede the exploratory options in `supabase-migration-plan.md`. Do not reopen them without an explicit instruction.

## Social integrations
- **Zernio remains the primary social provider.** Do not port TryPost's 13+ direct platform integrations now.
- Applications depend on a **provider-independent social integration interface** (accounts, OAuth, publishing, media, history, analytics, inbox, ads, webhooks, capability matrix). Zernio is an implementation of that interface.
- Normalize provider responses into Simplixin domain models; represent unsupported capabilities explicitly; never assume uniform platform capabilities.
- Preserve and integrate the existing Zernio migrations, `zernio-webhook` function, `lib/zernio.ts`, and Zernio env vars.
- Zernio's own account limits/pricing are unrelated to Simplixin entitlements — our plans decide account limits.

## Billing and entitlements
- Payment-provider-independent billing domain: plans, plan features, subscriptions, lifecycle, entitlements, allowances, metering, overages, invoices, payment transactions, provider references, discounts, manual activation/adjustments, renewal/expiration, webhook reconciliation.
- **A subscription is not an entitlement.** Entitlements independently gate: account connections, AI Assistant, AI Growth, autonomous agents, AI models, MCP, workflows, analytics, inbox, extra AI usage.
- Organization-level subscriptions; workspace-level usage accounting; support future agency billing (one org paying for many client workspaces).
- No hardcoded plan names or limits in application code.

## Vector / semantic memory
- Net-new capability. pgvector in Postgres; **no separate vector database**.
- Provider-independent embedding service; **OpenAI is the initial provider**. Model name, dimensions, and provider are configurable.
- Targets (prioritized): brand profiles/guidelines, products/services, strategies/campaign briefs, ideas/content plans, templates, published posts, conversation summaries/decisions, performance insights. Do not embed arbitrary records, raw comments, messages, or events.
- Knowledge source → document → chunk architecture; versioning, re-embedding, HNSW index, workspace-scoped similarity RPCs, tenant isolation in every path, deletion/re-index support. Embedding generation is asynchronous.

## MCP
- Phase by domain, but inventory and preserve all ~80 legacy tools.
- MCP tools call the **same authorized domain services** as the frontend and managed agents — no controller re-ports.
- Streamable HTTP. Supabase Auth identity, explicit consent, workspace-scoped access, per-tool permissions, read/write/action separation, rate limits, usage logs, audit records, revocable access. No service-role exposure, no cross-tenant tool arguments.
- Phase 1: workspace/brand, social accounts, posts/publishing, media/content, comments/inbox. Phase 2: analytics, campaigns/ads, CRM/contacts, workflows. Phase 3: advanced agents, reporting, remaining legacy tools.
- Preserve the existing consent UI. Support managed Simplixin agents and customer-owned agents.

## Email delivery — Maileroo
- Maileroo is the transactional email provider. REST API: `POST https://smtp.maileroo.com/api/v2/emails`, authenticated with `X-Api-Key` (or `Authorization: Bearer`), body `{from,to,cc,bcc,reply_to,subject,html,text}`; `200` returns `{success,message,data.reference_id}`. `413` must not be retried unchanged.
- `lib/email/` holds a provider-independent `EmailProvider` interface, the Maileroo adapter, bounded retry, and React Email templates (verification, password reset, invitation, approval, published/failed, disconnect). Templates are rendered server-side; no secrets in templates.
- Configure Maileroo SMTP relay in Supabase Auth settings so verification/reset emails use the same provider. Never put `MAILEROO_API_KEY` in `NEXT_PUBLIC_*`.

## Zernio-first publishing with R2 fallback
- Default: publish **directly to Zernio** for every request. Cloudflare R2/Workers are used **only when Zernio returns 429** (or rate-limit headers). The original request, including its idempotency key, is persisted in R2; a Cloudflare Worker retries with the *same* key after `Retry-After`/backoff, then updates `social_posts`.
- `social_provider_settings.store_on_first_request` controls this: `false` for Zernio today; set `true` when we own the platform integrations, at which point the R2/Worker path becomes the primary route with no application changes.
- `publish_fallbacks` records every deferred publish with workspace attribution, attempts, backoff, and dead-letter status. No fake successes are returned to users.

## MCP implementation
- Supabase Edge Function using **mcp-lite** (the documented Supabase framework) + Hono, Streamable HTTP transport, `deno.json` import map, endpoint `/functions/v1/mcp/mcp`.
- Identity: Supabase Auth Bearer token, workspace resolved from `workspace_members` with RLS, `mcp` entitlement required. No service-role key or workspace id from tool arguments.
- All **86** legacy Laravel MCP tools are reimplemented by name in `supabase/functions/mcp/tools/*.ts`; each calls domain tables/services via the user's RLS-scoped client and is audited.

## Auth and teams
- Supabase Auth replaces Laravel sessions + Passport: email/password, Google, GitHub, password reset, email verification, sessions, invitations, org/workspace membership, roles, approval, account/profile management.
- Business membership lives in Postgres (`organizations`, `organization_members`, `workspaces`, `workspace_members`).
- Membership/workspace authorization is resolved **server-side**; never trust browser-supplied org/workspace IDs as proof of membership.
- Login OAuth (Google/GitHub) and social-account OAuth (Zernio-managed) are separate domains.

## Storage — Cloudflare R2 (mandatory)
- **All application object storage uses Cloudflare R2. No Supabase Storage buckets are created.**
- Applies to uploads, videos, post media, generated assets, thumbnails, brand assets, imports, documents/knowledge files, all binary files, and future AI-generated assets.
- Centralized storage abstraction; R2 accessed via S3-compatible API from trusted server code only; credentials never in the browser.
- Required: object keys/metadata, private + public handling, presigned upload/download URLs, multipart/resumable uploads, validation, size/content-type limits, workspace ownership, retention/deletion, incomplete-upload cleanup, secure imports with SSRF protection.
- Postgres stores only metadata and object references.

## AI foundation
- Three usage models: **Assistant** (human-in-the-loop), **Growth** (permission-controlled autonomous), **Bring Your Own Agent** (external agents via MCP/APIs; external AI spend not charged to our allowance, platform/tool usage still metered).
- Database/service foundation for providers, models, agent definitions/versions/configs, sessions, messages, executions, tool calls, approvals, workspace knowledge, memory, embeddings, usage/cost tracking.
- Model-provider config is separate from agent config; agents are not permanently bound to one provider.
- Build the foundation and contracts; do not implement every future AI feature now.

## Execution and queues
- Supabase Postgres is the transactional source of truth. pgmq/pg_cron for durable dispatch where appropriate.
- Cloudflare Workers / Queues / Workflows for long-running publishing, media processing, and autonomous agent execution. Supabase Edge Functions handle authenticated APIs, webhooks, and short operations — never long-lived execution.
- No duplicated queue responsibilities. Every job needs idempotency, retries, backoff, failure tracking, dead-letter handling, execution history, and workspace attribution.

## Migration completeness
- Preserve TryPost behavior. Map every table, endpoint, job, command, policy, and event.
- For each legacy feature record: migrated equivalently / reimplemented natively / intentionally replaced / deferred with justification.
- Frontend UI stays; its Laravel/Inertia data layer is replaced. Remove Laravel-specific and Zernio-specific frontend coupling, keep Zernio behind the backend boundary.
- Do not delete the Laravel source until functional parity passes.

## Security
- Production SQL: UUID PKs, FKs, unique/check constraints, query-pattern indexes, updated_at triggers, appropriate cascades, RLS on all exposed tables, org/workspace isolation, justified RPCs, Vault secrets, audit trails, idempotent migrations.
- RLS is a second boundary, not the only one. Tenant OAuth credentials encrypted, only trusted backend paths can read decrypted values. Service-role key never reaches the frontend.
