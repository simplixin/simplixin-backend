# AGENTS.md — simplixin

Rust/axum + Postgres replacement for the Simplixin (ex-TryPost) Supabase backend. This repo is an early scaffold: only `/` and `/users` CRUD exist; the ~120-endpoint build is still ahead.

## Read first
- `docs/RUST_BACKEND_MASTER_PROMPT.md` is the working agreement — copy it into a fresh session as the first message. It fixes the decisions and the verification bar; do not ask to re-approve settled choices.
- `docs/simplixin-architecture.md` holds binding decisions and supersedes `docs/supabase-migration-plan.md` (exploration only).
- `docs/rust-neon-server-roadmap.md` is the primary build spec (endpoint catalog §5, phases §7, acceptance §8). `docs/migration-inventory.md` records Laravel behavior that must not be lost.

## Build & verify
- `cargo check`, `cargo test`, `cargo clippy -- -D warnings`, `cargo fmt --check` — all must be clean. There are no tests yet, and no CI, pre-commit, or task runner configured.
- The frontend is a separate repo at `/home/byte/Documents/node/ola`: `pnpm exec tsc --noEmit`, `pnpm lint`, `pnpm build` must still pass with the new API base URL.

## Local setup gotchas
- `.env` is gitignored. `DATABASE_URL` is the direct/unpooled Neon endpoint used by migrations; `DATABASE_URL_POOLED` is the `-pooler` endpoint used by app traffic. Both require `sslmode=require` and SQLx `tls-rustls`.
- `Config::from_env()` calls `dotenvy::dotenv()`, so `.env` IS loaded at startup. For Render, set the same variables as platform env vars instead.
- `docker-compose.yml` is the single local stack: five app services by default, plus `dev` (local Postgres) and `observability` (Jaeger/Prometheus/Grafana) profiles. It builds from source via `Dockerfile` (Rust 1.99.1); local dev files are excluded via `.dockerignore`.
- `sqlx::migrate!()` runs the final `migrations/` set at startup. The old `reference.migrations/` snapshots were removed after adaptation.

## Structure & invariants
- `src/main.rs` builds the axum `Router` with `AppState` (in `src/state.rs`) and declares modules; code lives in `src/handler/`, `src/service/`, `src/provider/`, `src/jobs/`, `src/mcp/`, `src/email/`, `src/storage/`, `src/ai/`.
- Settled choices (master prompt D1–D5): hand-rolled argon2 + JWT with DB refresh sessions, SSE realtime, durable `job_runs` worker (not `pg_cron`/`pgmq`), Cloudflare workers ported to Rust, `rmcp` for MCP.
- Every workspace-scoped query derives `workspace_id` from authenticated membership, never from a client-supplied id; cross-workspace access returns 404/403; use `SET LOCAL app.user_id` for RLS as a second boundary.
- Publishing uses persisted idempotency keys; webhooks use constant-time HMAC verification and event-id dedup; entitlements come from the DB (subscription ≠ entitlement, no hardcoded plan names/limits); secrets never appear in responses or logs; timestamps are UTC at rest; long-running work is queued, never inline.
- **Zernio profiles are brands.** One Zernio profile = one `public.brands` row (`external_profile_id`); each social account carries `brand_id`. `POST /v1/brands/sync` imports real profiles/accounts from Zernio — never invent them locally.
- A user has exactly one active workspace (DB unique partial index + handler checks). Additional brands require the DB-driven `multiple_brands` entitlement (agency plan); `POST /v1/subscriptions/manual` activates a plan without a payment provider.

## Implementation gotchas
- `sqlx` 0.9 rejects dynamic SQL strings: wrap audited dynamic statements in `sqlx::AssertSqlSafe(...)`. A single `to_jsonb(...)` select needs `query_scalar::<_, serde_json::Value>`, not `query_as`.
- `jsonwebtoken` 12 requires exactly one crypto provider feature; this crate uses `aws_lc_rs`. Without it, JWT issue/verify panics at runtime.
- `axum` panics at router build on overlapping method routes. Media is mounted once via `media_routes()` (which keeps the custom R2-deleting DELETE handler), not also via the generic CRUD nest.
- `scripts/dev-db.sh` performs the Supabase-image-specific grants required before migrations; `scripts/smoke.sh` exercises register/login/workspaces/page against a running server.
- Neon: migrations use the direct `DATABASE_URL` (session advisory lock); app traffic uses `DATABASE_URL_POOLED` (PgBouncer transaction mode — no session `SET`). SQLx needs `tls-rustls`. `20261117000000_neon_compat.sql` puts `extensions` on the role `search_path` so pgvector resolves. See `docs/neon-deployment.md`.
- AI providers are configured by `EMBEDDING_PROVIDER` and `CHAT_PROVIDER` (`openai` or `google`); see `docs/ai-providers.md`. The pgvector column has no fixed dimension so provider switches need no migration.
- Workflow graphs match the frontend React Flow shape (`nodes`/`edges` JSON arrays); the executor is `src/jobs/workflow.rs`. See `docs/frontend-wiring.md`.
- Deployment target is k3s via `kubectl`; one image with five service binaries. Tracing will use OpenTelemetry → Jaeger, metrics Prometheus → Grafana. See `docs/microservices.md`; do not add that tooling until asked.

## Docs to maintain
- Keep `PROGRESS.md`, `README.md`, `docs/api/*`, `docs/ai-providers.md`, `docs/microservices.md`, and `docs/rust-api-status.md` current. MCP was pruned from 92 legacy tools to 74 AI-first tools (see status doc).

## External paths (referenced by the docs, not in this repo)
- `/home/byte/Documents/node/ola` — the Next.js frontend; `lib/simplixin-services.ts` defines the response shapes the API must match.
- `/home/byte/Documents/node/trypost` — legacy Laravel source; do not delete until parity passes.
