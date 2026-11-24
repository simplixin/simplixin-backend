-- Simplixin identity & tenancy: user profiles, organizations, workspaces,
-- memberships, invitations, and the membership helpers used by every later
-- domain migration.
--
-- Depends on 20261117000001_foundation.sql for public.new_id(),
-- public.set_updated_at(), public.jsonb_merge(), public.audit_logs and the
-- private schema. This file does not redefine any of those helpers.
--
-- Tenant model:
--   auth.users 1:1 profiles
--   auth.users N:M organizations  via organization_members
--   organization 1:N workspaces
--   auth.users N:M workspaces    via workspace_members
--
-- Ownership is represented by role = 'owner' in the membership tables, never
-- by a client-supplied claim. Every SECURITY DEFINER function uses an empty
-- search_path and fully qualified names, and reads only membership/config
-- tables. No secrets and no storage buckets are introduced here.


-- ---------------------------------------------------------------------------
-- 1. profiles (one row per Supabase auth user; not workspace-scoped)
-- ---------------------------------------------------------------------------

create table if not exists public.profiles (
  id uuid primary key references auth.users (id) on delete cascade,
  display_name text,
  avatar_object_key text,
  locale text not null default 'en',
  timezone text not null default 'UTC',
  theme text,
  time_format text,
  week_starts_on text,
  default_post_action text,
  persona text,
  goals jsonb not null default '{}'::jsonb,
  referral_source text,
  previous_software text,
  attribution jsonb not null default '{}'::jsonb,
  onboarding_completed_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint profiles_display_name_check check (char_length(display_name) between 1 and 150),
  constraint profiles_avatar_object_key_check check (char_length(avatar_object_key) between 1 and 1024),
  constraint profiles_locale_check check (
    char_length(locale) between 2 and 35 and locale ~ '^[A-Za-z][A-Za-z0-9_-]*$'
  ),
  constraint profiles_timezone_check check (char_length(timezone) between 1 and 100),
  constraint profiles_theme_check check (theme in ('light', 'dark', 'system')),
  constraint profiles_time_format_check check (time_format in ('12h', '24h')),
  constraint profiles_week_starts_on_check check (week_starts_on in ('sunday', 'monday', 'saturday')),
  constraint profiles_default_post_action_check check (
    default_post_action in ('publish', 'draft', 'schedule', 'review')
  ),
  constraint profiles_persona_check check (char_length(persona) between 1 and 80),
  constraint profiles_referral_source_check check (char_length(referral_source) between 1 and 120),
  constraint profiles_previous_software_check check (char_length(previous_software) between 1 and 120)
);

drop trigger if exists profiles_set_updated_at on public.profiles;
create trigger profiles_set_updated_at
  before update on public.profiles
  for each row execute function public.set_updated_at();


-- ---------------------------------------------------------------------------
-- 2. organizations (tenant root; plan_id is intentionally not an FK yet)
-- ---------------------------------------------------------------------------

create table if not exists public.organizations (
  id uuid primary key default public.new_id(),
  owner_id uuid not null references auth.users (id) on delete cascade,
  name text not null,
  slug text not null,
  plan_id uuid,
  stripe_customer_ref text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint organizations_name_check check (char_length(name) between 1 and 200),
  constraint organizations_slug_check check (
    char_length(slug) between 1 and 100 and slug ~ '^[a-z0-9][a-z0-9_-]*$'
  ),
  constraint organizations_stripe_customer_ref_check check (
    char_length(stripe_customer_ref) between 1 and 255
  ),
  constraint organizations_slug_ukey unique (slug)
);

create index if not exists organizations_owner_idx
  on public.organizations (owner_id);

drop trigger if exists organizations_set_updated_at on public.organizations;
create trigger organizations_set_updated_at
  before update on public.organizations
  for each row execute function public.set_updated_at();


-- ---------------------------------------------------------------------------
-- 3. organization_members
-- ---------------------------------------------------------------------------

