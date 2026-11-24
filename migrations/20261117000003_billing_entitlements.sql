-- Simplixin billing & entitlements: payment-provider-independent catalog,
-- subscription records, usage metering and data-driven feature gating.
--
-- A subscription is NOT an entitlement.  `entitlements` is the catalog of
-- gateable capabilities, `entitlement_grants` binds values to a workspace,
-- organization or plan, and `has_entitlement()` resolves precedence:
--   workspace grant > organization grant > plan grant > catalog default.
--
-- Assumptions about the identity/tenancy migration (20261117000002):
--   * public.organizations(id), public.workspaces(id, organization_id)
--   * public.is_org_member(uuid), public.is_org_admin(uuid),
--     public.is_workspace_member(uuid), public.is_workspace_admin(uuid)
--     each take the org / workspace id and test the current public.app_current_user_id().
-- No plan codes, limits or feature names are baked into logic: everything is
-- data in plans / plan_features / entitlements / entitlement_grants.

-- ---------------------------------------------------------------------------
-- Private helpers (no anon/authenticated grants; search_path is always empty)
-- ---------------------------------------------------------------------------

-- True when the call carries the Supabase service_role JWT claim. Trusted
-- backend/Edge Function calls may act without a workspace membership row.
create or replace function private.billing_is_service_role()
returns boolean
language sql
stable
set search_path = ''
as $$
  select coalesce(
    nullif(current_setting('request.jwt.claim.role', true), ''),
    nullif(current_setting('request.jwt.claims', true), '')::jsonb ->> 'role',
    ''
  ) = 'service_role';
$$;

revoke all on function private.billing_is_service_role() from public, anon, authenticated;

-- Gate for every SECURITY DEFINER RPC below: the caller must be a workspace
-- member (resolved from membership, never from a client-supplied role claim)
-- or a trusted service_role caller.
create or replace function private.billing_assert_workspace_access(p_workspace uuid)
returns void
language plpgsql
stable
set search_path = ''
as $$
begin
  if private.billing_is_service_role() then
    return;
  end if;
  if (select public.app_current_user_id()) is null then
    raise exception 'authentication required' using errcode = '42501';
  end if;
  if p_workspace is null or not public.is_workspace_member(p_workspace) then
    raise exception 'not a member of this workspace' using errcode = '42501';
  end if;
end;
$$;

revoke all on function private.billing_assert_workspace_access(uuid) from public, anon, authenticated;

-- Workspaces are nested under organizations; derive the org server-side.
create or replace function private.billing_workspace_organization(p_workspace uuid)
returns uuid
language plpgsql
stable
set search_path = ''
as $$
declare
  v_organization uuid;
begin
  select w.organization_id
    into v_organization
    from public.workspaces w
   where w.id = p_workspace;

  if v_organization is null then
    raise exception 'workspace not found: %', p_workspace using errcode = '22023';
  end if;
  return v_organization;
end;
$$;

revoke all on function private.billing_workspace_organization(uuid) from public, anon, authenticated;

-- The plan that currently grants an organization access.  Data-driven: only
-- lifecycle state is checked here, never a plan name or limit.
create or replace function private.billing_active_subscription_plan(p_organization uuid)
returns uuid
language plpgsql
stable
set search_path = ''
as $$
declare
  v_plan uuid;
begin
  select s.plan_id
    into v_plan
    from public.subscriptions s
   where s.organization_id = p_organization
     and s.status in ('active', 'trialing')
     and s.canceled_at is null
     and (s.current_period_end is null or s.current_period_end > now())
     and (s.cancel_at is null or s.cancel_at > now())
     and (s.trial_ends_at is null or s.status <> 'trialing' or s.trial_ends_at > now())
   order by s.current_period_start desc nulls last, s.created_at desc
   limit 1;
  return v_plan;
end;
$$;

revoke all on function private.billing_active_subscription_plan(uuid) from public, anon, authenticated;

-- Resolve one entitlement by strict scope precedence. Returns
-- {value, source, grant_source}; `source` in workspace|organization|plan|default.
create or replace function private.billing_resolve_entitlement(
  p_workspace uuid,
  p_organization uuid,
  p_plan uuid,
  p_entitlement uuid
)
returns jsonb
language plpgsql
stable
set search_path = ''
as $$
declare
  v_resolved jsonb;
