-- Zernio-first publishing with R2/Cloudflare fallback only on provider 429s.
-- When we ship our own platform integrations, flip store_on_first_request to
-- true for that provider and the same fallback pipeline becomes the primary path.

create table if not exists public.social_provider_settings (
  provider_code text primary key
    references public.social_providers (code) on update cascade on delete cascade,
  store_on_first_request boolean not null default false,
  fallback_on_rate_limit boolean not null default true,
  fallback_store text not null default 'r2' check (fallback_store = 'r2'),
  rate_limit_backoff_seconds integer not null default 300
    check (rate_limit_backoff_seconds between 30 and 86400),
  max_fallback_attempts integer not null default 12
    check (max_fallback_attempts between 1 and 100),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create trigger social_provider_settings_set_updated_at
  before update on public.social_provider_settings
  for each row execute function public.set_updated_at();

alter table public.social_provider_settings enable row level security;
revoke all on public.social_provider_settings from anon, authenticated;
grant select on public.social_provider_settings to authenticated;
grant all on public.social_provider_settings to service_role;

create policy "Authenticated users can read provider settings"
  on public.social_provider_settings for select to authenticated
  using (true);

-- One fallback record per publish attempt that hit a provider rate limit.
create table if not exists public.publish_fallbacks (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null
    references public.workspaces (id) on delete cascade,
  post_id uuid not null
    references public.social_posts (id) on delete cascade,
  provider_code text not null
    references public.social_providers (code) on update cascade,
  object_key text not null,
  bucket text not null default 'simplixin-media-private',
  idempotency_key text not null,
  request_payload jsonb not null default '{}'::jsonb,
  status text not null default 'queued'
    check (status in ('queued','paused','publishing','published','failed','dead_letter')),
  attempts integer not null default 0,
  retry_after_seconds integer,
  next_attempt_at timestamptz not null default now(),
  last_error jsonb,
  published_external_id text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint publish_fallbacks_object_key_unique unique (bucket, object_key)
);

create trigger publish_fallbacks_set_updated_at
  before update on public.publish_fallbacks
  for each row execute function public.set_updated_at();

create index publish_fallbacks_due_idx
  on public.publish_fallbacks (status, next_attempt_at);
create index publish_fallbacks_workspace_idx
  on public.publish_fallbacks (workspace_id, created_at desc);
create index publish_fallbacks_post_idx
  on public.publish_fallbacks (post_id);

alter table public.publish_fallbacks enable row level security;
revoke all on public.publish_fallbacks from anon, authenticated;
grant select on public.publish_fallbacks to authenticated;
grant all on public.publish_fallbacks to service_role;

create policy "Workspace members can read publish fallbacks"
  on public.publish_fallbacks for select to authenticated
  using (public.is_workspace_member(workspace_id));

-- Claim a due fallback for a Cloudflare worker. Returns the claimed row.
create or replace function public.claim_publish_fallback(p_worker text)
returns public.publish_fallbacks
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_row public.publish_fallbacks;
begin
  select * into v_row
  from public.publish_fallbacks
  where status in ('queued', 'paused')
    and next_attempt_at <= now()
  order by next_attempt_at asc
  for update skip locked
  limit 1;

  if v_row.id is null then return null; end if;

  update public.publish_fallbacks
  set status = 'publishing',
      attempts = attempts + 1,
      updated_at = now()
  where id = v_row.id;

  v_row.status := 'publishing';
  v_row.attempts := v_row.attempts + 1;
  return v_row;
end;
$$;

revoke all on function public.claim_publish_fallback(text) from public, anon, authenticated;
grant execute on function public.claim_publish_fallback(text) to service_role;

create or replace function public.list_due_publish_fallbacks(p_limit int default 20)
returns setof public.publish_fallbacks
language sql
security definer
set search_path = ''
as $$
  select * from public.publish_fallbacks
  where status in ('queued', 'paused')
    and next_attempt_at <= now()
  order by next_attempt_at asc
  limit least(greatest(p_limit, 1), 100);
$$;

revoke all on function public.list_due_publish_fallbacks(int) from public, anon, authenticated;
grant execute on function public.list_due_publish_fallbacks(int) to service_role;

insert into public.social_provider_settings (provider_code, store_on_first_request, fallback_on_rate_limit, fallback_store, rate_limit_backoff_seconds, max_fallback_attempts)
values ('zernio', false, true, 'r2', 300, 12)
on conflict (provider_code) do nothing;
