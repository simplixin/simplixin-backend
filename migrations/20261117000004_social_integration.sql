-- Provider-independent social integration domain.
--
-- Zernio is seeded as the first provider, but no schema object is named after
-- it. Capabilities are stored as data so additional providers can be added
-- without schema changes. Requires migrations 01 (foundation), 02
-- (identity/tenancy) and 03 (entitlements) to run first.
--
-- Write path: provider interactions and back-office writes go through
-- service_role (Edge Functions / workers). Authenticated clients get reads on
-- workspace-scoped domain tables; the two user-facing writes in this schema
-- are exposed as narrowly scoped RPCs in the media migration.

-- ---------------------------------------------------------------------------
-- 1. Provider catalog (global, read-only for clients)
-- ---------------------------------------------------------------------------

create table public.social_providers (
  code text primary key,
  name text not null,
  base_url text,
  auth_type text not null default 'oauth2'
    constraint social_providers_auth_type_check
      check (auth_type in ('oauth2', 'oauth1', 'api_key', 'basic', 'none')),
  is_active boolean not null default false,
  capability_matrix jsonb not null default '{}'::jsonb,
  limits jsonb not null default '{}'::jsonb,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint social_providers_code_check check (code ~ '^[a-z][a-z0-9_]*$'),
  constraint social_providers_name_check check (char_length(name) between 1 and 120)
);

comment on table public.social_providers is
  'Provider registry. code is a stable slug; capabilities are data in social_platform_capabilities.';

create trigger social_providers_set_updated_at
  before update on public.social_providers
  for each row execute function public.set_updated_at();

alter table public.social_providers enable row level security;
revoke all on public.social_providers from public, anon, authenticated;
grant select on public.social_providers to authenticated;
grant all on public.social_providers to service_role;

create policy social_providers_catalog_select on public.social_providers
  for select to authenticated
  using (true);

insert into public.social_providers (
  code, name, base_url, auth_type, is_active, capability_matrix, limits, metadata
)
values (
  'zernio',
  'Zernio',
  null, -- deployment-specific; configured server-side, never exposed to clients
  'oauth2',
  true,
  '{
    "connect": true,
    "publish_now": true,
    "schedule": true,
    "edit": false,
    "delete": false,
    "media_image": true,
    "media_video": true,
    "analytics": true,
    "inbox": false,
    "comments": false,
    "ads": false,
    "targeting": false,
    "drafts": false
  }'::jsonb,
  '{
    "presign_max_file_bytes": 5368709120,
    "presign_url_ttl_seconds": 3600,
    "unused_media_ttl_days": 7
  }'::jsonb,
  '{
    "notes": "First implemented provider. REST base URL is deployment-specific and held server-side. See docs/zernio-supabase-integration.md for the endpoints that back each supported capability."
  }'::jsonb
)
on conflict (code) do nothing;

-- ---------------------------------------------------------------------------
-- 2. Explicit provider x platform x capability matrix
-- ---------------------------------------------------------------------------

create table public.social_platform_capabilities (
  provider_code text not null
    references public.social_providers (code) on update cascade on delete cascade,
  platform text not null,
  capability text not null,
  supported boolean not null default false,
  notes text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (provider_code, platform, capability),
  constraint social_platform_capabilities_platform_check
    check (char_length(platform) between 1 and 64),
  constraint social_platform_capabilities_capability_check
    check (capability in (
      'connect', 'publish_now', 'schedule', 'edit', 'delete',
      'media_video', 'media_image', 'analytics', 'inbox', 'comments',
      'ads', 'targeting', 'drafts'
    ))
);

comment on table public.social_platform_capabilities is
  'Capability data, never assumed from provider identity. false means not supported or not yet verified.';

create trigger social_platform_capabilities_set_updated_at
  before update on public.social_platform_capabilities
  for each row execute function public.set_updated_at();

create index social_platform_capabilities_provider_supported_idx
  on public.social_platform_capabilities (provider_code, supported, platform);

alter table public.social_platform_capabilities enable row level security;
revoke all on public.social_platform_capabilities from public, anon, authenticated;
grant select on public.social_platform_capabilities to authenticated;
grant all on public.social_platform_capabilities to service_role;