create table if not exists public.organization_members (
  organization_id uuid not null references public.organizations (id) on delete cascade,
  user_id uuid not null references auth.users (id) on delete cascade,
  role text not null default 'member',
  status text not null default 'active',
  invited_by uuid references auth.users (id) on delete set null,
  joined_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (organization_id, user_id),
  constraint organization_members_role_check check (
    role in ('owner', 'admin', 'member', 'restricted')
  ),
  constraint organization_members_status_check check (
    status in ('active', 'invited', 'suspended')
  )
);

create index if not exists organization_members_user_idx
  on public.organization_members (user_id);
create index if not exists organization_members_org_role_idx
  on public.organization_members (organization_id, role);

drop trigger if exists organization_members_set_updated_at on public.organization_members;
create trigger organization_members_set_updated_at
  before update on public.organization_members
  for each row execute function public.set_updated_at();


-- ---------------------------------------------------------------------------
-- 4. workspaces
-- ---------------------------------------------------------------------------

create table if not exists public.workspaces (
  id uuid primary key default public.new_id(),
  organization_id uuid not null references public.organizations (id) on delete cascade,
  name text not null,
  slug text not null,
  timezone text not null default 'UTC',
  settings jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint workspaces_name_check check (char_length(name) between 1 and 120),
  constraint workspaces_slug_check check (
    char_length(slug) between 1 and 100 and slug ~ '^[a-z0-9][a-z0-9_-]*$'
  ),
  constraint workspaces_timezone_check check (char_length(timezone) between 1 and 100),
  constraint workspaces_organization_slug_ukey unique (organization_id, slug),
  -- Supports the composite FK on invitations, which guarantees an invitation
  -- can never pair a workspace with an organization that does not own it.
  constraint workspaces_organization_id_ukey unique (organization_id, id)
);

create index if not exists workspaces_organization_idx
  on public.workspaces (organization_id);

drop trigger if exists workspaces_set_updated_at on public.workspaces;
create trigger workspaces_set_updated_at
  before update on public.workspaces
  for each row execute function public.set_updated_at();


-- ---------------------------------------------------------------------------
-- 5. workspace_members
-- ---------------------------------------------------------------------------

create table if not exists public.workspace_members (
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  user_id uuid not null references auth.users (id) on delete cascade,
  role text not null default 'member',
  requires_approval boolean not null default false,
  status text not null default 'active',
  invited_by uuid references auth.users (id) on delete set null,
  joined_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (workspace_id, user_id),
  constraint workspace_members_role_check check (
    role in ('owner', 'admin', 'member', 'restricted')
  ),
  constraint workspace_members_status_check check (
    status in ('active', 'invited', 'suspended')
  )
);

create index if not exists workspace_members_user_idx
  on public.workspace_members (user_id);
create index if not exists workspace_members_workspace_role_idx
  on public.workspace_members (workspace_id, role);

drop trigger if exists workspace_members_set_updated_at on public.workspace_members;
create trigger workspace_members_set_updated_at
  before update on public.workspace_members
  for each row execute function public.set_updated_at();


-- ---------------------------------------------------------------------------
-- 6. invitations
--    token_hash stores a one-way hash (e.g. lowercase hex SHA-256). The raw
--    token is only ever emailed to the invitee and is never stored.
-- ---------------------------------------------------------------------------

create table if not exists public.invitations (
  id uuid primary key default public.new_id(),
  organization_id uuid not null references public.organizations (id) on delete cascade,
  workspace_id uuid,
  email text not null,
  role text not null,
  requires_approval boolean not null default false,
  invited_by uuid references auth.users (id) on delete set null,
  token_hash text not null,
  expires_at timestamptz not null,
  accepted_at timestamptz,
  declined_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint invitations_email_check check (
    char_length(email) between 3 and 320 and email ~ '^[^@[:space:]]+@[^@[:space:]]+\.[^@[:space:]]+$'
  ),
  constraint invitations_role_check check (
    role in ('owner', 'admin', 'member', 'restricted')
  ),
  constraint invitations_token_hash_check check (
    char_length(token_hash) between 32 and 128 and token_hash ~ '^[0-9a-f]+$'
  ),
  constraint invitations_expires_after_created_check check (expires_at > created_at),
  constraint invitations_token_hash_ukey unique (token_hash),
  -- A workspace invitation must belong to the same organization.
  constraint invitations_workspace_organization_fkey
    foreign key (organization_id, workspace_id)
    references public.workspaces (organization_id, id)
    on delete cascade
);

