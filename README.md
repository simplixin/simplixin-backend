# Simplixin Rust backend

Rust/axum HTTP server + Postgres replacement for the Simplixin (formerly TryPost) Supabase backend. The Next.js frontend lives in a separate repo at `/home/byte/Documents/node/ola` and is not modified here.

## Current state

Early implementation. Foundation, auth/tenancy, workspace CRUD, posts publishing, R2 media, provider boundary, billing, jobs, webhooks, MCP, and AI/knowledge endpoints are being built phase-by-phase against `docs/rust-neon-server-roadmap.md`. See `docs/rust-api-status.md` for coverage and gaps.

## Setup

1. Start the local Postgres image: `./scripts/dev-db.sh` (uses the existing `db` container and `supabase/postgres:15.8.1.085`; grants the local Supabase image's extension hook the privileges it needs).
2. Copy `.env.example` values into `.env` and set at minimum:
   `DATABASE_URL=postgres://user:password@127.0.0.1:5432/simplixin_api`, `JWT_SECRET`.
   The server loads `.env` via `dotenvy`; all other config is optional and degrades to explicit errors, never fake data.
3. `cargo run` — the app applies `migrations/` at startup and listens on `0.0.0.0:8000`.

`docker compose up --build` builds from `Dockerfile`; `compose.dev.yml` expects a prebuilt `target/release/simplixin` (`cargo build --release` first).

## Verification

```sh
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

Apply migrations to a clean database: `./scripts/dev-db.sh` then `for f in $(ls migrations/*.sql | sort); do psql -v ON_ERROR_STOP=1 -f "$f"; done`.

## Documentation

- `docs/RUST_BACKEND_MASTER_PROMPT.md` — build agreement, settled decisions, verification bar.
- `docs/simplixin-architecture.md` — binding architecture decisions.
- `docs/rust-neon-server-roadmap.md` — endpoint catalog and phases.
- `docs/rust-api-status.md` — live coverage/status.
- `docs/api/` — endpoint reference (as it is implemented).
- `docs/frontend-wiring.md` — handoff for wiring the Next.js frontend to this API.
- `docs/ai-providers.md` — OpenAI/Google configuration for embeddings, chat and agents.
- `docs/microservices.md` — API/RAG service split, internal APIs and data ownership.
- `AGENTS.md` — instructions for future OpenCode sessions.
- `docs/neon-deployment.md` — direct vs pooled connections and Render notes.
- `docs/commit-conventions.md` — strict Conventional Commits (hook rejects generic messages).
