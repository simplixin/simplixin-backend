# Frontend wiring: Next.js → Rust backend

This file is the handoff for a frontend OpenCode session working in
`/home/byte/Documents/node/ola`. It describes exactly what must change to stop using
the Supabase JS client and use the Rust API instead, without rebuilding the UI.

Backend repository: `/home/byte/Rust/simplixin` (this repo). Backend is currently
running at `http://127.0.0.1:8000`. Do not edit the backend from the frontend session;
if a contract is missing, report it and add it here.

## Ground rules

- Do not rebuild UI pages or touch the Laravel source at `/home/byte/Documents/node/trypost`.
- The Rust server is the only source of truth for auth, tenancy, billing, and data.
- Workspace ids from the browser are **selection hints only**, never authorization.
  Send the chosen workspace as `x-simplixin-workspace`; the backend derives membership
  from the JWT and returns 404/403 for anything else.
- Never put secrets in `NEXT_PUBLIC_*`. The Rust API key, R2, Maileroo, Zernio and
  embedding credentials stay server-side in the backend.

## 1. Environment

Add to the frontend `.env` / `.env.example`:

```env
NEXT_PUBLIC_API_BASE_URL=http://localhost:8000
# Server-side only, used by the BFF route handlers:
BACKEND_INTERNAL_URL=http://127.0.0.1:8000
```

No `NEXT_PUBLIC_API_*` variable exists today; this is new. Keep `APP_BASE_URL` for links
in emails (it must point at the frontend origin). The Rust server's CORS allow-list is
`CORS_ORIGINS` (default `http://localhost:3000`) — add production origins there.

## 2. Auth transport (choose one)

### Recommended: server-side BFF with HttpOnly cookies

The frontend already uses `@supabase/ssr` cookies. Replace that mechanism with a small
Next.js Route Handler that proxies to Rust. The browser only ever sees relative
`/api/backend/*` URLs, so no token is exposed to JS and CORS is irrelevant.

Files to create/change:
- `app/api/backend/[...path]/route.ts` — catch-all proxy
- `app/api/auth/login/route.ts`, `app/api/auth/logout/route.ts` — cookie set/clear
- `middleware.ts` — stop refreshing Supabase sessions; just preserve cookies

Proxy behavior:
1. Read `simplixin_access` and `simplixin_refresh` HttpOnly cookies.
2. Forward `Authorization: Bearer <access>` and `x-simplixin-workspace` to the backend.
3. On backend `401` and a refresh cookie exists, call `POST {BACKEND_INTERNAL_URL}/v1/auth/refresh`,
   set the rotated cookies, and retry once.
4. Return the backend status/JSON unchanged.

Client calls then look like `fetch('/api/backend/v1/posts', …)`.

### Simpler dev-only: direct client fetch

If you want to move fast locally, store the access token in memory and add a Bearer
header directly to `NEXT_PUBLIC_API_BASE_URL`. CORS is already configured for
`localhost:3000`. This exposes the token to JS (XSS risk) — do not ship it.

```ts
// lib/api/client.ts
export async function api<T>(path: string, init: RequestInit = {}): Promise<T> {
  const res = await fetch(`${process.env.NEXT_PUBLIC_API_BASE_URL}${path}`, {
    ...init,
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...(workspaceId ? { 'x-simplixin-workspace': workspaceId } : {}),
      ...init.headers,
    },
  });
  if (!res.ok) throw new ApiError(await res.json(), res.status);
  if (res.status === 204) return {} as T;
  return res.json();
}
```

## 3. Endpoint contract

Full reference: `docs/api/README.md`, runnable examples: `request.http`,
implementation: `src/handler/*.rs` and `tests` in `scripts/test_all.py` (backend repo).

### Shared shapes

```ts
type ApiError = { error: string; code: string; details?: unknown };

type AuthResponse = {
  access_token: string;
  refresh_token: string;
  token_type: 'Bearer';
  expires_in: number;
  user: {
    id: string;
    email: string;
    email_verified: boolean;
    profile: Record<string, unknown>;
    memberships: { name: string; role: string; workspace_id: string }[];
  };
};

// GET /v1/page?path=... — exactly what usePageResource expects
type PageEnvelope = {
  props: {
    hasData: boolean;
    items: unknown[];
    workspaceId: string | null;
    displayTimezone: string;
    filters: { labels: unknown[]; untagged: boolean; channels: unknown[] };
  };
  component: 'supabase';
  url: string;
  version: null;
};
```

### Auth — replaces `lib/simplixin-services.ts` `useSupabaseAuth()`

