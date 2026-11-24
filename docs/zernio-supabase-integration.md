# Zernio and Supabase integration

This document describes the current provider boundary, workspace mapping, webhook deployment, cached reads, rate-limit retries, and the remaining work for Postiz feature parity. Zernio remains the source of truth for provider state; Supabase owns Ola's authentication, tenant mapping, provider-response cache, and webhook receipts.

## Source of truth and data flow

| Data | Source of truth | Ola/Supabase behavior |
| --- | --- | --- |
| Connected social accounts and connection health | Zernio `GET /v1/accounts` | Fetched from the selected profile; short-lived metadata snapshot cached in Postgres |
| OAuth connection and reconnection | Zernio `GET /v1/connect/{platform}` | Server creates a profile-scoped URL and redirects the browser |
| Scheduled, published, and failed posts | Zernio `GET /v1/posts` | Calendar fetches the selected month; a short-lived metadata snapshot is cached in Postgres; post creation is sent to Zernio |
| Post analytics | Zernio `GET /v1/analytics` | Insights reads the last 30 days, first page (up to 50 posts); a short-lived snapshot is cached in Postgres |
| Media files | Zernio media presign/upload API | Browser uploads directly to Zernio after post submission; Postgres cache stores only post/media URL metadata |
| Webhook delivery receipts | Zernio webhook envelope | Supabase stores event id/name/time and profile-to-workspace associations, not the payload |
| Login and workspace ownership | Supabase Auth/Postgres | One owner workspace per authenticated user in this initial schema |

Ola stores the selected Zernio profile id in `zernio_profiles`, then uses that mapping for every provider read/write. New Ola-managed profiles use `workspaces.id` as the Zernio `externalId`. An existing Zernio default profile can be linked without changing its external ID. Webhook profile ids are resolved through the server-managed mapping, not trusted as workspace ids supplied by a webhook.

`zernio_api_cache` stores short-lived JSON snapshots of provider account, profile, post-list, and analytics responses for quick display and to avoid repeated reads. It is not authoritative, does not contain OAuth/API credentials or media blobs, and is refreshed from Zernio after its TTL. A cached response is served during a Zernio 429 when an older snapshot exists, or to concurrent requests while a refresh is already underway; the UI labels stale data. A webhook receipt is still an idempotency/audit record only; the UI re-reads current provider state after cache expiry.

## Implemented application routes

All `/api/zernio/*` routes require a valid Supabase user session and derive the workspace from that authenticated user's owner row. The profile-link route is the only explicit profile selection; it is restricted to `ZERNIO_PROFILE_OWNER_USER_ID` and verifies the selected profile against the configured Zernio API key. Other provider reads and writes use the server-stored workspace mapping.

| Route | Behavior |
| --- | --- |
| `GET /api/zernio/accounts` | Returns the mapped profile's Zernio accounts, cached for 2 minutes. Cursor pagination is followed server-side. |
| `GET /api/zernio/profiles` | For the configured profile owner only, returns profiles available under the Zernio API key and the current workspace selection; cached for 10 minutes. |
| `POST /api/zernio/profiles` | Validates and maps an existing Zernio profile to the owner's Ola workspace. |
| `POST /api/zernio/connect/{platform}` | Creates/reuses the workspace's Zernio profile and returns a profile-scoped OAuth URL. Accepts an optional `accountId` only for reconnection after verifying ownership and platform. |
| `GET /api/zernio/posts?month=YYYY-MM` | Returns all provider posts in the requested calendar month, following Zernio cursors; monthly snapshots are cached for 1 minute. Without `month`, returns the first 50 posts. |
| `POST /api/zernio/posts` | Validates selected account ids against the profile's live Zernio accounts, then publishes or schedules with a Zernio idempotency key. |
| `GET /api/zernio/media` | Derives de-duplicated media links from the first 50 Zernio posts. |
| `POST /api/zernio/media/presign` | Requests a Zernio presigned upload URL; the browser uploads the file directly to that URL. |
| `GET /api/zernio/analytics` | Reads the last 30 days of profile-scoped analytics (first page, up to 50 posts), cached for 60 minutes to match Zernio's analytics cache interval. |

The corresponding UI is available at `/launches`, `/compose`, `/analytics`, `/media`, and `/settings`. `/launches` displays Zernio posts in a navigable month grid and a chronological list. Fresh data is served from the Supabase cache until its TTL expires; errors are returned visibly rather than replaced with fake local data.

