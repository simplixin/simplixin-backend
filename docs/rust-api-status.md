# Rust API status

## Plan

Build the Simplixin Rust/axum server in the phase order defined in `docs/rust-neon-server-roadmap.md` §7, starting from the original scaffold (`/` and `/users` only). Phase 0 replaced the hand-written `PgPool` state with config/error/tracing foundations, adapted the 11 reference migrations into `migrations/` for plain Postgres/Neon, and added `/health` + `/ready` + `/openapi.json`. Phase 1 added hand-rolled argon2 + JWT access / DB refresh sessions, verification/reset via Maileroo, org/workspace/membership resolution from the token, and RLS via `SET LOCAL app.user_id`. Phases 2–9 filled the §5 catalog by feature area: core CRUD + R2 presign, Zernio provider boundary with 429→R2 fallback, DB-driven entitlements, durable `job_runs` worker, SSE realtime outbox, inbound/outbound webhooks and the MCP tool server, and the pgvector knowledge/agent foundation. Every phase is verified with `cargo test`, `cargo clippy -- -D warnings`, `cargo fmt --check`, and a migration apply against the local Postgres. No endpoint fabricates data — unimplemented provider work returns explicit queued/not-implemented responses.

## Progress

| Phase | Status | Notes |
| --- | --- | --- |
| 0 — Foundation | done | 12 migrations apply cleanly; config/error/tracing/health/ready/OpenAPI |
| 1 — Auth + tenancy | done | JWT + refresh, register/login/verify/reset, workspaces/members/invitations, profile |
| 2 — Core CRUD + media | done | Whitelisted scoped CRUD, page envelope, R2 presign/multipart/import |
| 3 — Provider boundary | done | `SocialProvider` trait, Zernio adapter, 429→R2 fallback + `publish_fallbacks` |
| 4 — Billing/entitlements | done | Plans/subscriptions/entitlements/usage/invoices/API keys from DB |
| 5 — Jobs/scheduler | done | `FOR UPDATE SKIP LOCKED` worker, backoff/dead letters, fallback retry worker |
| 6 — Realtime | done | SSE from `realtime_events` with membership check |
| 7 — Webhooks + MCP | done | HMAC + event-id dedup; JSON-RPC 2.0 MCP with 92 tools |
| 8 — AI/knowledge | done | Agent/knowledge metadata, async embedding jobs, pgvector search RPC |
| 9 — Cutover support | partial | Frontend aliases + page envelope; parity suite not yet run |

## Endpoint coverage

Most of roadmap §5 is implemented. Deliberately explicit gaps (no fabricated data): Google/GitHub OAuth callback, provider-specific Pinterest/Discord/Instagram/TikTok lookups (queued jobs), LLM agent execution (returns `not_implemented` after entitlement check), RSS/repurposing item extraction (returns `items_created: 0`), and refresh of encrypted social tokens (fails explicitly).

## MCP tool coverage

**92 tools** are registered in the legacy TypeScript directory (phase1 6 + social 17 + posts 18 + media 24 + analytics 4 + repurposes 11 + webhooks 12), not the 86 claimed in the docs. All 92 are present by name in `src/mcp/mod.rs`; external side effects enqueue `job_runs` and never fabricate results. The documentation figure should be corrected to 92.

## Brand/profile model and full endpoint test

- Zernio profiles map 1:1 to `public.brands` via `external_profile_id`; social accounts carry `brand_id`. `POST /v1/brands/sync` imports live profiles/accounts. Verified against the configured Zernio key: the Default profile and its two accounts (facebook, instagram) are imported.
- One active workspace per user is enforced in handlers and by a DB unique partial index. Extra brands require the `multiple_brands` entitlement (agency plan); manual plan activation is available at `POST /v1/subscriptions/manual`.
- `scripts/test_all.py` exercises 150 requests across every implemented route: 139 PASS, 11 EXPECTED non-2xx (documented 401/403/404/409/422/501/503), 0 unexpected failures. `cargo test` (12), `cargo clippy -- -D warnings`, and `cargo fmt --check` are clean.

## Current product features (Dec 2026)

- **Agency/individual model**: one workspace per user; the plan decides whether that workspace may hold one brand (individual) or many (agency). `multiple_brands` is the DB-driven gate.
- **Automation**: comment-to-DM, comment keyword reply and DM keyword reply with rules, logs, per-account settings, cooldown and daily limits.
- **PDF RAG**: in-process PDF text extraction → chunks → embeddings → pgvector; query-time embedding and grounded answers with citations; OpenAI and Google providers are configurable.
- **Agents**: configurable chat provider/model; `POST /v1/agents/{id}/execute` now performs a real completion, stores messages/execution and meters tokens.
- **Workflow studio**: REST CRUD + durable executor matching the frontend React Flow graph; node kinds `delay`, `http_request`, `social_action`.
- **Cost ledger**: `cost_rates` + `cost_events`, per-user/brand/provider/day reports and budget status.
- **Schema**: 26 legacy tables dropped; MCP pruned to 74 tools (33 legacy removed, 15 AI-first added).

Verification: `cargo check`, `cargo test` (22 tests), `cargo clippy -- -D warnings`, `cargo fmt --check` all clean.

## Service split (Dec 2026)

The crate is now a shared library with two binaries: `simplixin` (public API) and
`rag` (knowledge/RAG service on port 8001). The API proxies `/v1/knowledge/pdf`
and `/v1/knowledge/ask` to the RAG service using `INTERNAL_SERVICE_TOKEN`. The
RAG service owns PDF extraction, chunking, embeddings and its own embedding
worker. Embedding storage was compacted: no duplicate full document text in
Postgres, no duplicate `document_id`/`dimensions` on vectors. See
`docs/microservices.md`.

## Known gaps

- Frontend still uses the Supabase JS client; switching it to the Rust base URL requires introducing an API-base env var in the frontend repo (there is none today).
- Local verification uses `supabase/postgres:15.8.1.085` and a server smoke test (`scripts/smoke.sh`); no Neon deployment or formal parity suite has been run.
- R2, Maileroo, Zernio, and embedding credentials are not configured locally; media presign returns an explicit 503 and provider calls are not end-to-end tested.
- `pnpm exec tsc --noEmit`, `pnpm lint`, `pnpm build` in the frontend repo have not been re-run (no frontend changes were made).