| Current frontend call | Rust endpoint | Body → response |
| --- | --- | --- |
| `signUp(email,password,metadata)` | `POST /v1/auth/register` | `{email,password,name?}` → `AuthResponse` |
| `signInWithPassword` | `POST /v1/auth/login` | `{email,password}` → `AuthResponse` |
| — | `POST /v1/auth/refresh` | `{refresh_token}` → new `AuthResponse` |
| `signOut()` | `POST /v1/auth/logout` | `{refresh_token}` → 204 |
| `auth.getUser()` | `GET /v1/auth/me` | → `user` object above |
| `resend({type:'signup'})` | `POST /v1/auth/resend-verification` | `{email}` |
| `resetPasswordForEmail(email)` | `POST /v1/auth/forgot-password` | `{email}` |
| `updateUser({password})` | `POST /v1/auth/reset-password` | `{token,password}` |
| verification link | `POST /v1/auth/verify-email` | `{token}` only — **no password field** |

`GET /v1/profile` / `PATCH /v1/profile` replace direct `profiles` table reads/writes.

### Page data — replaces `loadPageProps`, `fetchPageProps`, `loadResource`

```
GET {API}/v1/page?path=<same path string the UI currently passes>
Authorization: Bearer <token>
x-simplixin-workspace: <selected workspace id, optional>
```

Returns the `PageEnvelope` above. `usePageResource` and `useSupabaseResource` can share
this one endpoint; the `component: "supabase"` value is kept deliberately for UI
compatibility.

### Workspace/membership — replaces `workspace_members` queries and RLS selection

| Endpoint | Purpose |
| --- | --- |
| `GET /v1/auth/me` | `memberships[]` replaces `currentWorkspaceId()` and `useCurrentWorkspace()` |
| `GET/POST /v1/workspaces` | List/create (create returns 409: one workspace per user) |
| `GET/PATCH/DELETE /v1/workspaces/{id}` | Detail/settings/delete |
| `GET /v1/workspaces/{id}/members` | Members + profiles |
| `POST /v1/workspaces/{id}/invites` | Invite (sends Maileroo email) |
| `GET /v1/invitations/{token}`, `POST .../accept`, `.../decline` | Invite flow |
| `GET /v1/entitlements` | Resolved entitlements for the active workspace |

Keep the localStorage key `simplixin:active-workspace`, but treat it only as the value
for the `x-simplixin-workspace` header. Validate it against `/v1/auth/me` on startup.

### Generic CRUD — replaces `useSupabaseTable` and `supabase.from(...)`

Whitelisted collections (all support `GET`/`POST` at collection and `GET`/`PATCH`/`DELETE` at `/{id}`):

`/v1/posts`, `/v1/social-accounts`, `/v1/ideas`, `/v1/idea-stages`, `/v1/labels`,
`/v1/signatures`, `/v1/templates`, `/v1/feeds`, `/v1/feed-collections`,
`/v1/feed-items`, `/v1/repurposes`, `/v1/media`, `/v1/inbox/conversations`,
`/v1/inbox/messages`, `/v1/ads/campaigns`, `/v1/webhooks`, `/v1/webhook-logs`,
`/v1/jobs`, `/v1/brands`.

- List query params: `workspace`, `limit` (default 200, max 500), `offset`, and filters
  `status`, `platform`, `provider_code`, `idea_stage_id`, `social_account_id`,
  `parent_post_id`, `kind`, `type`, `event_type`, `code`, `slug`, `definition_name`.
- `POST` sends a JSON object; the backend derives and injects `workspace_id` and ignores
  client `id`/`workspace_id`. Response: `201` + one row object.
- `PATCH` sends changed fields; response: one row object. `DELETE` returns `204` with no body.
- The old `supabaseRequest` shim expected `{}` for DELETE — map a 204 to `{}` in the shim.
- Errors are `{error,code,details?}` with HTTP 400/403/404/409/422/503.

Unprefixed aliases exist for the current shim paths: `/posts`, `/create/ideas`,
`/create/templates`, `/create/feeds`, `/repurposes`, `/media`, `/channels`. They are
temporary compatibility routes — prefer the `/v1/*` paths in new code.

### Feature endpoints

| Area | Endpoints |
| --- | --- |
| Brands (= Zernio profiles) | `GET/POST /v1/brands`, `POST /v1/brands/sync`, `GET/PATCH/DELETE /v1/brands/{id}`, `GET /v1/brands/{id}/accounts` |
| Publishing | `POST /v1/posts/{id}/publish` (idempotent), `/approve`, `/reject`, `PATCH /v1/posts/{id}/schedule`, `GET /v1/posts/{id}/events` |
| Media | `POST /v1/media/presign` (`upload`/`download`/`part`), `POST /v1/media/multipart`, `GET /v1/media/{id}/download-url`, `POST /v1/media/import` |
| Providers | `GET /v1/providers`, `GET /v1/connections`, `POST /v1/connections/{platform}/connect`, `DELETE /v1/connections/{id}`, `GET /v1/social-accounts/{id}/{action}`, `GET /v1/analytics/report` |
| Billing | `GET /v1/plans`, `/v1/subscriptions`, `/v1/entitlements`, `/v1/invoices`, `/v1/payment-transactions`; `POST /v1/usage`, `/v1/subscriptions/manual`, `/v1/api-keys` |
| Webhooks | `POST /v1/webhooks/zernio`, `/v1/payments/webhook`, `/v1/webhooks/{id}/{action}` |
| Realtime | `GET /v1/events/stream` (SSE, replaces Supabase Realtime subscriptions) |
| MCP | `POST /mcp` (JSON-RPC 2.0; needs `mcp` entitlement) |
| AI/knowledge | `/v1/ai/*`, `/v1/agents/*`, `/v1/knowledge/*` (need `ai_assistant`/`ai_growth`) |