### Cache refresh and rate-limit behavior

- Provider snapshots are keyed by workspace and provider profile/resource. A short database lease ensures concurrent requests for the same expired cache entry share one Zernio refresh instead of all triggering a refresh.
- Account snapshots: 2 minutes. Profile picker: 10 minutes. Post lists: 1 minute per month; the unfiltered first-page list used by Media is cached separately. Analytics: 60 minutes.
- A successful post create invalidates post and analytics snapshots for that workspace. A subsequent calendar read refreshes the provider state.
- If a refresh receives HTTP 429 and a previous snapshot exists, Ola serves that snapshot with `stale: true`; all affected screens indicate that it is stale. Concurrent requests also receive the existing snapshot while another request refreshes it. Without a previous snapshot, the 429 is returned explicitly.
- When Zernio returns `Retry-After`, the API relays it to the browser. Composer retries rate-limited media-presign and post-create requests up to four times, waits the provider-specified delay (up to 60 seconds per wait), and reuses the same idempotency key. It also honors retry hints for provider idempotency conflicts and concurrent cold-cache refreshes. Selected files remain in the page for a manual retry if automatic retries are exhausted. Keep the composer open until the request finishes.
- This is browser-driven retry, not a durable server queue. If the browser closes before a rate-limited submit succeeds, an unsubmitted operation is not processed in the background. Durable publishing jobs, persistent pending-post metadata, and retry after browser closure are intentionally deferred until the queue design stage.

### Media storage and previews

Selecting a file creates a local browser preview (image/video/PDF) and does not call Zernio or upload the bytes. The browser uploads selected files to Zernio only when the user submits the post. If presigning is rate-limited, the browser retries with `Retry-After`; if post creation is rate-limited after upload, the composer retains the uploaded media URL and retries without uploading it again during the same compose session.

Zernio documents a **5 GB per-file presign limit**, not a total account storage quota. Presigned PUT URLs expire after 1 hour. Uploaded but unused media expires after 7 days; Zernio says this becomes 1 day and single-use when zero-content-retention is enabled. When a post is created, Zernio copies the upload into its post storage. Each social platform may impose stricter media type, size, duration, count, or aspect-ratio rules. Zernio's public API documentation does not specify a total media-storage quota or a storage-usage endpoint; check the Zernio plan/dashboard or support before promising user storage allowances. Ola does not currently retain media blobs in Supabase or meter per-user media usage.

This iteration does not impose a new Ola file-size policy. The 5 GB provider limit is not a promise that every platform accepts a file of that size, nor that the browser, hosting plan, or platform can process it.

## Workspace schema and access control

The repo uses imperative migrations and has no `supabase/schemas/` declarative workflow. Workspace and webhook tables are defined in [20261112063830_zernio_workspace_foundation.sql](../supabase/migrations/20261112063830_zernio_workspace_foundation.sql); cached provider snapshots are defined in [20261112100739_zernio_provider_cache.sql](../supabase/migrations/20261112100739_zernio_provider_cache.sql). Both migrations must be applied before deploying code that uses the cache.

- `workspaces` has one owner per user, a timezone, and RLS policies for owner-only CRUD.
- `zernio_profiles` maps one workspace to one Zernio profile. Authenticated users can read their own mapping, but cannot create or change it. The Next.js server uses a server-only Supabase secret key to write mappings after verifying the user session and successfully resolving/creating the profile at Zernio.
- `zernio_webhook_events` is an event-id dedupe/receipt table. `zernio_webhook_event_profiles` associates a receipt with every matching Ola workspace, including events that target more than one profile.
- Both webhook tables have RLS enabled and no `anon`/`authenticated` grants or policies. The Edge Function writes with Supabase's server-side secret key.
- `zernio_api_cache` stores short-lived provider response JSON by workspace and cache key. RLS allows authenticated owners to read only their workspace snapshots; only the server-side secret key can write them.

Apply the migration only after reviewing it against the target project's existing schema and migration history:

```sh
supabase link --project-ref <project-ref>
supabase db push --dry-run
supabase db push
```

Do not apply it manually in the hosted SQL editor or skip the dry run.

## Environment and secrets

### Next.js server

Configure these values in local `.env.local` and in the server deployment environment:

