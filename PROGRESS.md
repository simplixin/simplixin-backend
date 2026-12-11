# Progress log

## 2026-11-22 — Phase 0 foundation + Phase 1 auth/tenancy start

- Adapted the 11 reference migrations into `migrations/` for plain Postgres/Neon:
  - bootstrapped `extensions`, `auth`, `private` schemas and Supabase-compatible roles;
  - replaced `auth.uid()` with `public.app_current_user_id()` backed by `SET LOCAL app.user_id`;
  - replaced Vault with `private.secrets`, removed `pg_cron`/`pgmq` scheduling;
  - added `private.refresh_sessions`, `private.email_tokens`, `private.api_keys`.
  - Verified all 12 migrations apply in order to a fresh local Postgres via `scripts/dev-db.sh`.
- Replaced the scaffold `PgPool` state with `Config` (redacted `Debug`), `ApiError` JSON envelope `{error, code, details?}`, `AppState`, tracing, and `dotenvy` env loading.
- Added `/health`, `/ready`, `/openapi.json` and config-driven CORS.
- Implemented email/password register/login/refresh/logout, email verification/reset, profile read/patch, workspace list/create/get/update/delete, members and invitations. Workspace ids are always resolved from authenticated membership; RLS uses `SET LOCAL app.user_id`.
- Implemented workspace-scoped CRUD over a table whitelist, page-data envelope matching the frontend's `usePageResource`, posts publish with idempotency + Zernio 429→R2 fallback, R2 presign/multipart/download, provider catalog/connections, billing/entitlements/usage/API keys, inbound webhooks with HMAC dedup, and frontend path aliases.
- Parallel work in progress: MCP server, durable job worker + SSE, AI/knowledge endpoints.

## Verification so far

- `cargo test`: 12/12 passing.
- `cargo clippy -- -D warnings`: clean.
- `cargo fmt --check`: clean.
- All 12 migrations applied to a clean local Postgres by `sqlx::migrate!()` at startup.
- Fixed two smoke-test findings: overlapping `DELETE /v1/media/{id}` routes, and `jsonwebtoken` 12 needing an explicit crypto provider (`aws_lc_rs` feature).

- Re-ran the end-to-end smoke test successfully: health/ready, register, login, me, workspaces, plans, page envelope, CRUD create/list, entitlements, analytics, providers.
- MCP verified: entitlement denial returns 403 for starter plans; with a manual `mcp` grant, `tools/list` returns the tool catalog.

## 2026-11-23 — Zernio profiles as brands, one workspace, full endpoint test

- Added migration `20261123000000_brand_profiles.sql` (+ two fix migrations): `brands.external_profile_id`/`provider_code`, `brand_id` on connections and accounts, a DB unique partial index enforcing one active workspace per user, and a `multiple_brands` entitlement pre-granted to the agency plan.
- Added `SocialProvider::list_profiles()`, corrected the Zernio adapter to use live `GET /profiles` and `GET /accounts?profileId=...`, and implemented `service::brands::sync_from_provider` (imports real profiles/accounts only).
- Added `/v1/brands` CRUD + `/v1/brands/sync` + `/v1/brands/{id}/accounts`; individuals get one brand, agencies get all profiles. Added `POST /v1/subscriptions/manual` for provider-independent plan activation.
- Verified live: Default profile `6af400959982a87e94b48655` imports with its two accounts (facebook, instagram).
- `scripts/test_all.py`: 150 requests across every route — 139 PASS, 11 expected non-2xx, 0 failures. Fixed runtime bugs it uncovered (invalid `to_jsonb(schema.table)` RETURNING clauses, partial-index ON CONFLICT, `events text[]` binding, webhook delivery tenancy, `record_usage` numeric cast, timestamptz/uuid binding, plan-feature value normalization, missing usage meter seeds).
- `cargo test` 12/12, `cargo clippy -- -D warnings`, `cargo fmt --check` all clean.

## 2026-11-23 — clean database, real account, email root cause

- Enforced global profile ownership: unique index on `(provider_code, external_profile_id)` for brands and connections. `brands/sync` now reports conflicts and never steals a profile owned by another workspace.
- Wiped the database completely and re-applied all 16 migrations. Created the sole account `mohaazizz01@gmail.com` / `password` (display name Mohammed Abdalaziz), activated the Agency plan, and synced the Zernio Default profile with its two accounts. Final state: 1 user, 1 workspace, 1 brand, 2 accounts, 1 active subscription.
- Root cause of missing emails: Maileroo rejects a non-hex `reference_id`. Our idempotency strings were passed through unchanged; a direct API call without that field returned 200. Fixed by deriving a 24-char hex reference id from the idempotency key, stopped swallowing send failures on register/invite, and added logging on forgot-password. Verified `resend-verification` returns `{"sent":true}` and a direct test email was queued with a Maileroo reference id.
- Added `docs/email-templates.md`: React Email → Tera/Askama mapping, ready-to-use templates and Rust renderer code, safety rules, and the Docker template-copy note.