create index if not exists invitations_organization_idx
  on public.invitations (organization_id);
create index if not exists invitations_workspace_idx
  on public.invitations (workspace_id);
create unique index if not exists invitations_organization_email_open_ukey
  on public.invitations (organization_id, lower(email))
  where accepted_at is null;

drop trigger if exists invitations_set_updated_at on public.invitations;
create trigger invitations_set_updated_at
  before update on public.invitations
  for each row execute function public.set_updated_at();


-- ---------------------------------------------------------------------------
-- 7. role_permissions (global reference/config data; not tenant-scoped)
-- ---------------------------------------------------------------------------

create table if not exists public.role_permissions (
  role text not null,
  permission text not null,
  description text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (role, permission),
  constraint role_permissions_role_check check (
    role in ('owner', 'admin', 'member', 'restricted')
  ),
  constraint role_permissions_permission_check check (
    permission in (
      'workspace:read', 'workspace:write', 'posts:publish', 'posts:approve',
      'team:manage', 'billing:manage', 'mcp:use', 'ai:use',
      'analytics:read', 'inbox:read'
    )
  ),
  constraint role_permissions_description_check check (char_length(description) between 1 and 255)
);

drop trigger if exists role_permissions_set_updated_at on public.role_permissions;
create trigger role_permissions_set_updated_at
  before update on public.role_permissions
  for each row execute function public.set_updated_at();

insert into public.role_permissions (role, permission, description) values
  ('owner',  'workspace:read',   'View workspace data'),
  ('owner',  'workspace:write',  'Edit workspace settings'),
  ('owner',  'posts:publish',    'Publish posts'),
  ('owner',  'posts:approve',    'Approve posts'),
  ('owner',  'team:manage',      'Manage members and invitations'),
  ('owner',  'billing:manage',   'Manage billing and subscription'),
  ('owner',  'mcp:use',          'Use MCP integrations'),
  ('owner',  'ai:use',           'Use AI features'),
  ('owner',  'analytics:read',   'View analytics'),
  ('owner',  'inbox:read',       'View the inbox'),
  ('admin',  'workspace:read',   'View workspace data'),
  ('admin',  'workspace:write',  'Edit workspace settings'),
  ('admin',  'posts:publish',    'Publish posts'),
  ('admin',  'posts:approve',    'Approve posts'),
  ('admin',  'team:manage',      'Manage members and invitations'),
  ('admin',  'mcp:use',          'Use MCP integrations'),
  ('admin',  'ai:use',           'Use AI features'),
  ('admin',  'analytics:read',   'View analytics'),
  ('admin',  'inbox:read',       'View the inbox'),
  ('member', 'workspace:read',   'View workspace data'),
  ('member', 'workspace:write',  'Edit workspace content'),
  ('member', 'posts:publish',    'Publish posts'),
  ('member', 'posts:approve',    'Approve posts'),
  ('member', 'ai:use',           'Use AI features'),
  ('member', 'analytics:read',   'View analytics'),
  ('member', 'inbox:read',       'View the inbox'),
  ('restricted', 'workspace:read', 'View workspace data'),
  ('restricted', 'inbox:read',     'View the inbox')
on conflict (role, permission) do nothing;


-- ---------------------------------------------------------------------------
-- Membership bootstrapping triggers
--
-- These keep the membership tables authoritative without relying on the
-- client to write them. They are SECURITY DEFINER so that the newly inserted
-- row is not blocked by the membership table's own RLS policies (which would
-- otherwise be self-referential). Each is narrowly scoped to one membership
-- insert and uses an empty search_path with fully qualified names.
-- ---------------------------------------------------------------------------

create or replace function public.add_organization_owner_membership()
returns trigger
language plpgsql
security definer
set search_path = ''
as $$
begin
  insert into public.organization_members (organization_id, user_id, role, status, joined_at)
  values (new.id, new.owner_id, 'owner', 'active', now())
  on conflict (organization_id, user_id) do nothing;
  return new;