begin
  select jsonb_build_object(
           'value', g.value,
           'source', 'workspace',
           'grant_source', g.source
         )
    into v_resolved
    from public.entitlement_grants g
   where g.entitlement_id = p_entitlement
     and g.workspace_id = p_workspace
     and (g.expires_at is null or g.expires_at > now())
   order by g.created_at desc, g.id desc
   limit 1;
  if v_resolved is not null then
    return v_resolved;
  end if;

  select jsonb_build_object(
           'value', g.value,
           'source', 'organization',
           'grant_source', g.source
         )
    into v_resolved
    from public.entitlement_grants g
   where g.entitlement_id = p_entitlement
     and g.organization_id = p_organization
     and g.workspace_id is null
     and (g.expires_at is null or g.expires_at > now())
   order by g.created_at desc, g.id desc
   limit 1;
  if v_resolved is not null then
    return v_resolved;
  end if;

  if p_plan is not null then
    select jsonb_build_object(
             'value', g.value,
             'source', 'plan',
             'grant_source', g.source
           )
      into v_resolved
      from public.entitlement_grants g
     where g.entitlement_id = p_entitlement
       and g.plan_id = p_plan
       and g.organization_id is null
       and g.workspace_id is null
       and (g.expires_at is null or g.expires_at > now())
     order by g.created_at desc, g.id desc
     limit 1;
    if v_resolved is not null then
      return v_resolved;
    end if;
  end if;

  return jsonb_build_object(
    'value', null::jsonb,
    'source', 'default',
    'grant_source', null::text
  );
end;
$$;

revoke all on function private.billing_resolve_entitlement(uuid, uuid, uuid, uuid) from public, anon, authenticated;

