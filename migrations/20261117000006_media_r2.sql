-- Media metadata for Cloudflare R2 object storage.
--
-- This migration stores metadata only: no Supabase Storage buckets and no
-- references to the Supabase Storage schema. Bytes live in R2; Edge Functions
-- hold the R2 credentials and sign short-lived access payloads. Requires 01
-- (foundation) and 02 (identity/tenancy) to run first.

-- ---------------------------------------------------------------------------
-- 1. Registered R2 objects
-- ---------------------------------------------------------------------------

create table public.media_assets (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  storage_provider text not null default 'r2'
    constraint media_assets_storage_provider_check check (storage_provider = 'r2'),
  bucket text not null,
  object_key text not null,
  original_filename text,
  mime_type text,
  size_bytes bigint
    constraint media_assets_size_bytes_check check (size_bytes >= 0),
  checksum text,
  visibility text not null default 'private'
    constraint media_assets_visibility_check
      check (visibility in ('private', 'public')),
  processing_status text not null default 'pending'
    constraint media_assets_processing_status_check
      check (processing_status in ('pending', 'processing', 'ready', 'failed')),
  width integer
    constraint media_assets_width_check check (width >= 0),
  height integer
    constraint media_assets_height_check check (height >= 0),
  duration_ms integer
    constraint media_assets_duration_ms_check check (duration_ms >= 0),
  alt_text text,
  metadata jsonb not null default '{}'::jsonb,
  uploaded_by uuid references auth.users (id) on delete set null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint media_assets_bucket_object_key_key unique (bucket, object_key),
  constraint media_assets_bucket_check check (char_length(bucket) between 1 and 255),
  constraint media_assets_object_key_check
    check (char_length(object_key) between 1 and 1024)
);

comment on table public.media_assets is
  'R2 object metadata. bucket/object_key are validated by register_media_asset against private.storage_bucket_config.';

create trigger media_assets_set_updated_at
  before update on public.media_assets
  for each row execute function public.set_updated_at();

create index media_assets_workspace_created_idx
  on public.media_assets (workspace_id, created_at desc);
create index media_assets_workspace_mime_type_idx
  on public.media_assets (workspace_id, mime_type);
create index media_assets_checksum_idx
  on public.media_assets (checksum);
create index media_assets_workspace_visibility_status_idx
  on public.media_assets (workspace_id, visibility, processing_status);
create index media_assets_uploaded_by_idx
  on public.media_assets (uploaded_by);

alter table public.media_assets enable row level security;
revoke all on public.media_assets from public, anon, authenticated;
grant select on public.media_assets to authenticated;
grant all on public.media_assets to service_role;

create policy media_assets_select_members on public.media_assets
  for select to authenticated
  using (public.is_workspace_member(media_assets.workspace_id));

-- ---------------------------------------------------------------------------
-- 2. Media usage links
-- ---------------------------------------------------------------------------

create table public.media_asset_links (
  media_id uuid not null
    references public.media_assets (id) on delete cascade,
  entity_type text not null
    constraint media_asset_links_entity_type_check
      check (entity_type in (
        'post', 'idea', 'brand', 'knowledge_document', 'generated_asset'
      )),
  entity_id uuid not null,
  role text not null
    constraint media_asset_links_role_check
      check (role in ('primary', 'thumbnail', 'attachment', 'variant')),
  position integer not null default 0
    constraint media_asset_links_position_check check (position >= 0),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (media_id, entity_type, entity_id, role)
);

comment on table public.media_asset_links is
  'No workspace_id column: tenancy is inherited from the parent media_assets row and enforced by RLS.';

create trigger media_asset_links_set_updated_at
  before update on public.media_asset_links
  for each row execute function public.set_updated_at();

create index media_asset_links_entity_idx
  on public.media_asset_links (entity_type, entity_id);
create index media_asset_links_entity_role_idx
  on public.media_asset_links (entity_type, entity_id, role, position);

alter table public.media_asset_links enable row level security;
revoke all on public.media_asset_links from public, anon, authenticated;
grant select on public.media_asset_links to authenticated;
grant all on public.media_asset_links to service_role;

create policy media_asset_links_select_members on public.media_asset_links
  for select to authenticated
  using (
    exists (
      select 1
      from public.media_assets ma
      where ma.id = media_asset_links.media_id
        and public.is_workspace_member(ma.workspace_id)
    )
  );

-- ---------------------------------------------------------------------------
-- 3. Multipart / resumable upload sessions (backend-only)
-- ---------------------------------------------------------------------------

create table private.upload_sessions (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  provider text not null default 'r2'
    constraint upload_sessions_provider_check check (provider = 'r2'),
  bucket text not null,
  object_key text not null,
  upload_id text,
  content_type text,
  size_bytes bigint
    constraint upload_sessions_size_bytes_check check (size_bytes >= 0),
  parts jsonb not null default '[]'::jsonb,
  status text not null default 'pending'
    constraint upload_sessions_status_check
      check (status in ('pending', 'completed', 'aborted', 'expired')),
  checksum text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  expires_at timestamptz not null,
  constraint upload_sessions_bucket_object_key_key unique (bucket, object_key)
);