end;
$$;

comment on function public.add_organization_owner_membership() is
  'Bootstrap the owner''s organization_members row when an organization is created.';

revoke all on function public.add_organization_owner_membership() from public, anon, authenticated;
grant execute on function public.add_organization_owner_membership() to service_role;

drop trigger if exists organizations_add_owner_membership on public.organizations;
create trigger organizations_add_owner_membership
  after insert on public.organizations
  for each row execute function public.add_organization_owner_membership();


create or replace function public.add_workspace_owner_membership()
returns trigger
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_user uuid := (select public.app_current_user_id());
begin
  -- Service-role inserts may have no JWT user; skip rather than fail.
  if v_user is null then
    return new;
  end if;

  insert into public.workspace_members (workspace_id, user_id, role, status, joined_at)
  values (new.id, v_user, 'owner', 'active', now())
  on conflict (workspace_id, user_id) do nothing;
  return new;
end;
$$;

comment on function public.add_workspace_owner_membership() is
  'Bootstrap the creator''s workspace_members (owner) row when a workspace is created.';

revoke all on function public.add_workspace_owner_membership() from public, anon, authenticated;
grant execute on function public.add_workspace_owner_membership() to service_role;

drop trigger if exists workspaces_add_owner_membership on public.workspaces;
create trigger workspaces_add_owner_membership
  after insert on public.workspaces
  for each row execute function public.add_workspace_owner_membership();


-- ---------------------------------------------------------------------------
-- 8. Membership helper functions
--    SECURITY DEFINER + empty search_path. They read only membership and
--    permission tables and take the tenant id as their only trust boundary.
-- ---------------------------------------------------------------------------

create or replace function public.is_org_member(p_org uuid)
returns boolean
language sql
stable
security definer
set search_path = ''
as $$
  select exists (
    select 1
    from public.organization_members om
    where om.organization_id = p_org
      and om.user_id = (select public.app_current_user_id())
      and om.status = 'active'
  );
$$;

create or replace function public.is_org_admin(p_org uuid)
returns boolean
language sql
stable
security definer
set search_path = ''
as $$
  select exists (
    select 1
    from public.organization_members om
    where om.organization_id = p_org
      and om.user_id = (select public.app_current_user_id())
      and om.role in ('owner', 'admin')
      and om.status = 'active'
  );
$$;

create or replace function public.is_workspace_member(p_ws uuid)
returns boolean
language sql
stable
security definer
set search_path = ''
as $$
  select exists (
    select 1
    from public.workspace_members wm
    where wm.workspace_id = p_ws
      and wm.user_id = (select public.app_current_user_id())
      and wm.status = 'active'
  );
$$;

create or replace function public.is_workspace_admin(p_ws uuid)
returns boolean
language sql
stable
security definer
set search_path = ''
as $$
  select exists (
    select 1
    from public.workspace_members wm
    where wm.workspace_id = p_ws
      and wm.user_id = (select public.app_current_user_id())
      and wm.role in ('owner', 'admin')
      and wm.status = 'active'
  );
$$;

create or replace function public.has_workspace_permission(p_ws uuid, p_permission text)
returns boolean
language sql
stable
security definer
set search_path = ''
as $$
  select exists (
    select 1
    from public.workspace_members wm
    join public.role_permissions rp on rp.role = wm.role
    where wm.workspace_id = p_ws
      and wm.user_id = (select public.app_current_user_id())
      and wm.status = 'active'
      and rp.permission = p_permission
  );
$$;

-- Resolves a workspace's organization without going through workspaces RLS.
-- Used by workspace_members policies to avoid a circular policy dependency
-- (workspaces SELECT -> workspace_members SELECT -> workspaces SELECT).
create or replace function public.workspace_org_id(p_ws uuid)
returns uuid
language sql
stable
security definer
set search_path = ''
as $$
  select w.organization_id
  from public.workspaces w
  where w.id = p_ws;
$$;