create policy social_platform_capabilities_catalog_select
  on public.social_platform_capabilities
  for select to authenticated
  using (true);

-- Zernio rows are deliberately conservative: only the capabilities exercised
-- by the current adapter are marked supported. Everything else is false with
-- an explanation instead of being silently inferred.
insert into public.social_platform_capabilities (
  provider_code, platform, capability, supported, notes
)
select
  'zernio',
  platforms.platform,
  caps.capability,
  caps.supported,
  caps.notes
from (values
  ('bluesky'),
  ('facebook'),
  ('googlebusiness'),
  ('instagram'),
  ('linkedin'),
  ('pinterest'),
  ('reddit'),
  ('threads'),
  ('tiktok'),
  ('twitter'),
  ('youtube')
) as platforms(platform)
cross join (values
  ('connect', true,
   'Zernio GET /v1/connect/{platform} returns a profile-scoped OAuth URL.'),
  ('publish_now', true,
   'Zernio POST /v1/publish creates a post immediately.'),
  ('schedule', true,
   'Zernio POST /v1/publish accepts a future scheduledFor timestamp.'),
  ('edit', false,
   'Editing an existing Zernio post is not implemented in the current adapter.'),
  ('delete', false,
   'Deleting or cancelling a Zernio post is not implemented in the current adapter.'),
  ('media_video', true,
   'Presigned media upload accepts video; per-platform type and duration limits still apply.'),
  ('media_image', true,
   'Presigned media upload accepts images; per-platform size and aspect rules still apply.'),
  ('analytics', true,
   'Zernio GET /v1/analytics returns post metrics.'),
  ('inbox', false,
   'Inbox is not implemented in the current Zernio adapter.'),
  ('comments', false,
   'Comment management is not implemented in the current Zernio adapter.'),
  ('ads', false,
   'Advertising is not exposed by the current Zernio integration.'),
  ('targeting', false,
   'Audience targeting is not exposed by the current Zernio integration.'),
  ('drafts', false,
   'Drafts are not implemented; posts publish or schedule on submit.')
) as caps(capability, supported, notes)
on conflict (provider_code, platform, capability) do nothing;

-- ---------------------------------------------------------------------------
-- 3. Workspace connections to a provider
-- ---------------------------------------------------------------------------

create table public.social_connections (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  external_profile_id text not null,
  external_customer_id text,
  display_name text,
  status text not null default 'pending'
    constraint social_connections_status_check
      check (status in ('active', 'disconnected', 'error', 'pending')),
  scopes jsonb not null default '[]'::jsonb,
  metadata jsonb not null default '{}'::jsonb,
  connected_by uuid references auth.users (id) on delete set null,
  connected_at timestamptz,
  last_verified_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint social_connections_workspace_provider_profile_key
    unique (workspace_id, provider_code, external_profile_id),
  constraint social_connections_external_profile_id_check
    check (char_length(external_profile_id) between 1 and 255)
);

create trigger social_connections_set_updated_at
  before update on public.social_connections
  for each row execute function public.set_updated_at();

create index social_connections_workspace_provider_status_idx
  on public.social_connections (workspace_id, provider_code, status);
create index social_connections_provider_code_idx
  on public.social_connections (provider_code);
create index social_connections_connected_by_idx
  on public.social_connections (connected_by);

alter table public.social_connections enable row level security;
revoke all on public.social_connections from public, anon, authenticated;
grant select on public.social_connections to authenticated;
grant all on public.social_connections to service_role;

create policy social_connections_select_members on public.social_connections
  for select to authenticated
  using (public.is_workspace_member(social_connections.workspace_id));

-- ---------------------------------------------------------------------------
-- 4. Encrypted provider credentials (backend-only)
-- ---------------------------------------------------------------------------

create table private.social_connection_credentials (
  connection_id uuid primary key
    references public.social_connections (id) on delete cascade,
  access_token bytea,
  refresh_token bytea,
  expires_at timestamptz,
  token_type text,
  encryption_key_ref text not null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint social_connection_credentials_key_ref_check
    check (char_length(encryption_key_ref) between 1 and 255)
);