## 2026-11-23 — duplicate-email investigation and templates

- Confirmed the two verification emails came from register (07:05:23) and my explicit resend test (07:05:54), not from a retry loop; no duplicate maileroo submissions occurred afterward.
- Root cause of unusable links: `/v1/auth/verify-email` used `ResetPayload` and therefore required a `password` field, returning 422 for the token-only body. Introduced `VerifyPayload { token }`; a bad token now returns a clean 400.
- Added a resend guard: a second verification email is suppressed for 10 minutes while an unconsumed token is still valid, preventing double-click duplicates.
- Built Tera templates from React Email's Barebone layout (`templates/email/barebone.html.tera` + verify/reset/invitation pairs), an `EmailRenderer` in `src/email/templates.rs`, and wired all email-sending handlers through it. Enabled `tera/glob_fs`, copied `templates/` in both Dockerfiles, and added a render unit test.
- `cargo test` 13/13, `cargo clippy -- -D warnings`, `cargo fmt --check` clean. Verified `POST /v1/auth/verify-email {"token":"bad"}` returns 400; no extra emails were sent during verification.

## 2026-11-23 — Neon compatibility and dev-branch migration

- Added `DATABASE_URL_POOLED` config: migrations use the direct Neon endpoint (session advisory lock), application/workers use the `-pooler` endpoint. Pool tuning added for scale-to-zero.
- Fixed Neon portability: added `20261117000000_neon_compat.sql` (extensions on `search_path` at role level), qualified the pgvector cast in the jobs worker, and enabled SQLx `tls-rustls` (without it Neon TLS connections fail).
- Deployment files updated for Render: Dockerfile installs CA certificates and copies `templates/`; `.dockerignore` excludes `.env*`, `.git`, `target`, logs; `compose.yml` reads both DB URLs from `env_file`. Per user instruction, no local Docker build was attempted after the file changes.
- Migrated a fresh Neon dev branch: 18 migrations, 89 tables, extensions in `extensions`, roles created, `search_path` verified.
- Verified against Neon: smoke test passes; `scripts/test_all.py` 150 requests / 140 PASS / 10 expected / 0 failures. PgBouncer connections confirmed for app traffic; global profile uniqueness held (one linked Default profile).

## 2026-12-02 — AI-first product completion

- Finished the PDF RAG pipeline: PDF bytes → extracted text → deterministic overlapping chunks → embeddings → pgvector, plus request-time query embedding and grounded chat answers with sources.
- Made AI configurable: `EMBEDDING_PROVIDER`/`CHAT_PROVIDER` support `openai` and `google` via OpenAI-compatible endpoints with provider-aware model/dimension defaults and keys. The pgvector column is now dimension-agnostic.
- Implemented configurable agent execution (chat completion, session/message persistence, execution status, best-effort token cost metering) in place of the `not_implemented` stub.
- Implemented the workflow studio from the frontend contract: REST CRUD, graph validation, durable `run_workflow` job, DFS executor with interpolation, `delay`/`http_request`/`social_action` nodes, and execution history.
- Added the automation engine (comment-to-DM / keyword replies), cost ledger with configurable rates, and per-user/brand/provider/day expense reports.
- Dropped 26 unused legacy tables and their CRUD routes; removed stale `/create/feeds` and `/repurposes` aliases; MCP pruned to 74 AI-first tools.
- Verification: `cargo check`, 22 tests, `cargo clippy -- -D warnings`, `cargo fmt --check` all clean.

## 2026-12-03 — Google-backed end-to-end test and profile onboarding

- Ran the full server-side feature suite against local Postgres and Google AI Studio (OpenAI-compatible endpoints): 48 requests, 48 PASS, 0 FAIL. Verified grounded RAG answer ("Our tone of voice is calm, capable and human."), agent execution, workflow run success, automation log, cost event, indexed document and embeddings.
- Fixed test-discovered issues: current Google models (`gemini-embedding-001`, `gemini-flash-lite-latest`), `dimensions` support, document status `indexed`, dimension-agnostic `search_knowledge` RPC, cost report aliases, workflow/job definitions, and job-definition seeding.
- Implemented profile onboarding: registration now enqueues `provision_brand_profile`, a durable idempotent job that creates the workspace's Zernio profile and default brand. Each brand maps to one provider profile; invited members get no profile and only workspace-scoped access.

