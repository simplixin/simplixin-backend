-- Comment-to-DM, comment keyword reply and DM keyword automation.
-- Every row is workspace-scoped so RLS and the Rust tenancy checks agree.

do $$
begin
  create type automation_trigger_type as enum (
    'comment_keyword', 'comment_any', 'dm_keyword'
  );
exception when duplicate_object then null;
end $$;

do $$
begin
  create type automation_logs_status as enum (
    'queued', 'sent', 'skipped_cooldown', 'skipped_no_match',
    'failed_429', 'failed_limit', 'failed_other'
  );
exception when duplicate_object then null;
end $$;

create table if not exists public.automation_rules (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  account_id uuid not null references public.social_accounts (id) on delete cascade,
  brand_id uuid not null references public.brands (id) on delete cascade,

  trigger_type automation_trigger_type not null default 'comment_keyword',
  -- keyword applies to comment_keyword / dm_keyword, null for comment_any
  keyword text,
  match_type text not null default 'contains'
    check (match_type in ('contains', 'exact')),

  reply_dm_text text not null,
  reply_dm_link text,

  cooldown_hours int not null default 24 check (cooldown_hours >= 0),
  priority int not null default 100,
  is_active boolean not null default true,

  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create index if not exists automation_rules_account_active_idx
  on public.automation_rules (account_id, is_active, priority);
create index if not exists automation_rules_workspace_idx
  on public.automation_rules (workspace_id, created_at desc);

create table if not exists public.automation_logs (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  rule_id uuid references public.automation_rules (id) on delete cascade,
  account_id uuid not null references public.social_accounts (id) on delete cascade,

  platform_comment_id text,
  platform_post_id text,
  platform_user_id text not null,
  platform_username text,

  comment_text text not null,
  matched_keyword text,

  status automation_logs_status not null default 'queued',
  error_code text,
  error_message text,
  dm_sent_at timestamptz,

  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

-- Idempotency: the same platform comment is never processed twice.
create unique index if not exists automation_logs_comment_id_key
  on public.automation_logs (platform_comment_id)
  where platform_comment_id is not null;
create index if not exists automation_logs_cooldown_idx
  on public.automation_logs (account_id, platform_user_id, dm_sent_at desc)
  where status = 'sent';
create index if not exists automation_logs_workspace_created_idx
  on public.automation_logs (workspace_id, created_at desc);

create table if not exists public.automation_settings (
  account_id uuid primary key references public.social_accounts (id) on delete cascade,
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  is_enabled boolean not null default true,
  default_cooldown_hours int not null default 24 check (default_cooldown_hours >= 0),
  daily_dm_limit int not null default 1000 check (daily_dm_limit >= 0),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

-- Reuse the foundation trigger function; do not redefine it here.
drop trigger if exists automation_rules_set_updated_at on public.automation_rules;
create trigger automation_rules_set_updated_at
  before update on public.automation_rules
  for each row execute function public.set_updated_at();

drop trigger if exists automation_logs_set_updated_at on public.automation_logs;
create trigger automation_logs_set_updated_at
  before update on public.automation_logs
  for each row execute function public.set_updated_at();

drop trigger if exists automation_settings_set_updated_at on public.automation_settings;
create trigger automation_settings_set_updated_at
  before update on public.automation_settings
  for each row execute function public.set_updated_at();

alter table public.automation_rules enable row level security;
alter table public.automation_logs enable row level security;
alter table public.automation_settings enable row level security;

revoke all on public.automation_rules from public, anon, authenticated;
revoke all on public.automation_logs from public, anon, authenticated;
revoke all on public.automation_settings from public, anon, authenticated;

grant select, insert, update, delete on public.automation_rules to authenticated;
grant select, insert, update, delete on public.automation_logs to authenticated;
grant select, insert, update, delete on public.automation_settings to authenticated;
grant all on public.automation_rules to service_role;
grant all on public.automation_logs to service_role;
grant all on public.automation_settings to service_role;

drop policy if exists automation_rules_all on public.automation_rules;
create policy automation_rules_all on public.automation_rules
  for all to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));

drop policy if exists automation_logs_all on public.automation_logs;
create policy automation_logs_all on public.automation_logs
  for all to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));

drop policy if exists automation_settings_all on public.automation_settings;
create policy automation_settings_all on public.automation_settings
  for all to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
