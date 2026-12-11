# Neon / Render deployment notes

There is no PgBouncer process or config in this repository: pooling is provided
by Neon's managed `-pooler` endpoint. `simplixin_db::connect` simply opens a
normal SQLx pool against `DATABASE_URL_POOLED`; PgBouncer sits between that pool
and Postgres and multiplexes connections in transaction mode. Local development
uses a plain Postgres container with no pooler, which is why `DATABASE_URL_POOLED`
falls back to `DATABASE_URL` when unset.

## Connection endpoints

Neon provides two endpoints; this server uses both:

| Env var | Endpoint | Used for |
| --- | --- | --- |
| `DATABASE_URL` | direct (`ep-…-…aws.neon.tech`, no `-pooler`) | `sqlx::migrate!()` and admin tasks |
| `DATABASE_URL_POOLED` | pooled (`ep-…-pooler.…`) | normal application traffic and workers |

This split is required: Neon's PgBouncer runs in transaction mode and does not support
session-level `SET`, session advisory locks, `LISTEN/NOTIFY`, or SQL-level `PREPARE`.
`sqlx::migrate!()` takes a session advisory lock, so it must run on the direct endpoint.
Application RLS context uses `set_config(..., true)` (transaction-local), which is safe
on the pooled endpoint.

Both URLs must include `?sslmode=require` (Neon connection strings do). SQLx must be
built with the `tls-rustls` feature — without it startup fails with
`TLS upgrade required by connect options but SQLx was built without TLS support enabled`.
This is enabled in `Cargo.toml`.

## Verified on a Neon dev branch

- 18 migrations applied from scratch (`_sqlx_migrations` = 18, 89 public tables).
- `pgcrypto` and `pgvector` installed in the `extensions` schema; role `search_path` is
  `"$user", public, extensions`.
- NOLOGIN roles `anon`, `authenticated`, `service_role`, `supabase_admin` created.
- Full `scripts/test_all.py`: 150 requests, 140 PASS, 10 expected non-2xx, 0 failures.
- Application connections observed through PgBouncer (`application_name = pgbouncer`),
  confirming pooled traffic; migrations used the direct endpoint.
- Global profile uniqueness held: only one brand has a non-null `external_profile_id`;
  later syncs report `conflicts` instead of stealing the profile.

## What the migrations do on Neon

- `20261116000000_bootstrap.sql` creates `extensions`, `auth`, `private` schemas and
  NOLOGIN roles `anon`, `authenticated`, `service_role`, `supabase_admin`. Neon allows
  `CREATE ROLE` for a `neon_superuser` member; none of those names are reserved.
- `20261117000000_neon_compat.sql` adds `extensions` to the migration session's
  `search_path` and sets it at role level so pooled connections can resolve the
  pgvector type/operators. No application code relies on session-level `SET`.
- `pgcrypto` and `pgvector` are installed into the `extensions` schema. Both are on
  Neon's supported extension list. `pg_cron`/`pgmq` are not used.
- RLS policies are `TO authenticated`, but the server connects as the Neon admin role
  (which has `BYPASSRLS`), matching local behaviour: server-side authorization is the
  primary boundary. If you later connect with a restricted role, either grant that
  role the policies or add `SET LOCAL ROLE authenticated` in `tenancy::scoped_tx`.

## Render

`Dockerfile` builds from source and produces an image containing the binary plus
`templates/` (Tera loads these at runtime). `.dockerignore` excludes `.git`, `.env*`,
`target/`, and logs — never put secrets in the build context.

Render service settings:

- Environment: Docker
- Build command: uses `Dockerfile` automatically
- Port: `8000`; health check path `/health`
- Set `DATABASE_URL`, `DATABASE_URL_POOLED`, `JWT_SECRET`, `CORS_ORIGINS`,
  `APP_BASE_URL`, and any provider credentials as Render environment variables.
- No separate migration step is needed: the container applies `migrations/` at startup
  using the direct URL. Ensure only **one** instance starts at a time during the first
  boot, or run migrations once manually before scaling out.

Verify locally with the same build Render will run:

```sh
docker build -t simplixin-render-check .
docker run --env-file .env -p 8000:8000 simplixin-render-check
curl http://localhost:8000/health
```

## Verify a Neon branch

```sh
# Direct endpoint from .env
psql "$DATABASE_URL" -c "select count(*) from information_schema.tables where table_schema='public';"
psql "$DATABASE_URL" -c "select version, success from _sqlx_migrations order by version;"
```

Then run the API smoke test against the branch (it creates test users/emails):

```sh
BASE=http://127.0.0.1:8000 ./scripts/smoke.sh
python3 scripts/test_all.py
```