Remaining: rebuild/restart with the provisioning change and verify a fresh signup creates a brand, apply migrations to the Neon branch, frontend wiring, real `cost_rates`, and SDK parity for provider messaging.

## 2026-12-09 — Hybrid Postgres + Redis job queue

- Converted the project to a Cargo workspace with five binaries in one image: `api`, `rag`, `worker-dm`, `worker-post`, `gateway`; k3s selects the process via `command:`.
- Upgraded `crates/queue` from `LPUSH`/`BRPOP` to Redis Streams with consumer groups, `XACK`, and `XAUTOCLAIM` stale recovery. Postgres `job_runs` remains the source of truth (idempotency, retries, dead letters, tenancy).
- Added `job_runs.dispatched_at` (migration `20261208000001`). `service::dispatch::run_dispatcher` relays due jobs with a dedicated worker to per-service streams (`worker-dm`, `worker-post`); the API's Postgres poller skips dispatched runs, so no job is processed twice. Failed retries clear `dispatched_at` so the relay republishes after backoff. Absent Redis URL keeps the original Postgres-only path.
- Workers now select their transport via `jobs::spawn_worker_for`: Redis Streams when `REDIS_URL`/`UPSTASH_REDIS_URL` is set, Postgres polling otherwise.
- Pinned rustls to the `aws_lc_rs` crypto provider at startup (both `ring` and `aws-lc-rs` were pulled in, causing a runtime panic on first TLS use).
- Verified the Streams transport against a local Redis (`publish`/`claim`/`ack`/`reclaim` smoke test passes). The Upstash token in `.env` is currently invalid — Upstash returns `WRONGPASS` over both REST and the `rediss://` endpoint — so live Upstash verification is pending a corrected token.
- Design principles recorded in `docs/microservices.md`: k3s + `kubectl`, OpenTelemetry → Jaeger, Prometheus → Grafana. No observability tooling installed.

## 2026-12-10 — Microservice migration and deployment readiness

- Finalized the workspace split: `crates/common` now owns config, errors, auth, providers, storage, email, AI clients, `AppState`, tracing setup and Prometheus metrics; `crates/db` owns the service layer, idempotent job enqueue and the pooled connection helper. The root crate re-exports them, so handlers/routes/jobs/MCP keep their existing paths while every binary consumes the crates directly.
- Added `init_telemetry` (OpenTelemetry SDK → OTLP/gRPC → Jaeger) and a lightweight process-local Prometheus registry exposed as `GET /metrics` on all five services.
- Added k3s manifests under `deploy/` (namespace, configmap, secret template, five Deployments with `command:`, Services, Ingress, and Jaeger/Prometheus/Grafana workloads), a `kustomization.yaml`, and `deploy/README.md`. Local stack: `compose.observability.yml` plus `observability/` configs and a provisioned Grafana dashboard.
- Grafana OSS tarball is downloaded manually by the operator (the in-session curl stalled); k3s uses the official Grafana image, so the local binary is only for developer use.

## 2026-12-11 — Grafana install, OpenTelemetry SDK and AWS guide

- Installed Grafana 13.4.0 into `~/.local/opt/grafana` (v13 ships a single `grafana` binary; symlinks provide `grafana-server`/`grafana-cli`). Verified it serves `/api/health` and provisions the Prometheus datasource from `observability/grafana/provisioning`.
- Replaced the temporary dependency-free OTLP/JSON emitter with the real OpenTelemetry SDK (`opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp`, `tracing-opentelemetry`). HTTP requests and job executions now emit real spans via `#[instrument]`.
- Added `deploy/AWS.md`: a step-by-step k3s-on-EC2 deployment guide covering VPC/security groups, IAM for ECR, EC2 launch, k3s install, ECR push, secrets, manifests, Route 53 + cert-manager TLS, verification, scaling and day-2 operations.

## 2026-12-11 — Repo cleanup and deployment clarity

- Merged `compose.yml`, `compose.dev.yml`, `compose.observability.yml` and `Dockerfile.dev` into a single `docker-compose.yml` with `dev` and `observability` profiles. Removed the redundant files and updated AGENTS.md/README/docs.
- Completed the cluster environment mapping: `deploy/configmap.yaml` (non-secret) plus `deploy/secret.template.yaml` (credentials) now cover every variable read from `.env`. Documented that `secret.yaml` is the cluster's `.env`.
- Recorded the Envoy decision: Traefik handles ingress; Envoy sidecars/mesh are deferred until mTLS, traffic splitting or multi-cluster routing is needed.
- Documented that PgBouncer is Neon's managed `-pooler` endpoint, not an in-repo implementation; local dev uses plain Postgres.
- Moved stray `kubectl` downloads out of the repository root.
