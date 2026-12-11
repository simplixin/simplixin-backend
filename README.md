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

`docker compose up --build` runs the five local services from one image. Add `--profile dev` for local Postgres and `--profile observability` for Jaeger/Prometheus/Grafana — all four compose files were merged into one `docker-compose.yml`. Grafana 13 is installed at `~/.local/opt/grafana`; start it with `grafana server --homepath ~/.local/opt/grafana` (the v13 binary is `grafana`, with `grafana-server`/`grafana-cli` symlinks in `~/.local/bin`).

## Workspace and deployment

One Cargo workspace, one image, five binaries: `api`, `rag`, `worker-dm`,
`worker-post`, `gateway`. Shared code lives in `crates/common` (config, auth,
providers, state, tracing, metrics), `crates/db` (service layer, job enqueue)
and `crates/queue` (Redis Streams). k3s selects each process with `command:`;
manifests and setup are in `deploy/` (`kubectl apply -k deploy`). See
`docs/microservices.md` and `deploy/README.md`.

## Verification

```sh
cargo check --workspace
cargo test --workspace
cargo clippy --workspace -- -D warnings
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
- `docs/microservices.md` — service topology, hybrid job queue, observability and data ownership.
- `deploy/README.md` — k3s deployment and verification commands.
- `deploy/AWS.md` — step-by-step k3s-on-EC2 deployment to AWS.
- `AGENTS.md` — instructions for future OpenCode sessions.
- `docs/neon-deployment.md` — direct vs pooled connections and Render notes.
- `docs/commit-conventions.md` — strict Conventional Commits (hook rejects generic messages).