-- Used by the profiles SELECT policy: membership rows of other users are not
-- visible to a regular member under workspace_members RLS, so this narrowly
-- scoped definer check is needed to let teammates read basic profile data.
create or replace function public.shares_workspace_with(p_user uuid)
returns boolean
language sql
stable
security definer
set search_path = ''
as $$
  select exists (
    select 1
    from public.workspace_members self
    join public.workspace_members other
      on other.workspace_id = self.workspace_id
     and other.status = 'active'
    where self.user_id = (select public.app_current_user_id())
      and self.status = 'active'
      and other.user_id = p_user
  );
$$;

comment on function public.workspace_org_id(uuid) is 'Resolve the organization id of a workspace without applying workspaces RLS.';
comment on function public.is_org_member(uuid) is 'True when the caller has an active organization membership.';
comment on function public.is_org_admin(uuid) is 'True when the caller has an active owner/admin organization membership.';
comment on function public.is_workspace_member(uuid) is 'True when the caller has an active workspace membership.';
comment on function public.is_workspace_admin(uuid) is 'True when the caller has an active owner/admin workspace membership.';
comment on function public.has_workspace_permission(uuid, text) is 'True when the caller''s workspace role grants the given permission.';
comment on function public.shares_workspace_with(uuid) is 'True when the caller and the given user share an active workspace membership.';

revoke all on function public.workspace_org_id(uuid) from public, anon, authenticated;
revoke all on function public.is_org_member(uuid) from public, anon, authenticated;
revoke all on function public.is_org_admin(uuid) from public, anon, authenticated;
revoke all on function public.is_workspace_member(uuid) from public, anon, authenticated;
revoke all on function public.is_workspace_admin(uuid) from public, anon, authenticated;
revoke all on function public.has_workspace_permission(uuid, text) from public, anon, authenticated;
revoke all on function public.shares_workspace_with(uuid) from public, anon, authenticated;

grant execute on function public.workspace_org_id(uuid) to authenticated, service_role;
grant execute on function public.is_org_member(uuid) to authenticated, service_role;
grant execute on function public.is_org_admin(uuid) to authenticated, service_role;
grant execute on function public.is_workspace_member(uuid) to authenticated, service_role;
grant execute on function public.is_workspace_admin(uuid) to authenticated, service_role;
grant execute on function public.has_workspace_permission(uuid, text) to authenticated, service_role;
grant execute on function public.shares_workspace_with(uuid) to authenticated, service_role;


-- ---------------------------------------------------------------------------
-- 9. RLS + grants
-- ---------------------------------------------------------------------------

-- profiles: self-service, plus read access to workspace co-members.
alter table public.profiles enable row level security;
revoke all on public.profiles from anon, authenticated;
grant select, insert, update on public.profiles to authenticated;
grant all on public.profiles to service_role;

drop policy if exists "profiles_select_self" on public.profiles;
create policy "profiles_select_self"
  on public.profiles for select to authenticated
  using (id = (select public.app_current_user_id()));

drop policy if exists "profiles_select_workspace_comembers" on public.profiles;
create policy "profiles_select_workspace_comembers"
  on public.profiles for select to authenticated
  using (public.shares_workspace_with(public.profiles.id));

drop policy if exists "profiles_insert_self" on public.profiles;
create policy "profiles_insert_self"
  on public.profiles for insert to authenticated
  with check (id = (select public.app_current_user_id()));

drop policy if exists "profiles_update_self" on public.profiles;
create policy "profiles_update_self"
  on public.profiles for update to authenticated
  using (id = (select public.app_current_user_id()))
  with check (id = (select public.app_current_user_id()));


-- organizations: members read; admins manage; only the owner may create.
alter table public.organizations enable row level security;
revoke all on public.organizations from anon, authenticated;
grant select, insert, update, delete on public.organizations to authenticated;
grant all on public.organizations to service_role;

drop policy if exists "organizations_select_members" on public.organizations;
create policy "organizations_select_members"
  on public.organizations for select to authenticated
  using (
    owner_id = (select public.app_current_user_id())
    or public.is_org_member(id)
  );

