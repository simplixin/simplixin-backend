# API reference

Base URL: `http://localhost:8000`. All `/v1/*` endpoints except `/v1/auth/register`, `/v1/auth/login`, `/v1/plans`, `/health`, `/ready` require `Authorization: Bearer <JWT>`. Workspace selection uses the optional `x-simplixin-workspace` header; it only narrows the set of workspaces the caller already belongs to and is never proof of membership.

Errors use `{"error": "...", "code": "...", "details": {...}?}`. The full endpoint catalog is `docs/rust-neon-server-roadmap.md` §5; generated OpenAPI is served at `/openapi.json`.

## Auth
| Method | Path | Purpose |
| --- | --- | --- |
| POST | `/v1/auth/register` | Create user, organization, default workspace, membership, verification email |
| POST | `/v1/auth/login` | Password → JWT access + rotating refresh token |
| POST | `/v1/auth/refresh` | Rotate refresh token |
| POST | `/v1/auth/logout` | Revoke refresh session |
| GET | `/v1/auth/me` | User, profile, memberships |
| POST | `/v1/auth/verify-email`, `/resend-verification`, `/forgot-password`, `/reset-password` | Email flows via Maileroo |
| GET | `/v1/profile`, PATCH `/v1/profile` | Profile fields/preferences |

## Tenancy
| Method | Path | Purpose |
| --- | --- | --- |
| GET/POST | `/v1/workspaces` | List/create workspaces |
| GET/PATCH/DELETE | `/v1/workspaces/{id}` | Workspace detail/settings/delete |
| GET | `/v1/workspaces/{id}/members` | Members |
| PATCH/DELETE | `/v1/workspaces/{id}/members/{user}` | Role / removal |
| POST | `/v1/workspaces/{id}/invites` | Invite by email |
| DELETE | `/v1/workspaces/{id}/invites/{invite}` | Cancel invite |
| GET | `/v1/invitations/{token}` | Public invite preview |
| POST | `/v1/invitations/{token}/accept`, `/decline` | Respond to invite |

## Domain CRUD
Whitelisted workspace-scoped tables expose GET/POST at the collection and GET/PATCH/DELETE at `/{id}`: `/v1/posts`, `/v1/social-accounts`, `/v1/ideas`, `/v1/idea-stages`, `/v1/labels`, `/v1/signatures`, `/v1/templates`, `/v1/feeds`, `/v1/feed-collections`, `/v1/feed-items`, `/v1/repurposes`, `/v1/media`, `/v1/inbox/conversations`, `/v1/inbox/messages`, `/v1/ads/campaigns`, `/v1/webhooks`, `/v1/webhook-logs`, `/v1/jobs`.

## Brands (Zernio profiles)
| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/v1/brands` | Brands with `account_count` |
| POST | `/v1/brands/sync` | Import real Zernio profiles as brands and their accounts |
| GET | `/v1/brands/{id}`, `/v1/brands/{id}/accounts` | Brand detail / accounts |
| POST/PATCH/DELETE | `/v1/brands[/{id}]` | Manual brand management (extra brands need `multiple_brands`) |

A user owns exactly one workspace; workspace creation and invitation acceptance for a second workspace return 409. `POST /v1/subscriptions/manual` with `{"plan_code":"agency"}` activates a plan without a payment provider and grants its entitlements.

## Publishing, media, providers
| Method | Path | Purpose |
| --- | --- | --- |
| POST | `/v1/posts/{id}/publish` | Idempotent publish; Zernio 429 → R2 fallback + `publish_fallbacks` |
| POST | `/v1/posts/{id}/approve`, `/reject` | Human approval gate |
| PATCH | `/v1/posts/{id}/schedule` | Reschedule |
| GET | `/v1/posts/{id}/events` | Stored provider events |
| POST | `/v1/media/presign` | `{action: upload|download|part, object_key, ...}` R2 presign |
| POST | `/v1/media/multipart` | `{action: start|complete|abort, ...}` |
| GET | `/v1/media/{id}/download-url` | Signed download URL |
| DELETE | `/v1/media/{id}` | Delete R2 object + metadata |
| POST | `/v1/media/import` | HTTPS-only SSRF-guarded import job |
| GET | `/v1/providers` | Provider catalog + capability matrix |
| GET/DELETE | `/v1/connections`, `/v1/connections/{id}` | Connections |
| POST | `/v1/connections/{platform}/connect` | Provider OAuth URL |
| GET | `/v1/social-accounts/{id}/{action}` | Queued provider action |
| GET | `/v1/analytics/report`, `/v1/analytics/publications/{id}` | Stored-data analytics |

## Billing, jobs, realtime, MCP, AI
| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/v1/plans`, `/v1/subscriptions`, `/v1/entitlements`, `/v1/invoices`, `/v1/payment-transactions` | Billing reads |
| POST | `/v1/usage` | Idempotent usage record |
| GET/POST/DELETE | `/v1/api-keys[/{id}]` | Workspace API keys (plaintext shown once) |
| POST | `/v1/payments/webhook`, `/v1/webhooks/zernio` | Verified, deduplicated inbound webhooks |
| POST | `/v1/webhooks/{id}/{action}` | Queued outbound action |
| GET | `/v1/events/stream` | SSE from `realtime_events` |
| POST | `/mcp` | JSON-RPC 2.0 Streamable HTTP, workspace-scoped |
| GET/POST | `/v1/ai/providers`, `/v1/ai/models`, `/v1/agents`, `/v1/knowledge/sources`, `/v1/knowledge/documents` | AI foundation |
| POST | `/v1/knowledge/search`, `/v1/knowledge/documents/{id}/reindex` | pgvector search / async embedding |

## Frontend compatibility
`GET /v1/page?path=...` returns the `usePageResource` envelope `{props:{hasData,items,workspaceId,displayTimezone,filters},component:"supabase",url,version:null}`. Unprefixed aliases (`/posts`, `/create/ideas`, `/repurposes`, `/media`, `/channels`, ...) mirror the frontend's current `supabaseRequest` shim.