create trigger upload_sessions_set_updated_at
  before update on private.upload_sessions
  for each row execute function public.set_updated_at();

create index upload_sessions_workspace_status_idx
  on private.upload_sessions (workspace_id, status);
create index upload_sessions_expires_at_idx
  on private.upload_sessions (expires_at);

alter table private.upload_sessions enable row level security;
revoke all on private.upload_sessions from public, anon, authenticated;
grant all on private.upload_sessions to service_role;

-- ---------------------------------------------------------------------------
-- 4. Background media import jobs (backend-only)
-- ---------------------------------------------------------------------------

create table private.media_import_jobs (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  source text not null
    constraint media_import_jobs_source_check
      check (source in ('url', 'unsplash', 'canva', 'google_drive', 'google_photos')),
  source_reference text not null,
  destination_media_id uuid
    references public.media_assets (id) on delete set null,
  status text not null default 'queued'
    constraint media_import_jobs_status_check
      check (status in ('queued', 'running', 'succeeded', 'failed', 'dead_letter')),
  attempts integer not null default 0
    constraint media_import_jobs_attempts_check check (attempts >= 0),
  next_run_at timestamptz not null default now(),
  error jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint media_import_jobs_source_reference_check
    check (char_length(source_reference) between 1 and 2048)
);

create trigger media_import_jobs_set_updated_at
  before update on private.media_import_jobs
  for each row execute function public.set_updated_at();

create index media_import_jobs_status_next_run_idx
  on private.media_import_jobs (status, next_run_at);
create index media_import_jobs_workspace_status_idx
  on private.media_import_jobs (workspace_id, status);
create index media_import_jobs_destination_media_id_idx
  on private.media_import_jobs (destination_media_id);

alter table private.media_import_jobs enable row level security;
revoke all on private.media_import_jobs from public, anon, authenticated;
grant all on private.media_import_jobs to service_role;

-- ---------------------------------------------------------------------------
-- 5. Workspace retention policies
-- ---------------------------------------------------------------------------

create table public.media_retention_policies (
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  entity_type text not null
    constraint media_retention_policies_entity_type_check
      check (entity_type in (
        'post', 'idea', 'brand', 'knowledge_document', 'generated_asset'
      )),
  retention_days integer not null
    constraint media_retention_policies_retention_days_check
      check (retention_days > 0),
  enabled boolean not null default true,
  settings jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (workspace_id, entity_type)
);

create trigger media_retention_policies_set_updated_at
  before update on public.media_retention_policies
  for each row execute function public.set_updated_at();

alter table public.media_retention_policies enable row level security;
revoke all on public.media_retention_policies from public, anon, authenticated;
grant select on public.media_retention_policies to authenticated;
grant all on public.media_retention_policies to service_role;

create policy media_retention_policies_select_members
  on public.media_retention_policies
  for select to authenticated
  using (public.is_workspace_member(media_retention_policies.workspace_id));

-- ---------------------------------------------------------------------------
-- 6. Allow-list of R2 buckets (backend-only)
-- ---------------------------------------------------------------------------