drop policy if exists "organizations_insert_owner" on public.organizations;
create policy "organizations_insert_owner"
  on public.organizations for insert to authenticated
  with check (owner_id = (select public.app_current_user_id()));

drop policy if exists "organizations_update_admin" on public.organizations;
create policy "organizations_update_admin"
  on public.organizations for update to authenticated
  using (public.is_org_admin(id) or owner_id = (select public.app_current_user_id()))
  with check (public.is_org_admin(id) or owner_id = (select public.app_current_user_id()));

drop policy if exists "organizations_delete_owner" on public.organizations;
create policy "organizations_delete_owner"
  on public.organizations for delete to authenticated
  using (owner_id = (select public.app_current_user_id()));


-- organization_members: self + admins read; admins manage; self may leave.
alter table public.organization_members enable row level security;
revoke all on public.organization_members from anon, authenticated;
grant select, insert, update, delete on public.organization_members to authenticated;
grant all on public.organization_members to service_role;

drop policy if exists "organization_members_select" on public.organization_members;
create policy "organization_members_select"
  on public.organization_members for select to authenticated
  using (
    user_id = (select public.app_current_user_id())
    or public.is_org_admin(organization_id)
  );

drop policy if exists "organization_members_insert" on public.organization_members;
create policy "organization_members_insert"
  on public.organization_members for insert to authenticated
  with check (
    public.is_org_admin(organization_id)
    or (
      user_id = (select public.app_current_user_id())
      and exists (
        select 1
        from public.organizations o
        where o.id = organization_id
          and o.owner_id = (select public.app_current_user_id())
      )
    )
  );

drop policy if exists "organization_members_update" on public.organization_members;
create policy "organization_members_update"
  on public.organization_members for update to authenticated
  using (public.is_org_admin(organization_id))
  with check (public.is_org_admin(organization_id));

drop policy if exists "organization_members_delete" on public.organization_members;
create policy "organization_members_delete"
  on public.organization_members for delete to authenticated
  using (
    public.is_org_admin(organization_id)
    or (user_id = (select public.app_current_user_id()) and role <> 'owner')
  );


-- workspaces: membership-scoped SELECT; org admins create; workspace/org
-- admins update and delete.
alter table public.workspaces enable row level security;
revoke all on public.workspaces from anon, authenticated;
grant select, insert, update, delete on public.workspaces to authenticated;
grant all on public.workspaces to service_role;

drop policy if exists "workspaces_select_members" on public.workspaces;
create policy "workspaces_select_members"
  on public.workspaces for select to authenticated
  using (
    exists (
      select 1
      from public.workspace_members wm
      where wm.workspace_id = workspaces.id
        and wm.user_id = (select public.app_current_user_id())
        and wm.status = 'active'
    )
    or public.is_org_admin(organization_id)
  );

drop policy if exists "workspaces_insert_org_admin" on public.workspaces;
create policy "workspaces_insert_org_admin"
  on public.workspaces for insert to authenticated
  with check (public.is_org_admin(organization_id));

drop policy if exists "workspaces_update_admin" on public.workspaces;
create policy "workspaces_update_admin"
  on public.workspaces for update to authenticated
  using (public.is_workspace_admin(id) or public.is_org_admin(organization_id))
  with check (public.is_workspace_admin(id) or public.is_org_admin(organization_id));

drop policy if exists "workspaces_delete_admin" on public.workspaces;
create policy "workspaces_delete_admin"
  on public.workspaces for delete to authenticated
  using (public.is_workspace_admin(id) or public.is_org_admin(organization_id));


-- workspace_members: self + admins read; admins manage; self may leave.
alter table public.workspace_members enable row level security;
revoke all on public.workspace_members from anon, authenticated;
grant select, insert, update, delete on public.workspace_members to authenticated;
grant all on public.workspace_members to service_role;

drop policy if exists "workspace_members_select" on public.workspace_members;
create policy "workspace_members_select"
  on public.workspace_members for select to authenticated
  using (
    user_id = (select public.app_current_user_id())
    or public.is_workspace_admin(workspace_id)
    or public.is_org_admin(public.workspace_org_id(workspace_members.workspace_id))
  );