## 4. Known gaps and prerequisites

- **Media upload**: the UI currently `POST`s `FormData` to `/media` and expects
  `{id,url,type}`. The Rust API does not accept multipart there. Wire a two-step flow:
  `POST /v1/media/presign` → browser `PUT` directly to R2 → `POST /v1/media` with
  `{bucket,object_key,mime_type}`. Requires R2 env vars in the backend; without them the
  presign endpoint returns an explicit 503.
- **OAuth login**: `GET /v1/auth/oauth/{google|github}` returns a redirect URL, but the
  callback is a `501` stub. Email/password is the working flow.
- **No Rust equivalents yet** for `/welcome/plan`, `/connect/bluesky`,
  `/connect/mastodon/authorize`. Leave those UI actions with an explicit "not available"
  state rather than inventing data.
- `/v1/agents/{id}/execute` returns `not_implemented`; provider-specific social lookups
  enqueue a job and return `{queued:true,job_id}`.
- One workspace per user; multiple brands require the agency plan (`multiple_brands`
  entitlement). Do not build a workspace switcher implying otherwise.
- The verification/reset/invitation emails link to `APP_BASE_URL` paths. Add frontend
  pages that POST their `token` query param to the matching `/v1/auth/*` endpoint.

## 5. Migration order for the frontend session

1. Add env vars and `lib/api/client.ts` (or the BFF proxy) with Bearer + workspace header.
2. Replace `useSupabaseAuth()` and `lib/supabase/client.ts`/`server.ts` session handling
   with the auth endpoints; set/rotate cookies in route handlers.
3. Point `loadPageProps` / `loadResource` at `GET /v1/page?path=...`.
4. Replace `useSupabaseTable` and `supabaseRequest` with generic `/v1/*` CRUD; map 204 → `{}`.
5. Replace workspace queries with `/v1/auth/me` + `/v1/workspaces` and send the workspace header.
6. Wire brands, publishing, media presign, analytics, webhooks, SSE as needed.
7. Remove `createBrowserClient`/`createServerClient` imports once all 42 call sites are
   migrated (grep: `grep -rl 'createBrowserClient\|createServerClient\|supabase.from\|supabaseRequest' --include='*.ts' --include='*.tsx' .`).

## 5b. New product endpoints (frontend work needed)

The frontend currently has no UI for these; the Rust API is ready:

- Workflow studio: `GET/POST /v1/workflows`, `GET/PATCH/DELETE /v1/workflows/{id}`,
  `POST /v1/workflows/{id}/run`, `GET /v1/workflows/{id}/executions`.
  Graphs are the existing React Flow shape from `lib/workflows/types.ts`
  (`nodes`/`edges` JSON arrays). See `docs/api/README.md`.
- PDF knowledge: `POST /v1/knowledge/pdf` with `{source_name, object_key}` (after
  `POST /v1/media/presign`) or `{source_name, content_base64}`, and
  `POST /v1/knowledge/ask` with `{question, source_types?, limit?}`.
- Agents: `POST /v1/agents/{id}/execute` accepts `{prompt, session_id?, trigger_type?}`
  and returns `{execution_id, session_id, answer, provider, model}`.
- Automation: `/v1/automation/rules`, `/v1/automation/logs`,
  `/v1/automation/settings/{account_id}`.
- Cost: `/v1/cost/report`, `/v1/cost/budget`, `/v1/cost/events`.

These replace the frontend's planned `workflow-node` Edge Function: send the same
`social_action` fields (`operation`, `platform`, `accountId`, `content`,
`idempotencyKey`) to the Rust executor, which resolves tenancy from the JWT.

## 6. Verification

Backend (already green at handoff):

```sh
cd /home/byte/Rust/simplixin
cargo test                       # 13 tests
cargo clippy -- -D warnings
cargo fmt --check
python3 scripts/test_all.py      # 150 requests, 0 unexpected failures
```

Frontend after wiring:

```sh
cd /home/byte/Documents/node/ola
pnpm exec tsc --noEmit
pnpm lint
pnpm build
```

Manual smoke: register/login with the Rust API, open `/posts` (page envelope), create a
label, sync brands, verify `x-simplixin-workspace` selects only your workspace, and
confirm a cross-workspace id returns 404/403.