create table private.storage_bucket_config (
  bucket_name text primary key,
  visibility text not null
    constraint storage_bucket_config_visibility_check
      check (visibility in ('private', 'public')),
  is_active boolean not null default true,
  description text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

comment on table private.storage_bucket_config is
  'Fixed allow-list used by register_media_asset. Clients never choose an arbitrary bucket.';

create trigger storage_bucket_config_set_updated_at
  before update on private.storage_bucket_config
  for each row execute function public.set_updated_at();

alter table private.storage_bucket_config enable row level security;
revoke all on private.storage_bucket_config from public, anon, authenticated;
grant all on private.storage_bucket_config to service_role;

insert into private.storage_bucket_config (bucket_name, visibility, is_active, description)
values
  ('simplixin-media-private', 'private', true, 'Default private R2 bucket for workspace media'),
  ('simplixin-media-public', 'public', true, 'Default public R2 bucket for shareable media')
on conflict (bucket_name) do nothing;

-- ---------------------------------------------------------------------------
-- 7. RPC: register an R2 object as a media asset
-- ---------------------------------------------------------------------------

create or replace function public.register_media_asset(
  p_workspace_id uuid,
  p_bucket text,
  p_object_key text,
  p_original_filename text default null,
  p_mime_type text default null,
  p_size_bytes bigint default null,
  p_checksum text default null,
  p_visibility text default 'private',
  p_processing_status text default 'ready',
  p_width integer default null,
  p_height integer default null,
  p_duration_ms integer default null,
  p_alt_text text default null,
  p_metadata jsonb default '{}'::jsonb
)
returns uuid
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_bucket_visibility text;
  v_media_id uuid;
begin
  if (select public.app_current_user_id()) is null then
    raise exception 'Authentication required to register media';
  end if;

  if not public.is_workspace_member(p_workspace_id) then
    raise exception 'Workspace membership required to register media';
  end if;

  if p_bucket is null or btrim(p_bucket) = ''
     or p_object_key is null or btrim(p_object_key) = '' then
    raise exception 'Bucket and object key are required';
  end if;

  -- The client cannot pass an arbitrary bucket: it must be explicitly allowed.
  select sbc.visibility
    into v_bucket_visibility
    from private.storage_bucket_config sbc
    where sbc.bucket_name = p_bucket
      and sbc.is_active;

  if v_bucket_visibility is null then
    raise exception 'Storage bucket is not allowed';
  end if;

  -- A public visibility marker is only meaningful for a public bucket.
  if p_visibility = 'public' and v_bucket_visibility <> 'public' then
    raise exception 'Public visibility requires a public storage bucket';
  end if;

  if p_size_bytes is not null and p_size_bytes < 0 then
    raise exception 'size_bytes must be non-negative';
  end if;

  -- Remaining enum-like values are validated by the table check constraints.
  insert into public.media_assets (
    workspace_id, storage_provider, bucket, object_key, original_filename,
    mime_type, size_bytes, checksum, visibility, processing_status,
    width, height, duration_ms, alt_text, metadata, uploaded_by
  )
  values (
    p_workspace_id, 'r2', p_bucket, p_object_key, p_original_filename,
    p_mime_type, p_size_bytes, p_checksum, p_visibility, p_processing_status,
    p_width, p_height, p_duration_ms, p_alt_text,
    coalesce(p_metadata, '{}'::jsonb), (select public.app_current_user_id())
  )
  returning id into v_media_id;

  return v_media_id;
end;
$$;

comment on function public.register_media_asset(
  uuid, text, text, text, text, bigint, text, text, text,
  integer, integer, integer, text, jsonb
) is
  'Membership-checked media registration with a server-side R2 bucket allow-list.';

revoke all on function public.register_media_asset(
  uuid, text, text, text, text, bigint, text, text, text,
  integer, integer, integer, text, jsonb
) from public, anon, authenticated;
grant execute on function public.register_media_asset(
  uuid, text, text, text, text, bigint, text, text, text,
  integer, integer, integer, text, jsonb
) to authenticated, service_role;

-- ---------------------------------------------------------------------------
-- 8. RPC: build a short-lived download payload for the signing Edge Function
-- ---------------------------------------------------------------------------

create or replace function public.get_media_download_token(p_media_id uuid)
returns jsonb
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_workspace_id uuid;
  v_bucket text;
  v_object_key text;
  v_visibility text;
  v_user_id uuid := (select public.app_current_user_id());
  v_ttl_seconds integer;
  v_requires_signature boolean;
begin
  if v_user_id is null then
    raise exception 'Authentication required to issue a media download token';
  end if;

  select ma.workspace_id, ma.bucket, ma.object_key, ma.visibility
    into v_workspace_id, v_bucket, v_object_key, v_visibility
    from public.media_assets ma
    where ma.id = p_media_id;

  if not found then
    raise exception 'Media asset not found';
  end if;

  if v_visibility = 'private' then
    if not public.is_workspace_member(v_workspace_id) then
      raise exception 'Workspace membership required for private media';
    end if;
    v_ttl_seconds := 300;
    v_requires_signature := true;
  else
    -- Public objects may be downloaded by any authenticated user. The payload
    -- still carries no R2 credentials and is signed only by the Edge Function.
    v_ttl_seconds := 3600;
    v_requires_signature := false;
  end if;

  return jsonb_build_object(
    'version', 1,
    'purpose', 'r2_download',
    'media_id', p_media_id::text,
    'workspace_id', v_workspace_id::text,
    'bucket', v_bucket,
    'object_key', v_object_key,
    'visibility', v_visibility,
    'subject', v_user_id::text,
    'issued_at', now(),
    'expires_at', now() + (v_ttl_seconds * interval '1 second'),
    'ttl_seconds', v_ttl_seconds,
    'requires_signature', v_requires_signature
  );
end;
$$;

-- Deferred FK: brands.logo_media_id is defined in migration 05 before this
-- table exists. Add it now that media_assets is available.
alter table public.brands
  drop constraint if exists brands_logo_media_id_fkey;
alter table public.brands
  add constraint brands_logo_media_id_fkey
  foreign key (logo_media_id) references public.media_assets (id) on delete set null;

comment on function public.get_media_download_token(uuid) is
  'Returns an unsigned payload for an Edge Function to sign with R2 credentials. No secrets are stored or returned here.';

revoke all on function public.get_media_download_token(uuid)
  from public, anon, authenticated;
grant execute on function public.get_media_download_token(uuid) to authenticated;