-- Kind-aware truthiness: boolean on/off, limit > 0, tier = non-empty string.
create or replace function private.billing_value_allows(p_kind text, p_value jsonb)
returns boolean
language sql
immutable
set search_path = ''
as $$
  select case
    when p_value is null or jsonb_typeof(p_value) = 'null' then false
    when p_kind = 'boolean' then
      case jsonb_typeof(p_value)
        when 'boolean' then (p_value #>> '{}')::boolean
        when 'number' then (p_value #>> '{}')::numeric <> 0
        when 'string' then lower(p_value #>> '{}') in ('true', '1', 'yes', 'on')
        else false
      end
    when p_kind = 'limit' then
      case jsonb_typeof(p_value)
        when 'number' then (p_value #>> '{}')::numeric > 0
        when 'string' then
          (p_value #>> '{}') ~ '^[0-9]+(\.[0-9]+)?$'
          and (p_value #>> '{}')::numeric > 0
        else false
      end
    when p_kind = 'tier' then
      jsonb_typeof(p_value) = 'string' and (p_value #>> '{}') <> ''
    else true
  end;
$$;

revoke all on function private.billing_value_allows(text, jsonb) from public, anon, authenticated;

-- ---------------------------------------------------------------------------
-- Catalog tables (global, read-only for authenticated users)
-- ---------------------------------------------------------------------------

create table public.plans (
  id uuid primary key default public.new_id(),
  code text not null,
  name text not null,
  description text,
  billing_interval text not null,
  currency text not null default 'USD',
  price_amount numeric not null default 0,
  is_active boolean not null default true,
  sort_order integer not null default 0,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint plans_code_key unique (code),
  constraint plans_billing_interval_check
    check (billing_interval in ('monthly', 'yearly', 'one_time')),
  constraint plans_code_length check (char_length(code) between 1 and 120),
  constraint plans_name_length check (char_length(name) between 1 and 200),
  constraint plans_currency_length check (char_length(currency) between 3 and 10),
  constraint plans_price_check check (price_amount >= 0)
);

create index plans_active_sort_idx on public.plans (is_active, sort_order, code);

create trigger plans_set_updated_at
  before update on public.plans
  for each row execute function public.set_updated_at();

alter table public.plans enable row level security;
revoke all on public.plans from anon, authenticated;
grant select on public.plans to authenticated;
grant all on public.plans to service_role;

create policy "Authenticated users can read plans"
  on public.plans for select to authenticated
  using (true);

comment on table public.plans is 'Billing catalog. Prices/currency are data; no plan names are encoded in application logic.';
comment on column public.plans.metadata is 'Provider-neutral metadata; never store raw payment credentials here.';

-- Data, e.g. connected_account_limit, ai_assistant, ai_growth,
-- autonomous_agents, ai_models, mcp, workflows, analytics, inbox.
create table public.plan_features (
  plan_id uuid not null references public.plans (id) on delete cascade,
  feature_key text not null,
  value jsonb not null default '{}'::jsonb,
  description text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (plan_id, feature_key),
  constraint plan_features_feature_key_length
    check (char_length(feature_key) between 1 and 120)
);

create trigger plan_features_set_updated_at
  before update on public.plan_features
  for each row execute function public.set_updated_at();

alter table public.plan_features enable row level security;
revoke all on public.plan_features from anon, authenticated;
grant select on public.plan_features to authenticated;
grant all on public.plan_features to service_role;

create policy "Authenticated users can read plan features"
  on public.plan_features for select to authenticated
  using (true);

create table public.entitlements (
  id uuid primary key default public.new_id(),
  code text not null,
  name text not null,
  description text,
  kind text not null,
  default_value jsonb not null default 'null'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint entitlements_code_key unique (code),
  constraint entitlements_kind_check check (kind in ('boolean', 'limit', 'tier')),
  constraint entitlements_code_length check (char_length(code) between 1 and 120),
  constraint entitlements_name_length check (char_length(name) between 1 and 200)
);

create trigger entitlements_set_updated_at
  before update on public.entitlements
  for each row execute function public.set_updated_at();

alter table public.entitlements enable row level security;
revoke all on public.entitlements from anon, authenticated;
grant select on public.entitlements to authenticated;
grant all on public.entitlements to service_role;

create policy "Authenticated users can read the entitlement catalog"
  on public.entitlements for select to authenticated
  using (true);

create table public.usage_meters (
  id uuid primary key default public.new_id(),
  code text not null,
  name text not null,
  unit text not null,
  aggregation text not null,
  description text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint usage_meters_code_key unique (code),
  constraint usage_meters_unit_check
    check (unit in ('count', 'tokens', 'requests', 'minutes', 'bytes')),
  constraint usage_meters_aggregation_check
    check (aggregation in ('sum', 'max', 'last')),
  constraint usage_meters_code_length check (char_length(code) between 1 and 120),
  constraint usage_meters_name_length check (char_length(name) between 1 and 200)
);

create trigger usage_meters_set_updated_at
  before update on public.usage_meters
  for each row execute function public.set_updated_at();

alter table public.usage_meters enable row level security;
revoke all on public.usage_meters from anon, authenticated;
grant select on public.usage_meters to authenticated;
grant all on public.usage_meters to service_role;

create policy "Authenticated users can read usage meters"
  on public.usage_meters for select to authenticated
  using (true);

create table public.discounts (
  id uuid primary key default public.new_id(),
  code text not null,
  kind text not null,
  value numeric not null,
  starts_at timestamptz,
  ends_at timestamptz,
  max_redemptions integer,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint discounts_code_key unique (code),
  constraint discounts_kind_check check (kind in ('percent', 'fixed', 'trial_days')),
  constraint discounts_code_length check (char_length(code) between 1 and 120),
  constraint discounts_value_check check (value >= 0),
  constraint discounts_percent_check check (kind <> 'percent' or value <= 100),
  constraint discounts_max_redemptions_check check (max_redemptions is null or max_redemptions >= 0),
  constraint discounts_window_check check (ends_at is null or starts_at is null or ends_at > starts_at)
);

create trigger discounts_set_updated_at
  before update on public.discounts
  for each row execute function public.set_updated_at();

alter table public.discounts enable row level security;
revoke all on public.discounts from anon, authenticated;
grant select on public.discounts to authenticated;
grant all on public.discounts to service_role;

create policy "Authenticated users can read discounts"
  on public.discounts for select to authenticated
  using (true);

-- ---------------------------------------------------------------------------
-- Organization-scoped billing tables
-- ---------------------------------------------------------------------------

create table public.subscriptions (
  id uuid primary key default public.new_id(),
  organization_id uuid not null references public.organizations (id) on delete cascade,
  plan_id uuid not null references public.plans (id) on delete restrict,
  status text not null,
  current_period_start timestamptz,
  current_period_end timestamptz,
  trial_ends_at timestamptz,
  cancel_at timestamptz,
  canceled_at timestamptz,
  external_subscription_ref text,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint subscriptions_status_check
    check (status in ('trialing', 'active', 'past_due', 'canceled', 'expired', 'paused')),
  constraint subscriptions_period_check
    check (current_period_end is null or current_period_start is null
           or current_period_end >= current_period_start),
  constraint subscriptions_external_ref_length
    check (external_subscription_ref is null
           or char_length(external_subscription_ref) between 1 and 255)
);

create index subscriptions_organization_status_idx
  on public.subscriptions (organization_id, status);
create unique index subscriptions_external_ref_key
  on public.subscriptions (external_subscription_ref)
  where external_subscription_ref is not null;

create trigger subscriptions_set_updated_at
  before update on public.subscriptions
  for each row execute function public.set_updated_at();

alter table public.subscriptions enable row level security;
revoke all on public.subscriptions from anon, authenticated;
grant select, insert, update, delete on public.subscriptions to authenticated;
grant all on public.subscriptions to service_role;

create policy "Org members can read subscriptions"
  on public.subscriptions for select to authenticated
  using (public.is_org_member(organization_id));
create policy "Org admins can insert subscriptions"
  on public.subscriptions for insert to authenticated
  with check (public.is_org_admin(organization_id));
create policy "Org admins can update subscriptions"
  on public.subscriptions for update to authenticated
  using (public.is_org_admin(organization_id))
  with check (public.is_org_admin(organization_id));
create policy "Org admins can delete subscriptions"
  on public.subscriptions for delete to authenticated
  using (public.is_org_admin(organization_id));

-- Append-only lifecycle audit (updated_at is present for convention/compat;
-- application code should never mutate these rows).
create table public.subscription_events (
  id uuid primary key default public.new_id(),
  subscription_id uuid not null references public.subscriptions (id) on delete cascade,
  event_type text not null,
  effective_at timestamptz not null default now(),
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint subscription_events_event_type_check
    check (char_length(event_type) between 1 and 120)
);

create index subscription_events_subscription_effective_idx
  on public.subscription_events (subscription_id, effective_at desc);

create trigger subscription_events_set_updated_at
  before update on public.subscription_events
  for each row execute function public.set_updated_at();

alter table public.subscription_events enable row level security;
revoke all on public.subscription_events from anon, authenticated;
grant select, insert, update, delete on public.subscription_events to authenticated;
grant all on public.subscription_events to service_role;

create policy "Org members can read subscription events"
  on public.subscription_events for select to authenticated
  using (
    exists (
      select 1 from public.subscriptions s
      where s.id = subscription_events.subscription_id
        and public.is_org_member(s.organization_id)
    )
  );
create policy "Org admins can insert subscription events"
  on public.subscription_events for insert to authenticated
  with check (
    exists (
      select 1 from public.subscriptions s
      where s.id = subscription_events.subscription_id
        and public.is_org_admin(s.organization_id)
    )
  );
create policy "Org admins can update subscription events"
  on public.subscription_events for update to authenticated
  using (
    exists (
      select 1 from public.subscriptions s
      where s.id = subscription_events.subscription_id
        and public.is_org_admin(s.organization_id)
    )
  )
  with check (
    exists (
      select 1 from public.subscriptions s
      where s.id = subscription_events.subscription_id
        and public.is_org_admin(s.organization_id)
    )
  );
create policy "Org admins can delete subscription events"
  on public.subscription_events for delete to authenticated
  using (
    exists (
      select 1 from public.subscriptions s
      where s.id = subscription_events.subscription_id
        and public.is_org_admin(s.organization_id)
    )
  );

-- Grant scope: at least one of organization / workspace / plan must be set.
-- Precedence (workspace > organization > plan) is enforced in
-- private.billing_resolve_entitlement(), not by application code.
create table public.entitlement_grants (
  id uuid primary key default public.new_id(),
  entitlement_id uuid not null references public.entitlements (id) on delete cascade,
  organization_id uuid references public.organizations (id) on delete cascade,
  workspace_id uuid references public.workspaces (id) on delete cascade,
  plan_id uuid references public.plans (id) on delete cascade,
  value jsonb not null,
  expires_at timestamptz,
  source text not null,
  created_by uuid references auth.users (id) on delete set null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint entitlement_grants_source_check
    check (source in ('plan', 'manual', 'promotion', 'override')),
  constraint entitlement_grants_scope_check
    check (num_nonnulls(organization_id, workspace_id, plan_id) >= 1)
);

create index entitlement_grants_ent_workspace_idx
  on public.entitlement_grants (entitlement_id, workspace_id)
  where workspace_id is not null;
create index entitlement_grants_ent_org_idx
  on public.entitlement_grants (entitlement_id, organization_id)
  where workspace_id is null and organization_id is not null;
create index entitlement_grants_ent_plan_idx
  on public.entitlement_grants (entitlement_id, plan_id)
  where workspace_id is null and organization_id is null and plan_id is not null;
create index entitlement_grants_expires_idx
  on public.entitlement_grants (expires_at)
  where expires_at is not null;

create trigger entitlement_grants_set_updated_at
  before update on public.entitlement_grants
  for each row execute function public.set_updated_at();

alter table public.entitlement_grants enable row level security;
revoke all on public.entitlement_grants from anon, authenticated;
grant select, insert, update, delete on public.entitlement_grants to authenticated;
grant all on public.entitlement_grants to service_role;

create policy "Members can read scoped entitlement grants"
  on public.entitlement_grants for select to authenticated
  using (
    plan_id is not null
    or (workspace_id is not null and public.is_workspace_member(workspace_id))
    or (organization_id is not null and public.is_org_member(organization_id))
  );
create policy "Admins can insert scoped entitlement grants"
  on public.entitlement_grants for insert to authenticated
  with check (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  );
create policy "Admins can update scoped entitlement grants"
  on public.entitlement_grants for update to authenticated
  using (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  )
  with check (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  );
create policy "Admins can delete scoped entitlement grants"
  on public.entitlement_grants for delete to authenticated
  using (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  );

create table public.usage_allowances (
  id uuid primary key default public.new_id(),
  organization_id uuid references public.organizations (id) on delete cascade,
  workspace_id uuid references public.workspaces (id) on delete cascade,
  entitlement_id uuid not null references public.entitlements (id) on delete cascade,
  period_start timestamptz not null,
  period_end timestamptz not null,
  limit_value bigint,
  reset_policy text not null,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint usage_allowances_scope_check
    check (num_nonnulls(organization_id, workspace_id) >= 1),
  constraint usage_allowances_reset_policy_check
    check (reset_policy in ('never', 'daily', 'weekly', 'monthly', 'yearly', 'period')),
  constraint usage_allowances_period_check check (period_end > period_start),
  constraint usage_allowances_limit_check check (limit_value is null or limit_value >= 0)
);

create index usage_allowances_org_period_idx
  on public.usage_allowances (organization_id, period_start);
create index usage_allowances_workspace_period_idx
  on public.usage_allowances (workspace_id, period_start);
create index usage_allowances_entitlement_idx
  on public.usage_allowances (entitlement_id, period_start);

create trigger usage_allowances_set_updated_at
  before update on public.usage_allowances
  for each row execute function public.set_updated_at();

alter table public.usage_allowances enable row level security;
revoke all on public.usage_allowances from anon, authenticated;
grant select, insert, update, delete on public.usage_allowances to authenticated;
grant all on public.usage_allowances to service_role;

create policy "Members can read usage allowances"
  on public.usage_allowances for select to authenticated
  using (
    (workspace_id is not null and public.is_workspace_member(workspace_id))
    or (organization_id is not null and public.is_org_member(organization_id))
  );
create policy "Admins can insert usage allowances"
  on public.usage_allowances for insert to authenticated
  with check (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  );
create policy "Admins can update usage allowances"
  on public.usage_allowances for update to authenticated
  using (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  )
  with check (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  );
create policy "Admins can delete usage allowances"
  on public.usage_allowances for delete to authenticated
  using (
    (workspace_id is not null and public.is_workspace_admin(workspace_id))
    or (organization_id is not null and workspace_id is null
        and public.is_org_admin(organization_id))
  );

create table public.invoices (
  id uuid primary key default public.new_id(),
  organization_id uuid not null references public.organizations (id) on delete cascade,
  subscription_id uuid references public.subscriptions (id) on delete set null,
  number text not null,
  status text not null default 'draft',
  currency text not null,
  subtotal numeric not null default 0,
  total numeric not null default 0,
  issued_at timestamptz,
  due_at timestamptz,
  paid_at timestamptz,
  external_invoice_ref text,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint invoices_number_key unique (number),
  constraint invoices_status_check
    check (status in ('draft', 'open', 'paid', 'void', 'uncollectible')),
  constraint invoices_number_length check (char_length(number) between 1 and 120),
  constraint invoices_currency_length check (char_length(currency) between 3 and 10)
);

create index invoices_organization_status_idx
  on public.invoices (organization_id, status, issued_at desc);
create index invoices_subscription_idx on public.invoices (subscription_id);
create unique index invoices_external_ref_key
  on public.invoices (external_invoice_ref)
  where external_invoice_ref is not null;

create trigger invoices_set_updated_at
  before update on public.invoices
  for each row execute function public.set_updated_at();

alter table public.invoices enable row level security;
revoke all on public.invoices from anon, authenticated;
grant select, insert, update, delete on public.invoices to authenticated;
grant all on public.invoices to service_role;

create policy "Org members can read invoices"
  on public.invoices for select to authenticated
  using (public.is_org_member(organization_id));
create policy "Org admins can insert invoices"
  on public.invoices for insert to authenticated
  with check (public.is_org_admin(organization_id));
create policy "Org admins can update invoices"
  on public.invoices for update to authenticated
  using (public.is_org_admin(organization_id))
  with check (public.is_org_admin(organization_id));
create policy "Org admins can delete invoices"
  on public.invoices for delete to authenticated
  using (public.is_org_admin(organization_id));

create table public.invoice_lines (
  id uuid primary key default public.new_id(),
  invoice_id uuid not null references public.invoices (id) on delete cascade,
  description text not null,
  quantity numeric not null default 1,
  unit_price numeric not null default 0,
  amount numeric not null default 0,
  meter_id uuid references public.usage_meters (id) on delete set null,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint invoice_lines_description_check
    check (char_length(description) between 1 and 500)
);

create index invoice_lines_invoice_idx on public.invoice_lines (invoice_id);

create trigger invoice_lines_set_updated_at
  before update on public.invoice_lines
  for each row execute function public.set_updated_at();

alter table public.invoice_lines enable row level security;
revoke all on public.invoice_lines from anon, authenticated;
grant select, insert, update, delete on public.invoice_lines to authenticated;
grant all on public.invoice_lines to service_role;

create policy "Org members can read invoice lines"
  on public.invoice_lines for select to authenticated
  using (
    exists (
      select 1 from public.invoices i
      where i.id = invoice_lines.invoice_id
        and public.is_org_member(i.organization_id)
    )
  );
create policy "Org admins can insert invoice lines"
  on public.invoice_lines for insert to authenticated
  with check (
    exists (
      select 1 from public.invoices i
      where i.id = invoice_lines.invoice_id
        and public.is_org_admin(i.organization_id)
    )
  );
create policy "Org admins can update invoice lines"
  on public.invoice_lines for update to authenticated
  using (
    exists (
      select 1 from public.invoices i
      where i.id = invoice_lines.invoice_id
        and public.is_org_admin(i.organization_id)
    )
  )
  with check (
    exists (
      select 1 from public.invoices i
      where i.id = invoice_lines.invoice_id
        and public.is_org_admin(i.organization_id)
    )
  );
create policy "Org admins can delete invoice lines"
  on public.invoice_lines for delete to authenticated
  using (
    exists (
      select 1 from public.invoices i
      where i.id = invoice_lines.invoice_id
        and public.is_org_admin(i.organization_id)
    )
  );

create table public.payment_transactions (
  id uuid primary key default public.new_id(),
  organization_id uuid not null references public.organizations (id) on delete cascade,
  invoice_id uuid references public.invoices (id) on delete set null,
  amount numeric not null,
  currency text not null,
  status text not null,
  provider text not null,
  external_reference text,
  occurred_at timestamptz not null default now(),
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint payment_transactions_status_check
    check (status in ('pending', 'succeeded', 'failed', 'refunded')),
  constraint payment_transactions_currency_length
    check (char_length(currency) between 3 and 10),
  constraint payment_transactions_provider_check
    check (char_length(provider) between 1 and 120)
);

create index payment_transactions_org_status_idx
  on public.payment_transactions (organization_id, status, occurred_at desc);
create index payment_transactions_invoice_idx
  on public.payment_transactions (invoice_id);
create index payment_transactions_provider_ref_idx
  on public.payment_transactions (provider, external_reference);

create trigger payment_transactions_set_updated_at
  before update on public.payment_transactions
  for each row execute function public.set_updated_at();

alter table public.payment_transactions enable row level security;
revoke all on public.payment_transactions from anon, authenticated;
grant select, insert, update, delete on public.payment_transactions to authenticated;
grant all on public.payment_transactions to service_role;

create policy "Org members can read payment transactions"
  on public.payment_transactions for select to authenticated
  using (public.is_org_member(organization_id));
create policy "Org admins can insert payment transactions"
  on public.payment_transactions for insert to authenticated
  with check (public.is_org_admin(organization_id));
create policy "Org admins can update payment transactions"
  on public.payment_transactions for update to authenticated
  using (public.is_org_admin(organization_id))
  with check (public.is_org_admin(organization_id));
create policy "Org admins can delete payment transactions"
  on public.payment_transactions for delete to authenticated
  using (public.is_org_admin(organization_id));

-- Backend-only provider credentials / Vault references. Encrypted payload
-- only; no anon or authenticated grants, ever.
create table private.payment_provider_refs (
  id uuid primary key default public.new_id(),
  organization_id uuid not null references public.organizations (id) on delete cascade,
  provider text not null,
  external_customer_ref text,
  external_subscription_ref text,
  external_invoice_ref text,
  external_payment_ref text,
  encrypted_payload bytea,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint payment_provider_refs_org_provider_key unique (organization_id, provider),
  constraint payment_provider_refs_provider_check
    check (char_length(provider) between 1 and 120)
);

create index payment_provider_refs_customer_idx
  on private.payment_provider_refs (provider, external_customer_ref);

create trigger payment_provider_refs_set_updated_at
  before update on private.payment_provider_refs
  for each row execute function public.set_updated_at();

alter table private.payment_provider_refs enable row level security;
revoke all on private.payment_provider_refs from anon, authenticated;
grant all on private.payment_provider_refs to service_role;

comment on table private.payment_provider_refs is
  'Server-only provider identifiers and encrypted payloads / Vault references. Never exposed through PostgREST.';
comment on column private.payment_provider_refs.encrypted_payload is
  'Ciphertext only (e.g. pgsodium/Vault). Do not store raw API keys or tokens.';

create table public.discount_redemptions (
  id uuid primary key default public.new_id(),
  discount_id uuid not null references public.discounts (id) on delete cascade,
  organization_id uuid not null references public.organizations (id) on delete cascade,
  redeemed_at timestamptz not null default now(),
  external_ref text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint discount_redemptions_external_ref_check
    check (external_ref is null or char_length(external_ref) between 1 and 255)
);

create index discount_redemptions_discount_idx
  on public.discount_redemptions (discount_id, redeemed_at desc);
create index discount_redemptions_organization_idx
  on public.discount_redemptions (organization_id, redeemed_at desc);

create trigger discount_redemptions_set_updated_at
  before update on public.discount_redemptions
  for each row execute function public.set_updated_at();

alter table public.discount_redemptions enable row level security;
revoke all on public.discount_redemptions from anon, authenticated;
grant select, insert, update, delete on public.discount_redemptions to authenticated;
grant all on public.discount_redemptions to service_role;

create policy "Org members can read discount redemptions"
  on public.discount_redemptions for select to authenticated
  using (public.is_org_member(organization_id));
create policy "Org admins can insert discount redemptions"
  on public.discount_redemptions for insert to authenticated
  with check (public.is_org_admin(organization_id));
create policy "Org admins can update discount redemptions"
  on public.discount_redemptions for update to authenticated
  using (public.is_org_admin(organization_id))
  with check (public.is_org_admin(organization_id));
create policy "Org admins can delete discount redemptions"
  on public.discount_redemptions for delete to authenticated
  using (public.is_org_admin(organization_id));

create table public.manual_adjustments (
  id uuid primary key default public.new_id(),
  organization_id uuid not null references public.organizations (id) on delete cascade,
  workspace_id uuid references public.workspaces (id) on delete cascade,
  adjustment_type text not null,
  value jsonb not null,
  reason text,
  created_by uuid references auth.users (id) on delete set null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint manual_adjustments_type_check
    check (adjustment_type in ('credit', 'debit', 'entitlement_override'))
);

create index manual_adjustments_organization_idx
  on public.manual_adjustments (organization_id, created_at desc);
create index manual_adjustments_workspace_idx
  on public.manual_adjustments (workspace_id, created_at desc)
  where workspace_id is not null;

create trigger manual_adjustments_set_updated_at
  before update on public.manual_adjustments
  for each row execute function public.set_updated_at();

alter table public.manual_adjustments enable row level security;
revoke all on public.manual_adjustments from anon, authenticated;
grant select, insert, update, delete on public.manual_adjustments to authenticated;
grant all on public.manual_adjustments to service_role;

create policy "Org members can read manual adjustments"
  on public.manual_adjustments for select to authenticated
  using (public.is_org_member(organization_id));
create policy "Org admins can insert manual adjustments"
  on public.manual_adjustments for insert to authenticated
  with check (public.is_org_admin(organization_id));
create policy "Org admins can update manual adjustments"
  on public.manual_adjustments for update to authenticated
  using (public.is_org_admin(organization_id))
  with check (public.is_org_admin(organization_id));
create policy "Org admins can delete manual adjustments"
  on public.manual_adjustments for delete to authenticated
  using (public.is_org_admin(organization_id));

-- ---------------------------------------------------------------------------
-- Workspace-scoped usage tables
-- ---------------------------------------------------------------------------

create table public.usage_records (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  organization_id uuid references public.organizations (id) on delete cascade,
  meter_id uuid not null references public.usage_meters (id) on delete restrict,
  subject text,
  quantity numeric not null,
  occurred_at timestamptz not null default now(),
  idempotency_key text not null,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint usage_records_idempotency_key_key unique (idempotency_key),
  constraint usage_records_idempotency_key_check
    check (char_length(idempotency_key) between 1 and 255),
  constraint usage_records_subject_check
    check (subject is null or char_length(subject) between 1 and 120)
);

create index usage_records_workspace_meter_occurred_idx
  on public.usage_records (workspace_id, meter_id, occurred_at desc);
create index usage_records_organization_idx
  on public.usage_records (organization_id, occurred_at desc);

create trigger usage_records_set_updated_at
  before update on public.usage_records
  for each row execute function public.set_updated_at();

alter table public.usage_records enable row level security;
revoke all on public.usage_records from anon, authenticated;
grant select, insert, update, delete on public.usage_records to authenticated;
grant all on public.usage_records to service_role;

create policy "Workspace members can read usage records"
  on public.usage_records for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy "Workspace admins can insert usage records"
  on public.usage_records for insert to authenticated
  with check (public.is_workspace_admin(workspace_id));
create policy "Workspace admins can update usage records"
  on public.usage_records for update to authenticated
  using (public.is_workspace_admin(workspace_id))
  with check (public.is_workspace_admin(workspace_id));
create policy "Workspace admins can delete usage records"
  on public.usage_records for delete to authenticated
  using (public.is_workspace_admin(workspace_id));

create table public.overage_records (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  meter_id uuid not null references public.usage_meters (id) on delete restrict,
  quantity numeric not null,
  unit_price numeric not null,
  currency text not null,
  period_start timestamptz not null,
  period_end timestamptz not null,
  status text not null default 'pending',
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint overage_records_status_check
    check (status in ('pending', 'billed', 'waived')),
  constraint overage_records_currency_length
    check (char_length(currency) between 3 and 10),
  constraint overage_records_period_check check (period_end > period_start)
);

create index overage_records_workspace_status_idx
  on public.overage_records (workspace_id, status, period_start desc);
create index overage_records_workspace_meter_period_idx
  on public.overage_records (workspace_id, meter_id, period_start);

create trigger overage_records_set_updated_at
  before update on public.overage_records
  for each row execute function public.set_updated_at();

alter table public.overage_records enable row level security;
revoke all on public.overage_records from anon, authenticated;
grant select, insert, update, delete on public.overage_records to authenticated;
grant all on public.overage_records to service_role;

create policy "Workspace members can read overage records"
  on public.overage_records for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy "Workspace admins can insert overage records"
  on public.overage_records for insert to authenticated
  with check (public.is_workspace_admin(workspace_id));
create policy "Workspace admins can update overage records"
  on public.overage_records for update to authenticated
  using (public.is_workspace_admin(workspace_id))
  with check (public.is_workspace_admin(workspace_id));
create policy "Workspace admins can delete overage records"
  on public.overage_records for delete to authenticated
  using (public.is_workspace_admin(workspace_id));

-- ---------------------------------------------------------------------------
-- Public RPCs (SECURITY DEFINER, empty search_path, membership-checked)
-- ---------------------------------------------------------------------------

-- Resolve a single gate. Returns
-- {allowed: boolean, value: jsonb, source: text, reason: text}.
-- A value is allowed only when truthy for its kind AND the organization has
-- an active/trialing subscription, UNLESS the winning grant is an explicit
-- override (source manual / promotion / override).
create or replace function public.has_entitlement(p_workspace uuid, p_code text)
returns jsonb
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_entitlement public.entitlements%rowtype;
  v_organization uuid;
  v_plan uuid;
  v_resolution jsonb;
  v_value jsonb;
  v_source text;
  v_allowed boolean;
  v_reason text;
begin
  perform private.billing_assert_workspace_access(p_workspace);

  select e.* into v_entitlement
    from public.entitlements e
   where e.code = p_code;
  if not found then
    return jsonb_build_object(
      'allowed', false,
      'value', null::jsonb,
      'source', 'none',
      'reason', 'unknown_entitlement'
    );
  end if;

  v_organization := private.billing_workspace_organization(p_workspace);
  v_plan := private.billing_active_subscription_plan(v_organization);
  v_resolution := private.billing_resolve_entitlement(
    p_workspace, v_organization, v_plan, v_entitlement.id
  );

  v_value := coalesce(v_resolution -> 'value', v_entitlement.default_value);
  v_source := coalesce(v_resolution ->> 'source', 'default');
  v_allowed := private.billing_value_allows(v_entitlement.kind, v_value);

  if v_allowed
     and v_plan is null
     and coalesce(v_resolution ->> 'grant_source', '') not in ('manual', 'promotion', 'override') then
    v_allowed := false;
    v_reason := 'no_active_subscription';
  elsif v_allowed then
    v_reason := 'ok';
  else
    v_reason := 'disabled';
  end if;

  return jsonb_build_object(
    'allowed', v_allowed,
    'value', v_value,
    'source', v_source,
    'reason', v_reason
  );
end;
$$;

revoke all on function public.has_entitlement(uuid, text) from public, anon, authenticated;
grant execute on function public.has_entitlement(uuid, text) to authenticated, service_role;

comment on function public.has_entitlement(uuid, text) is
  'Data-driven gate: workspace > organization > plan > default; subscription required unless an explicit override grant wins.';

-- Idempotent usage ingestion. The organization is resolved from the workspace
-- server-side; membership (or service_role) is required.
create or replace function public.record_usage(
  p_workspace uuid,
  p_meter text,
  p_quantity numeric,
  p_idempotency_key text,
  p_metadata jsonb default '{}'::jsonb
)
returns void
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_organization uuid;
  v_meter_id uuid;
  v_subject text;
begin
  perform private.billing_assert_workspace_access(p_workspace);

  if p_meter is null or char_length(p_meter) = 0 then
    raise exception 'meter code is required' using errcode = '22023';
  end if;
  if p_idempotency_key is null or char_length(p_idempotency_key) = 0 then
    raise exception 'idempotency key is required' using errcode = '22023';
  end if;
  if p_quantity is null then
    raise exception 'quantity is required' using errcode = '22023';
  end if;

  select m.id into v_meter_id
    from public.usage_meters m
   where m.code = p_meter;
  if v_meter_id is null then
    raise exception 'unknown usage meter: %', p_meter using errcode = '22023';
  end if;

  v_organization := private.billing_workspace_organization(p_workspace);
  -- Callers may pass subject in metadata; otherwise the meter code is the subject.
  v_subject := coalesce(nullif(p_metadata ->> 'subject', ''), p_meter);

  insert into public.usage_records (
    workspace_id, organization_id, meter_id, subject, quantity,
    occurred_at, idempotency_key, metadata
  )
  values (
    p_workspace, v_organization, v_meter_id, v_subject, p_quantity,
    now(), p_idempotency_key, coalesce(p_metadata, '{}'::jsonb)
  )
  on conflict (idempotency_key) do nothing;
end;
$$;

revoke all on function public.record_usage(uuid, text, numeric, text, jsonb) from public, anon, authenticated;
grant execute on function public.record_usage(uuid, text, numeric, text, jsonb) to authenticated, service_role;

comment on function public.record_usage(uuid, text, numeric, text, jsonb) is
  'Idempotent usage write keyed by p_idempotency_key; org/workspace resolved from membership.';

-- All resolved entitlements for a workspace. Subscription gating is reported
-- by has_entitlement(); this RPC returns the effective value and its source.
create or replace function public.get_entitlements(p_workspace uuid)
returns table (code text, value jsonb, source text)
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_organization uuid;
  v_plan uuid;
begin
  perform private.billing_assert_workspace_access(p_workspace);

  v_organization := private.billing_workspace_organization(p_workspace);
  v_plan := private.billing_active_subscription_plan(v_organization);

  return query
  select e.code,
         coalesce(r.resolution -> 'value', e.default_value) as value,
         coalesce(r.resolution ->> 'source', 'default') as source
    from public.entitlements e
    left join lateral private.billing_resolve_entitlement(
      p_workspace, v_organization, v_plan, e.id
    ) as r(resolution) on true
   order by e.code;
end;
$$;

revoke all on function public.get_entitlements(uuid) from public, anon, authenticated;
grant execute on function public.get_entitlements(uuid) to authenticated, service_role;

comment on function public.get_entitlements(uuid) is
  'Effective entitlement values with source workspace|organization|plan|default, scoped to the caller workspace.';