comment on table private.social_connection_credentials is
  'Ciphertext only. encryption_key_ref names a Vault secret; never expose through PostgREST.';

create trigger social_connection_credentials_set_updated_at
  before update on private.social_connection_credentials
  for each row execute function public.set_updated_at();

alter table private.social_connection_credentials enable row level security;
revoke all on private.social_connection_credentials from public, anon, authenticated;
grant all on private.social_connection_credentials to service_role;

-- ---------------------------------------------------------------------------
-- 5. Channels/accounts exposed by a connection
-- ---------------------------------------------------------------------------

create table public.social_accounts (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  connection_id uuid not null
    references public.social_connections (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  platform text not null,
  external_account_id text not null,
  username text,
  display_name text,
  avatar_object_key text, -- R2 object key, not a Supabase Storage path
  status text not null default 'active'
    constraint social_accounts_status_check
      check (status in ('active', 'disconnected', 'error', 'expired')),
  metadata jsonb not null default '{}'::jsonb,
  position integer not null default 0,
  timezone text not null default 'UTC',
  posting_goal integer,
  posting_schedule jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint social_accounts_workspace_provider_platform_account_key
    unique (workspace_id, provider_code, platform, external_account_id),
  constraint social_accounts_platform_check
    check (char_length(platform) between 1 and 64),
  constraint social_accounts_external_account_id_check
    check (char_length(external_account_id) between 1 and 255),
  constraint social_accounts_position_check check (position >= 0),
  constraint social_accounts_posting_goal_check check (posting_goal is null or posting_goal >= 0)
);

create trigger social_accounts_set_updated_at
  before update on public.social_accounts
  for each row execute function public.set_updated_at();

create index social_accounts_workspace_platform_status_idx
  on public.social_accounts (workspace_id, platform, status);
create index social_accounts_connection_id_idx
  on public.social_accounts (connection_id);
create index social_accounts_workspace_position_idx
  on public.social_accounts (workspace_id, position);

alter table public.social_accounts enable row level security;
revoke all on public.social_accounts from public, anon, authenticated;
grant select on public.social_accounts to authenticated;
grant all on public.social_accounts to service_role;

create policy social_accounts_select_members on public.social_accounts
  for select to authenticated
  using (public.is_workspace_member(social_accounts.workspace_id));

-- ---------------------------------------------------------------------------
-- 6. OAuth state (backend-only)
-- ---------------------------------------------------------------------------

create table private.oauth_states (
  state_hash text primary key,
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  user_id uuid not null references auth.users (id) on delete cascade,
  redirect_to text,
  scopes jsonb not null default '[]'::jsonb,
  created_at timestamptz not null default now(),
  expires_at timestamptz not null,
  constraint oauth_states_state_hash_check
    check (char_length(state_hash) between 16 and 255)
);

create index oauth_states_workspace_idx on private.oauth_states (workspace_id);
create index oauth_states_expires_at_idx on private.oauth_states (expires_at);

alter table private.oauth_states enable row level security;
revoke all on private.oauth_states from public, anon, authenticated;
grant all on private.oauth_states to service_role;

-- ---------------------------------------------------------------------------
-- 7. Posts
-- ---------------------------------------------------------------------------

create table public.social_posts (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  social_account_id uuid not null
    references public.social_accounts (id) on delete cascade,
  external_post_id text,
  status text not null default 'draft'
    constraint social_posts_status_check
      check (status in (
        'draft', 'scheduled', 'publishing', 'published', 'failed',
        'deleted', 'pending_approval'
      )),
  scheduled_at timestamptz,
  published_at timestamptz,
  content text,
  content_type text not null default 'text'
    constraint social_posts_content_type_check
      check (content_type in ('text', 'image', 'video', 'article', 'poll', 'link')),
  media jsonb not null default '[]'::jsonb,
  platform_meta jsonb not null default '{}'::jsonb,
  error jsonb,
  idempotency_key text unique,
  parent_post_id uuid references public.social_posts (id) on delete set null,
  created_by uuid references auth.users (id) on delete set null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint social_posts_idempotency_key_check
    check (idempotency_key is null or char_length(idempotency_key) between 1 and 255)
);

create trigger social_posts_set_updated_at
  before update on public.social_posts
  for each row execute function public.set_updated_at();

create index social_posts_workspace_status_scheduled_idx
  on public.social_posts (workspace_id, status, scheduled_at);
create index social_posts_due_idx
  on public.social_posts (scheduled_at)
  where status in ('scheduled', 'publishing');
create index social_posts_account_idx
  on public.social_posts (social_account_id);
create index social_posts_workspace_created_idx
  on public.social_posts (workspace_id, created_at desc);
create index social_posts_parent_id_idx
  on public.social_posts (parent_post_id);
create index social_posts_provider_code_idx
  on public.social_posts (provider_code);

alter table public.social_posts enable row level security;
revoke all on public.social_posts from public, anon, authenticated;
grant select on public.social_posts to authenticated;
grant all on public.social_posts to service_role;

create policy social_posts_select_members on public.social_posts
  for select to authenticated
  using (public.is_workspace_member(social_posts.workspace_id));

-- ---------------------------------------------------------------------------
-- 8. Per-account delivery results for a post
-- ---------------------------------------------------------------------------

create table public.social_post_destinations (
  post_id uuid not null
    references public.social_posts (id) on delete cascade,
  social_account_id uuid not null
    references public.social_accounts (id) on delete cascade,
  external_post_id text,
  status text not null default 'pending'
    constraint social_post_destinations_status_check
      check (status in ('pending', 'publishing', 'published', 'failed', 'deleted', 'skipped')),
  platform_url text,
  published_at timestamptz,
  error jsonb,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (post_id, social_account_id)
);

comment on table public.social_post_destinations is
  'No workspace_id column: tenancy is inherited from the parent social_posts row and enforced by RLS.';

create trigger social_post_destinations_set_updated_at
  before update on public.social_post_destinations
  for each row execute function public.set_updated_at();

create index social_post_destinations_account_idx
  on public.social_post_destinations (social_account_id);
create index social_post_destinations_status_idx
  on public.social_post_destinations (status);

alter table public.social_post_destinations enable row level security;
revoke all on public.social_post_destinations from public, anon, authenticated;
grant select on public.social_post_destinations to authenticated;
grant all on public.social_post_destinations to service_role;

create policy social_post_destinations_select_members
  on public.social_post_destinations
  for select to authenticated
  using (
    exists (
      select 1
      from public.social_posts p
      where p.id = social_post_destinations.post_id
        and public.is_workspace_member(p.workspace_id)
    )
  );

-- ---------------------------------------------------------------------------
-- 9. Durable publishing work (backend-only)
-- ---------------------------------------------------------------------------

create table public.publishing_jobs (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  post_id uuid not null
    references public.social_posts (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  kind text not null
    constraint publishing_jobs_kind_check
      check (kind in ('publish', 'schedule', 'delete', 'edit', 'status_sync')),
  status text not null default 'queued'
    constraint publishing_jobs_status_check
      check (status in ('queued', 'running', 'succeeded', 'failed', 'dead_letter')),
  attempts integer not null default 0,
  max_attempts integer not null default 5,
  next_run_at timestamptz not null default now(),
  locked_at timestamptz,
  locked_by text,
  idempotency_key text unique,
  payload jsonb not null default '{}'::jsonb,
  last_error jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint publishing_jobs_attempts_check check (attempts >= 0),
  constraint publishing_jobs_max_attempts_check check (max_attempts > 0)
);

create trigger publishing_jobs_set_updated_at
  before update on public.publishing_jobs
  for each row execute function public.set_updated_at();

create index publishing_jobs_status_next_run_idx
  on public.publishing_jobs (status, next_run_at);
create index publishing_jobs_workspace_status_idx
  on public.publishing_jobs (workspace_id, status);
create index publishing_jobs_post_id_idx
  on public.publishing_jobs (post_id);

alter table public.publishing_jobs enable row level security;
revoke all on public.publishing_jobs from public, anon, authenticated;
grant all on public.publishing_jobs to service_role;

-- ---------------------------------------------------------------------------
-- 10. Idempotent provider webhook receipts
-- ---------------------------------------------------------------------------

create table public.provider_webhook_receipts (
  provider_code text not null
    references public.social_providers (code) on update cascade,
  event_id text not null,
  event_type text,
  workspace_id uuid references public.workspaces (id) on delete cascade,
  connection_id uuid references public.social_connections (id) on delete set null,
  received_at timestamptz not null default now(),
  payload_hash text,
  metadata jsonb not null default '{}'::jsonb,
  primary key (provider_code, event_id),
  constraint provider_webhook_receipts_event_id_check
    check (char_length(event_id) between 1 and 255)
);

comment on table public.provider_webhook_receipts is
  'Receipt metadata only. PK (provider_code, event_id) makes delivery deduplication idempotent.';

create index provider_webhook_receipts_workspace_received_idx
  on public.provider_webhook_receipts (workspace_id, received_at desc);
create index provider_webhook_receipts_connection_idx
  on public.provider_webhook_receipts (connection_id);
create index provider_webhook_receipts_event_type_idx
  on public.provider_webhook_receipts (event_type);

alter table public.provider_webhook_receipts enable row level security;
revoke all on public.provider_webhook_receipts from public, anon, authenticated;
grant all on public.provider_webhook_receipts to service_role;

-- ---------------------------------------------------------------------------
-- 11. Normalized publishing history
-- ---------------------------------------------------------------------------

create table public.social_post_events (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  post_id uuid not null
    references public.social_posts (id) on delete cascade,
  event_type text not null,
  provider_code text
    references public.social_providers (code) on update cascade,
  payload jsonb not null default '{}'::jsonb,
  occurred_at timestamptz not null default now(),
  created_at timestamptz not null default now(),
  constraint social_post_events_event_type_check
    check (char_length(event_type) between 1 and 120)
);

create index social_post_events_post_occurred_idx
  on public.social_post_events (post_id, occurred_at desc);
create index social_post_events_workspace_event_idx
  on public.social_post_events (workspace_id, event_type, occurred_at desc);

alter table public.social_post_events enable row level security;
revoke all on public.social_post_events from public, anon, authenticated;
grant select on public.social_post_events to authenticated;
grant all on public.social_post_events to service_role;

create policy social_post_events_select_members on public.social_post_events
  for select to authenticated
  using (public.is_workspace_member(social_post_events.workspace_id));

-- ---------------------------------------------------------------------------
-- 12. Provider-independent inbox / comments foundation
-- ---------------------------------------------------------------------------

create table public.inbox_conversations (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  external_conversation_id text not null,
  platform text not null,
  connection_id uuid
    references public.social_connections (id) on delete set null,
  social_account_id uuid
    references public.social_accounts (id) on delete set null,
  subject text,
  participants jsonb not null default '[]'::jsonb,
  status text not null default 'open'
    constraint inbox_conversations_status_check
      check (status in ('open', 'closed', 'archived', 'spam')),
  last_message_at timestamptz,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint inbox_conversations_external_key
    unique (workspace_id, provider_code, external_conversation_id),
  constraint inbox_conversations_platform_check
    check (char_length(platform) between 1 and 64)
);

create trigger inbox_conversations_set_updated_at
  before update on public.inbox_conversations
  for each row execute function public.set_updated_at();

create index inbox_conversations_workspace_status_idx
  on public.inbox_conversations (workspace_id, status, last_message_at desc);
create index inbox_conversations_connection_idx
  on public.inbox_conversations (connection_id);
create index inbox_conversations_account_idx
  on public.inbox_conversations (social_account_id);

alter table public.inbox_conversations enable row level security;
revoke all on public.inbox_conversations from public, anon, authenticated;
grant select on public.inbox_conversations to authenticated;
grant all on public.inbox_conversations to service_role;

create policy inbox_conversations_select_members on public.inbox_conversations
  for select to authenticated
  using (public.is_workspace_member(inbox_conversations.workspace_id));

create table public.inbox_messages (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  conversation_id uuid not null
    references public.inbox_conversations (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  external_message_id text,
  direction text not null
    constraint inbox_messages_direction_check
      check (direction in ('inbound', 'outbound')),
  body text,
  participants jsonb not null default '[]'::jsonb,
  sent_at timestamptz,
  status text not null default 'received'
    constraint inbox_messages_status_check
      check (status in ('draft', 'queued', 'sent', 'received', 'failed')),
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint inbox_messages_external_key
    unique (workspace_id, provider_code, external_message_id)
);

comment on table public.inbox_messages is
  'Works for DMs and comments alike: provider/platform specific shape lives in metadata.';

create trigger inbox_messages_set_updated_at
  before update on public.inbox_messages
  for each row execute function public.set_updated_at();

create index inbox_messages_conversation_sent_idx
  on public.inbox_messages (conversation_id, sent_at desc);
create index inbox_messages_workspace_direction_sent_idx
  on public.inbox_messages (workspace_id, direction, sent_at desc);
create index inbox_messages_conversation_id_idx
  on public.inbox_messages (conversation_id);

alter table public.inbox_messages enable row level security;
revoke all on public.inbox_messages from public, anon, authenticated;
grant select on public.inbox_messages to authenticated;
grant all on public.inbox_messages to service_role;

create policy inbox_messages_select_members on public.inbox_messages
  for select to authenticated
  using (public.is_workspace_member(inbox_messages.workspace_id));

-- ---------------------------------------------------------------------------
-- 13. Provider-independent advertising foundation
-- ---------------------------------------------------------------------------

create table public.ad_campaigns (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  connection_id uuid
    references public.social_connections (id) on delete set null,
  external_campaign_id text not null,
  platform text,
  name text,
  status text not null default 'draft'
    constraint ad_campaigns_status_check
      check (status in ('draft', 'active', 'paused', 'completed', 'archived')),
  objective text,
  currency text
    constraint ad_campaigns_currency_check
      check (currency is null or char_length(currency) = 3),
  budget_amount numeric(16, 2),
  spend numeric(16, 2) not null default 0,
  starts_at timestamptz,
  ends_at timestamptz,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint ad_campaigns_external_key
    unique (workspace_id, provider_code, external_campaign_id),
  constraint ad_campaigns_spend_check check (spend >= 0),
  constraint ad_campaigns_budget_check check (budget_amount is null or budget_amount >= 0)
);

create trigger ad_campaigns_set_updated_at
  before update on public.ad_campaigns
  for each row execute function public.set_updated_at();

create index ad_campaigns_workspace_status_idx
  on public.ad_campaigns (workspace_id, status);
create index ad_campaigns_connection_idx
  on public.ad_campaigns (connection_id);

alter table public.ad_campaigns enable row level security;
revoke all on public.ad_campaigns from public, anon, authenticated;
grant select on public.ad_campaigns to authenticated;
grant all on public.ad_campaigns to service_role;

create policy ad_campaigns_select_members on public.ad_campaigns
  for select to authenticated
  using (public.is_workspace_member(ad_campaigns.workspace_id));

create table public.ad_campaign_metrics (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  campaign_id uuid not null
    references public.ad_campaigns (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  external_campaign_id text,
  currency text
    constraint ad_campaign_metrics_currency_check
      check (currency is null or char_length(currency) = 3),
  spend numeric(16, 2) not null default 0,
  impressions bigint,
  clicks bigint,
  conversions bigint,
  metrics jsonb not null default '{}'::jsonb,
  snapshot_at timestamptz not null default now(),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint ad_campaign_metrics_spend_check check (spend >= 0),
  constraint ad_campaign_metrics_impressions_check check (impressions is null or impressions >= 0),
  constraint ad_campaign_metrics_clicks_check check (clicks is null or clicks >= 0),
  constraint ad_campaign_metrics_conversions_check check (conversions is null or conversions >= 0)
);

create trigger ad_campaign_metrics_set_updated_at
  before update on public.ad_campaign_metrics
  for each row execute function public.set_updated_at();

create index ad_campaign_metrics_campaign_snapshot_idx
  on public.ad_campaign_metrics (campaign_id, snapshot_at desc);
create index ad_campaign_metrics_workspace_snapshot_idx
  on public.ad_campaign_metrics (workspace_id, snapshot_at desc);

alter table public.ad_campaign_metrics enable row level security;
revoke all on public.ad_campaign_metrics from public, anon, authenticated;
grant select on public.ad_campaign_metrics to authenticated;
grant all on public.ad_campaign_metrics to service_role;

create policy ad_campaign_metrics_select_members on public.ad_campaign_metrics
  for select to authenticated
  using (public.is_workspace_member(ad_campaign_metrics.workspace_id));

-- ---------------------------------------------------------------------------
-- 14. Pure provider error normalization helper (no secrets, no I/O)
-- ---------------------------------------------------------------------------

create or replace function public.normalize_provider_error(
  p_provider text,
  p_payload jsonb
)
returns jsonb
language plpgsql
immutable
set search_path = ''
as $$
declare
  v_root jsonb := p_payload;
  v_code text;
  v_message text;
  v_retryable boolean := false;
  v_retry_after integer;
  v_status integer;
  v_flag text;
  v_hint text;
begin
  -- Unwrap a common {"error": {...}} envelope.
  if jsonb_typeof(v_root) = 'object'
     and jsonb_typeof(v_root -> 'error') = 'object' then
    v_root := v_root -> 'error';
  end if;

  if jsonb_typeof(v_root) = 'string' then
    v_message := nullif(btrim(v_root #>> '{}'), '');
  elsif jsonb_typeof(v_root) = 'object' then
    v_code := coalesce(
      nullif(btrim(coalesce(
        v_root ->> 'code', v_root ->> 'error_code', v_root ->> 'type', v_root ->> 'name'
      )), ''),
      case when jsonb_typeof(v_root -> 'error') = 'object'
        then nullif(btrim(coalesce(
          v_root #>> '{error,code}', v_root #>> '{error,type}'
        )), '')
      end,
      'provider_error'
    );

    v_message := nullif(btrim(coalesce(
      v_root ->> 'message',
      v_root ->> 'detail',
      v_root ->> 'description',
      v_root ->> 'error_description',
      case when jsonb_typeof(v_root -> 'error') = 'object'
        then v_root #>> '{error,message}'
      end,
      case when jsonb_typeof(v_root -> 'error') = 'string'
        then v_root #>> '{error}'
      end
    )), '');

    -- Explicit provider hint wins; otherwise infer from a few stable signals.
    v_flag := lower(coalesce(
      nullif(btrim(coalesce(v_root ->> 'retryable', v_root ->> 'is_retryable')), ''),
      ''
    ));
    if v_flag in ('true', '1', 'yes') then
      v_retryable := true;
    elsif v_flag in ('false', '0', 'no') then
      v_retryable := false;
    else
      v_hint := lower(coalesce(v_code, ''));
      v_retryable := (
        v_hint like '%rate%limit%'
        or v_hint like '%time%out%'
        or v_hint like '%unavailable%'
        or v_hint like '%temporar%'
        or v_hint like '%conflict%'
      );
    end if;

    v_hint := coalesce(v_root ->> 'status', v_root ->> 'statusCode', '');
    if v_hint ~ '^[0-9]{3}$' then
      v_status := v_hint::integer;
      if v_status = 429 or v_status >= 500 then
        v_retryable := true;
      end if;
    end if;

    v_hint := coalesce(
      v_root ->> 'retry_after_seconds',
      v_root ->> 'retryAfter',
      v_root ->> 'retry_after',
      ''
    );
    if v_hint ~ '^[0-9]+$' then
      v_retry_after := v_hint::integer;
    end if;
  end if;

  return jsonb_build_object(
    'code', coalesce(v_code, 'provider_error'),
    'message', coalesce(v_message, 'Unknown ' || coalesce(p_provider, 'provider') || ' error'),
    'retryable', v_retryable,
    'retry_after_seconds', coalesce(v_retry_after, case when v_retryable then 30 else 0 end)
  );
end;
$$;

comment on function public.normalize_provider_error(text, jsonb) is
  'Pure, secret-free normalization to {code,message,retryable,retry_after_seconds}.';

revoke all on function public.normalize_provider_error(text, jsonb)
  from public, anon, authenticated;
grant execute on function public.normalize_provider_error(text, jsonb)
  to service_role, authenticated;