drop policy if exists "workspace_members_insert" on public.workspace_members;
create policy "workspace_members_insert"
  on public.workspace_members for insert to authenticated
  with check (
    public.is_workspace_admin(workspace_id)
    or public.is_org_admin(public.workspace_org_id(workspace_members.workspace_id))
  );

drop policy if exists "workspace_members_update" on public.workspace_members;
create policy "workspace_members_update"
  on public.workspace_members for update to authenticated
  using (
    public.is_workspace_admin(workspace_id)
    or public.is_org_admin(public.workspace_org_id(workspace_members.workspace_id))
  )
  with check (
    public.is_workspace_admin(workspace_id)
    or public.is_org_admin(public.workspace_org_id(workspace_members.workspace_id))
  );

drop policy if exists "workspace_members_delete" on public.workspace_members;
create policy "workspace_members_delete"
  on public.workspace_members for delete to authenticated
  using (
    public.is_workspace_admin(workspace_id)
    or public.is_org_admin(public.workspace_org_id(workspace_members.workspace_id))
    or (user_id = (select public.app_current_user_id()) and role <> 'owner')
  );


-- invitations: org admins only. Invitees use the SECURITY DEFINER RPC below;
-- there is deliberately no anon grant and no token-based table policy.
alter table public.invitations enable row level security;
revoke all on public.invitations from anon, authenticated;
grant select, insert, update, delete on public.invitations to authenticated;
grant all on public.invitations to service_role;

drop policy if exists "invitations_select_admin" on public.invitations;
create policy "invitations_select_admin"
  on public.invitations for select to authenticated
  using (public.is_org_admin(organization_id));

drop policy if exists "invitations_insert_admin" on public.invitations;
create policy "invitations_insert_admin"
  on public.invitations for insert to authenticated
  with check (public.is_org_admin(organization_id));

drop policy if exists "invitations_update_admin" on public.invitations;
create policy "invitations_update_admin"
  on public.invitations for update to authenticated
  using (public.is_org_admin(organization_id))
  with check (public.is_org_admin(organization_id));

drop policy if exists "invitations_delete_admin" on public.invitations;
create policy "invitations_delete_admin"
  on public.invitations for delete to authenticated
  using (public.is_org_admin(organization_id));


-- role_permissions: global read-only config.
alter table public.role_permissions enable row level security;
revoke all on public.role_permissions from anon, authenticated;
grant select on public.role_permissions to authenticated;
grant all on public.role_permissions to service_role;

drop policy if exists "role_permissions_select_all" on public.role_permissions;
create policy "role_permissions_select_all"
  on public.role_permissions for select to authenticated
  using (true);


-- ---------------------------------------------------------------------------
-- 10. audit_logs SELECT policy (foundation deliberately deferred this until
--     the membership tables existed)
-- ---------------------------------------------------------------------------

drop policy if exists "audit_logs_select_admins" on public.audit_logs;
create policy "audit_logs_select_admins"
  on public.audit_logs for select to authenticated
  using (
    exists (
      select 1
      from public.workspace_members wm
      where wm.workspace_id = audit_logs.workspace_id
        and wm.user_id = (select public.app_current_user_id())
        and wm.role in ('owner', 'admin')
        and wm.status = 'active'
    )
    or exists (
      select 1
      from public.organization_members om
      where om.organization_id = audit_logs.organization_id
        and om.user_id = (select public.app_current_user_id())
        and om.role in ('owner', 'admin')
        and om.status = 'active'
    )
  );


-- ---------------------------------------------------------------------------
-- 11. Invitation RPCs
-- ---------------------------------------------------------------------------

