# Deployment and migration operations

## Supabase setup

1. Enable extensions in the target project: `pgcrypto`, `vector`, `pg_cron`, `pgmq` (installed into the `extensions` schema by migration 01).
2. Configure Supabase Auth: enable email/password, Google and GitHub providers, set `APP_BASE_URL` as an allowed redirect URL, and configure email templates for verification and password reset.
3. Store all secrets in **Supabase Vault** (or Edge Function secrets), never in `.env.local` on a hosted build or in GitHub variables:
   - `openai_api_key` (and any other AI provider keys)
   - `zernio_api_key`, `zernio_webhook_secret`
   - R2 credentials: `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`
   - payment provider credentials, if/when a provider is integrated
4. Configure Maileroo: set `MAILEROO_API_KEY`, `MAILEROO_FROM_ADDRESS`, `MAILEROO_FROM_NAME` server-side; in Supabase Dashboard → Auth → SMTP, use Maileroo's SMTP relay credentials with the same sending domain.
5. Do **not** create Supabase Storage buckets. All binary files go to Cloudflare R2.

## Applying migrations

The repo uses imperative migrations in `supabase/migrations/`. After the legacy Supabase tables/functions have been removed, push the new migration set:

```sh
supabase link --project-ref <project-ref>
supabase db push --dry-run
supabase db push
```

Migrations are ordered `20261117000001` … `20261117000011`. Migration 01 must run first (helpers, extensions, schemas). Migration 10 adds Edge Function RPCs; migration 11 adds the Zernio 429 fallback tables and provider settings.

**Legacy migration note:** the two pre-existing `20261112*` Zernio migrations are retained for history. On an existing project they are already recorded as applied and will not be re-run. On a **fresh** project, applying every file in order would create the old `public.workspaces` shape and conflict with `20261117000002`. For a fresh project either skip the two legacy files or delete the legacy objects first; do not edit production history blindly.

**Rollback:** there are no generated down-migrations. To roll back, restore the project from a Supabase point-in-time recovery snapshot, or write and review an explicit `drop` migration for the affected objects. Do not edit production state manually.

## Edge Functions

```sh
supabase functions deploy zernio-webhook --no-verify-jwt
supabase functions deploy mcp --no-verify-jwt
supabase functions deploy media-presign --no-verify-jwt
```

The MCP endpoint is `/functions/v1/mcp/mcp` (mcp-lite + Hono, per Supabase's documented pattern). Only three Edge Functions are needed: webhooks, R2 presigning, and MCP. All ordinary CRUD flows run as direct authenticated PostgREST/RPC calls from Next.js with RLS as the second boundary; provider calls go through the Zernio adapter behind `lib/integrations/`.

`verify_jwt = false` in `config.toml` is intentional: these functions authenticate callers themselves (Supabase JWT for MCP/media, HMAC for webhooks). Do not expose the service-role key to any client.

## Cloudflare execution

Long-running publishing, media processing, analytics collection, and autonomous agent execution belong in Cloudflare Workers / Queues / Workflows. Supabase `job_runs` rows are claimed via `public.claim_jobs(limit, worker)`; workers report status through the `job_runs` table. R2 is accessed with the S3-compatible API from trusted server code only.

`cloudflare/publish-fallback/` contains the Zernio 429 fallback worker: it polls `list_due_publish_fallbacks`, reads the stored request from R2, retries Zernio with the same idempotency key, and reschedules or dead-letters on failure. Deploy with `wrangler deploy` after setting `SUPABASE_SERVICE_ROLE_KEY` and `ZERNIO_API_KEY` as Worker secrets.

## Environment variables

See `.env.example`. Public values are limited to `NEXT_PUBLIC_SUPABASE_URL` and `NEXT_PUBLIC_SUPABASE_PUBLISHABLE_KEY`. Everything else is server-only.

## Verification checklist

- `pnpm exec tsc --noEmit`, `pnpm lint`, `pnpm build`
- Apply all migrations to a clean database; run `psql -v ON_ERROR_STOP=1 -f tests/sql/rls_tests.sql`
- Confirm no Supabase Storage buckets were created
- Confirm cross-workspace queries return zero rows for a member of a different workspace
- Confirm the service-role key appears only in server/Edge Function environments