```env
NEXT_PUBLIC_SUPABASE_URL=https://<project-ref>.supabase.co
NEXT_PUBLIC_SUPABASE_PUBLISHABLE_KEY=<publishable-key>
SUPABASE_SECRET_KEY=<server-only-secret-key>
ZERNIO_API_KEY=<Zernio-api-key>
APP_BASE_URL=https://<ola-hostname>
ZERNIO_PROFILE_OWNER_USER_ID=<Supabase-auth-user-UUID>
```

`SUPABASE_SECRET_KEY`, `ZERNIO_API_KEY`, and `APP_BASE_URL` are server-only. Never prefix them with `NEXT_PUBLIC_` or return their values in API responses. The legacy `SUPABASE_SERVICE_ROLE_KEY` name is accepted as a server-side fallback for existing deployments; a new Supabase secret key is preferred. Local example placeholders live in `.env.example`.

To securely link a pre-existing Zernio default profile instead of creating a new empty profile, set `ZERNIO_PROFILE_OWNER_USER_ID` to the intended Supabase Auth user's UUID in the Next.js server environment. That user can then select a Zernio profile in `/settings`; profile ids are verified against Zernio before mapping. Do not remove the owner check or expose profile linking to every authenticated user.

For server-side profile mapping, `SUPABASE_SECRET_KEY` must be a Supabase secret key (`sb_secret_...`) or the legacy `SUPABASE_SERVICE_ROLE_KEY`. Do not use the publishable key for this operation. If the setting is missing or still has the example placeholder, profile-link requests return a configuration error. Get the server-only key from the Supabase project's API Keys settings, set it only in the Next.js host's server environment or ignored local `.env.local`, and restart/redeploy the Next.js server.

The app uses the documented Zernio API base `https://zernio.com/api/v1` and sends `Authorization: Bearer <ZERNIO_API_KEY>`. It does not expose a Zernio token to the browser.

### Supabase Edge Function

The public webhook function reads `ZERNIO_WEBHOOK_SECRET` from Edge Function secrets. Supabase provides `SUPABASE_URL` and `SUPABASE_SECRET_KEYS` to Edge Functions; the implementation also supports the legacy `SUPABASE_SERVICE_ROLE_KEY` variable.

Set `ZERNIO_WEBHOOK_SECRET` in **Supabase Dashboard → Edge Functions → Secrets**. For local function testing, create `supabase/functions/.env` (ignored by Git) with the same secret:

```env
ZERNIO_WEBHOOK_SECRET=<the-same-secret-configured-for-the-Zernio-endpoint>
```

Do not commit either local secret file or paste secrets into tickets, logs, or documentation.

### Application deployment

The Next.js server must also be deployed by a Next.js-capable host. A Supabase GitHub integration does not deploy this Next.js frontend; it may deploy Supabase migrations/functions according to its configured workflow. Configure `NEXT_PUBLIC_SUPABASE_URL`, `NEXT_PUBLIC_SUPABASE_PUBLISHABLE_KEY`, `SUPABASE_SECRET_KEY`, `ZERNIO_API_KEY`, `APP_BASE_URL`, and `ZERNIO_PROFILE_OWNER_USER_ID` in the Next.js host's server environment, then deploy the same branch there. Never put the secret keys in GitHub variables exposed to client builds or in `NEXT_PUBLIC_*` variables.

For local development with the Supabase CLI and Docker available:

```sh
supabase start
supabase functions serve zernio-webhook --env-file supabase/functions/.env --no-verify-jwt
```

In another terminal, POST a body with an invalid signature to `http://127.0.0.1:54321/functions/v1/zernio-webhook`; the expected response is 401. Use Zernio's webhook test action for a correctly signed event. Do not generate a real signature in shell history or commit a test secret.

## Zernio webhook setup

The function is [supabase/functions/zernio-webhook/index.ts](../supabase/functions/zernio-webhook/index.ts). Its config disables Supabase JWT verification because Zernio does not send a Supabase user token; HMAC verification is mandatory inside the function.

1. Deploy the reviewed database migration.
2. Set `ZERNIO_WEBHOOK_SECRET` in Supabase Edge Function secrets.
3. Deploy the function:

   ```sh
   supabase functions deploy zernio-webhook
   ```

4. In the Zernio webhook dashboard, create an endpoint at:

   ```text
   https://<project-ref>.supabase.co/functions/v1/zernio-webhook
   ```