-- Safe preview for an invitee. Returns no token material and never exposes
-- the token_hash column to clients. Available before sign-in so the invite
-- page can show the organization/role being offered.
create or replace function public.get_invitation_by_token(p_token_hash text)
returns table (
  id uuid,
  organization_id uuid,
  organization_name text,
  workspace_id uuid,
  workspace_name text,
  email text,
  role text,
  requires_approval boolean,
  expires_at timestamptz,
  accepted_at timestamptz,
  declined_at timestamptz
)
language sql
stable
security definer
set search_path = ''
as $$
  select
    i.id,
    i.organization_id,
    o.name,
    i.workspace_id,
    w.name,
    i.email,
    i.role,
    i.requires_approval,
    i.expires_at,
    i.accepted_at,
    i.declined_at
  from public.invitations i
  join public.organizations o on o.id = i.organization_id
  left join public.workspaces w on w.id = i.workspace_id
  where i.token_hash = p_token_hash
    and i.accepted_at is null
    and i.declined_at is null
    and i.expires_at > now();
$$;

comment on function public.get_invitation_by_token(text) is
  'Return non-secret invitation details for a valid, token-hash-identified invitation.';

revoke all on function public.get_invitation_by_token(text) from public;
grant execute on function public.get_invitation_by_token(text) to anon, authenticated, service_role;


-- Accept an invitation for the authenticated user. Possession of the token
-- hash plus an authenticated session is the authorization. Validates
-- expiry/status, creates or links the profile, inserts membership rows for
-- the organization (and workspace when present), and marks the invitation
-- accepted. Never trusts a client-supplied tenant id.
create or replace function public.accept_invitation(
  p_token_hash text,
  p_display_name text default null
)
returns jsonb
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_user uuid := (select public.app_current_user_id());
  v_inv public.invitations%rowtype;
  v_fallback_name text := nullif(split_part(nullif(current_setting('app.user_email', true), ''), '@', 1), '');
begin
  if v_user is null then
    raise exception 'Authentication is required to accept an invitation'
      using errcode = '42501';
  end if;

  select *
    into v_inv
    from public.invitations i
    where i.token_hash = p_token_hash
    for update;

  if not found then
    raise exception 'Invitation not found'
      using errcode = '22023';
  end if;

  if v_inv.accepted_at is not null
     or v_inv.declined_at is not null
     or v_inv.expires_at <= now() then
    raise exception 'Invitation is expired or is no longer valid'
      using errcode = '22023';
  end if;

  -- Create or link the caller's profile; never let the caller set someone
  -- else's profile id.
  insert into public.profiles (id, display_name)
  values (v_user, coalesce(p_display_name, v_fallback_name, 'Member'))
  on conflict (id) do update
    -- Only an explicitly supplied name may replace an existing one.
    set display_name = coalesce(p_display_name, public.profiles.display_name);

  -- Organization membership: an existing role/status is preserved (only a
  -- pending 'invited' row is activated) so accepting an invite can never
  -- downgrade or silently alter an existing membership.
  insert into public.organization_members
    (organization_id, user_id, role, status, invited_by, joined_at)
  values
    (v_inv.organization_id, v_user, v_inv.role, 'active', v_inv.invited_by, now())
  on conflict (organization_id, user_id) do update
    set status = case
                   when public.organization_members.status = 'invited' then 'active'
                   else public.organization_members.status
                 end,
        joined_at = coalesce(public.organization_members.joined_at, now());

  if v_inv.workspace_id is not null then
    insert into public.workspace_members
      (workspace_id, user_id, role, requires_approval, status, invited_by, joined_at)
    values
      (v_inv.workspace_id, v_user, v_inv.role, v_inv.requires_approval, 'active', v_inv.invited_by, now())
    on conflict (workspace_id, user_id) do update
      set status = case
                     when public.workspace_members.status = 'invited' then 'active'
                     else public.workspace_members.status
                   end,
          joined_at = coalesce(public.workspace_members.joined_at, now());
  end if;

  update public.invitations
     set accepted_at = now()
   where id = v_inv.id;

  return jsonb_build_object(
    'invitation_id', v_inv.id,
    'organization_id', v_inv.organization_id,
    'workspace_id', v_inv.workspace_id,
    'role', v_inv.role
  );
end;
$$;

comment on function public.accept_invitation(text, text) is
  'Accept a valid invitation for the authenticated user and establish memberships.';

revoke all on function public.accept_invitation(text, text) from public, anon;
grant execute on function public.accept_invitation(text, text) to authenticated, service_role;