5. Configure the endpoint's **secret** to the exact same value as `ZERNIO_WEBHOOK_SECRET`. Zernio signs the raw JSON request body with lowercase-hex HMAC-SHA256 in `X-Zernio-Signature`.
6. Subscribe only to events Ola currently needs: `account.connected`, `account.disconnected`, `post.scheduled`, `post.published`, `post.failed`, `post.partial`, `post.cancelled`, and `analytics.synced`. Profile filtering can be set to the workspace profile ids if you later create separate staging/production endpoints.
7. Send a test event from Zernio. A valid delivery returns 2xx; an invalid signature returns 401. Check the Edge Function logs for database/configuration failures.

Zernio retries deliveries and expects a 2xx response within five seconds. The function verifies the HMAC over the unmodified request body, deduplicates on the event `id` (also `X-Zernio-Event-Id`), and stores no webhook body. A database write failure returns 500 so Zernio can retry. Duplicate deliveries safely return 2xx and do not duplicate receipt or profile association rows. Unknown profile ids are acknowledged but are not associated with an Ola workspace.

The webhook currently records event receipts only; it does not synchronize provider state into a durable second database. Calendar, channel, and analytics views use short-lived cached provider responses refreshed from Zernio. Profile association uses the signed event's profile id and the server-managed profile mapping, so existing Zernio profiles with a different or unset `externalId` still associate correctly.

Webhook receipts currently have no automatic retention cleanup. Choose and implement a retention window before sustained production use; deleting a receipt too early can allow a later Zernio redelivery to be recorded as new.

## Reliability and safety rules

- Profile creation uses `externalId` and a stable `Idempotency-Key`; an ambiguous request can be retried without creating duplicate workspace profiles.
- Post submissions use a stable browser request id, forwarded as Zernio's `Idempotency-Key`. Retrying an unchanged submission reuses that id within a 23-hour safety window; only a hash, id, and creation time are stored in session storage. After that window, the UI asks the user to check the calendar before generating a new key, since Zernio's retry protection lasts 24 hours.
- Post targets are selected from the current Zernio account list and revalidated server-side against the authenticated workspace profile before creation.
- Times are converted from the browser's local datetime to an ISO UTC timestamp and submitted with the browser's IANA timezone.
- OAuth redirects are built from configured `APP_BASE_URL`, not from a client-supplied callback URL.
- Zernio account/profile IDs, post content, and provider error details are not written to server logs by default. The webhook intentionally retains only receipt metadata.
- Composer media URLs are limited to HTTPS assets returned by Zernio's media upload flow (`media.zernio.com`); it does not ask Zernio to fetch arbitrary client-provided hosts.
- Do not add OAuth tokens, Zernio API keys, webhook secrets, or Supabase secret keys to browser bundles, Postgres, error messages, or committed files.

## Current gaps before native Postiz feature parity

This is a live Zernio-backed foundation, not complete Postiz parity. Current UI/data limitations:

- The calendar reads each selected month from Zernio, follows provider cursors, and offers month/list views. It does not yet include filtering, editing, cancellation, draft, approval, or queue controls.
- The composer supports text, selected accounts, uploaded media, immediate publishing, and scheduled posts. It does not yet expose platform-specific content, post editing, approval workflows, or channel capability-aware validation.
- The media page derives links from the latest 50 posts because it does not claim to be a complete standalone asset browser.
- Analytics reads one page (up to 50 posts) for the last 30 days. It does not yet paginate or show daily/follower charts, best-time recommendations, or a background refresh schedule.
- Team invitations, multi-member roles, workspace switching, inbox, agents, billing, and ads are not implemented. The current schema intentionally gives each authenticated user one owner workspace.

These are explicit product gaps rather than simulated success states. Expand them only against documented Zernio endpoints and after deciding retention, workspace membership, and authorization behavior.

## References

- [Zernio quickstart](https://docs.zernio.com/quickstart)
- [Zernio multi-tenant profiles](https://docs.zernio.com/multi-tenant)
- [Zernio webhook contract and signatures](https://docs.zernio.com/webhooks)
- [Zernio post creation](https://docs.zernio.com/posts/create-post)
- [Zernio media uploads](https://docs.zernio.com/guides/media-uploads)
- [Zernio analytics](https://docs.zernio.com/multi-tenant/analytics)
- [Supabase Edge Function secrets](https://supabase.com/docs/guides/functions/secrets)
- [Supabase Edge Function configuration](https://supabase.com/docs/guides/functions/function-configuration)
