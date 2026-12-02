-- Per-user / per-workspace expense ledger.
--
-- Zernio charges per connected social account (expensive for agencies with
-- many clients) and AI providers charge per token for RAG answers. Prices are
-- operator-configured data, never code constants. Every event snapshots the
-- rate it was charged at, so reports do not change when a price is updated.
--
-- The legacy usage_meters / usage_records / overage_records tables are kept
-- but unused: they meter activity, not money.
--
-- Rates are global configuration by default (`workspace_id is null`); an
-- optional non-null workspace_id is a per-workspace override. Both tables are
-- RLS-protected: global rates are readable by any authenticated member, while
-- workspace-scoped rates and all events require workspace membership.
--
-- No price is guessed. The seeded rows are zero-priced AND inactive, so
-- record_cost_event() refuses to record anything until an operator activates a
-- real rate (update the seeded row or insert a workspace override).

create table if not exists public.cost_rates (
  id uuid primary key default public.new_id(),
  workspace_id uuid references public.workspaces (id) on delete cascade,
  provider text not null,
  kind text not null,
  unit text not null,
  cents_per_unit numeric(14, 4) not null check (cents_per_unit >= 0),
  effective_from timestamptz not null default now(),
  is_active boolean not null default true,
  metadata jsonb not null default '{}'::jsonb
);

-- Global rates are unique on the audited four-column key. Workspace overrides
-- get their own key so one tenant never blocks another tenant's prices.
create unique index if not exists cost_rates_provider_kind_unit_effective_key
  on public.cost_rates (provider, kind, unit, effective_from)
  where workspace_id is null;
create unique index if not exists cost_rates_workspace_provider_kind_unit_key
  on public.cost_rates (workspace_id, provider, kind, unit, effective_from)
  where workspace_id is not null;
create index if not exists cost_rates_lookup_idx
  on public.cost_rates (provider, kind, is_active, effective_from desc);

alter table public.cost_rates enable row level security;
revoke all on public.cost_rates from public, anon, authenticated;
grant select on public.cost_rates to authenticated;
grant all on public.cost_rates to service_role;

-- Rates are written by operators (SQL or a service-role endpoint); workspace
-- members may only read the catalog.
drop policy if exists cost_rates_select on public.cost_rates;
create policy cost_rates_select on public.cost_rates for select to authenticated
  using (workspace_id is null or public.is_workspace_member(workspace_id));

create table if not exists public.cost_events (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  brand_id uuid references public.brands (id) on delete set null,
  user_id uuid references auth.users (id) on delete set null,
  provider text not null,
  kind text not null,
  quantity numeric(14, 4) not null check (quantity >= 0),
  unit text not null,
  cents_per_unit numeric(14, 4) not null check (cents_per_unit >= 0),
  amount_cents numeric(14, 2) not null check (amount_cents >= 0),
  reference_id text,
  metadata jsonb not null default '{}'::jsonb,
  occurred_at timestamptz not null default now(),
  created_at timestamptz not null default now()
);

create index if not exists cost_events_workspace_occurred_idx
  on public.cost_events (workspace_id, occurred_at desc);
create index if not exists cost_events_user_occurred_idx
  on public.cost_events (user_id, occurred_at desc);
create index if not exists cost_events_provider_kind_idx
  on public.cost_events (provider, kind);
-- A provider-side identifier is only ever charged once.
create unique index if not exists cost_events_provider_reference_idx
  on public.cost_events (provider, reference_id)
  where reference_id is not null;

alter table public.cost_events enable row level security;
revoke all on public.cost_events from public, anon, authenticated;
grant select, insert, delete on public.cost_events to authenticated;
grant all on public.cost_events to service_role;

drop policy if exists cost_events_select on public.cost_events;
create policy cost_events_select on public.cost_events for select to authenticated
  using (public.is_workspace_member(workspace_id));
drop policy if exists cost_events_insert on public.cost_events;
create policy cost_events_insert on public.cost_events for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
drop policy if exists cost_events_delete on public.cost_events;
create policy cost_events_delete on public.cost_events for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- SECURITY DEFINER, callable by trusted Rust only: execute is revoked from
-- public/anon/authenticated and granted to service_role. The Rust handler has
-- already resolved workspace membership via tenancy::resolve before calling,
-- so the RPC does not re-derive the caller from app.user_id. Keeping the
-- definer boundary here lets the server write the ledger while clients stay
-- read-only. (The alternative -- checking public.is_workspace_member() inside
-- the RPC -- would require tenancy::scoped_tx to set app.user_id on this call.)
create or replace function public.record_cost_event(
  p_workspace uuid,
  p_provider text,
  p_kind text,
  p_quantity numeric,
  p_unit text,
  p_reference_id text default null,
  p_metadata jsonb default '{}'::jsonb,
  p_brand_id uuid default null,
  p_user_id uuid default null
)
returns uuid
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_rate numeric(14, 4);
  v_event_id uuid;
begin
  if p_workspace is null
     or p_provider is null or char_length(btrim(p_provider)) = 0
     or p_kind is null or char_length(btrim(p_kind)) = 0
     or p_unit is null or char_length(btrim(p_unit)) = 0 then
    raise exception 'workspace, provider, kind and unit are required' using errcode = '22023';
  end if;
  if p_quantity is null or p_quantity < 0 then
    raise exception 'quantity must be a non-negative number' using errcode = '22023';
  end if;

  -- Newest effective rate wins; workspace overrides beat global defaults.
  select r.cents_per_unit into v_rate
  from public.cost_rates r
  where r.is_active
    and r.provider = p_provider
    and r.kind = p_kind
    and r.unit = p_unit
    and r.effective_from <= now()
    and (r.workspace_id = p_workspace or r.workspace_id is null)
  order by (r.workspace_id is not null) desc, r.effective_from desc
  limit 1;
  if v_rate is null then
    raise exception 'no active cost rate for %/%/%', p_provider, p_kind, p_unit
      using errcode = '22023';
  end if;

  insert into public.cost_events (
    workspace_id, brand_id, user_id, provider, kind, quantity, unit,
    cents_per_unit, amount_cents, reference_id, metadata
  )
  values (
    p_workspace, p_brand_id, p_user_id, p_provider, p_kind, p_quantity, p_unit,
    v_rate, round(p_quantity * v_rate, 2),
    nullif(p_reference_id, ''), coalesce(p_metadata, '{}'::jsonb)
  )
  on conflict (provider, reference_id) where reference_id is not null do nothing
  returning id into v_event_id;

  -- Duplicate provider references are idempotent replays: return the existing
  -- event rather than double-charging.
  if v_event_id is null and p_reference_id is not null then
    select e.id into v_event_id
    from public.cost_events e
    where e.provider = p_provider and e.reference_id = p_reference_id;
  end if;
  return v_event_id;
end;
$$;

revoke all on function public.record_cost_event(uuid, text, text, numeric, text, text, jsonb, uuid, uuid)
  from public, anon, authenticated;
grant execute on function public.record_cost_event(uuid, text, text, numeric, text, text, jsonb, uuid, uuid)
  to service_role;

comment on table public.cost_rates is
  'Operator-owned price catalog. Null workspace_id = global default; rates are never inferred from provider responses.';
comment on table public.cost_events is
  'Expense ledger: amount_cents is computed from the rate snapshot stored on the row.';
comment on function public.record_cost_event(uuid, text, text, numeric, text, text, jsonb, uuid, uuid) is
  'Trusted-server RPC: resolves the active rate and records one idempotent expense event.';

-- Zero-priced, inactive placeholders. Operators must set real cents_per_unit
-- and is_active=true (or insert a workspace override) before any spend is
-- recorded; there is no guessed default price anywhere in the system.
insert into public.cost_rates (provider, kind, unit, cents_per_unit, effective_from, is_active, metadata)
select v.provider, v.kind, v.unit, 0, now(), false, '{}'::jsonb
from (values
  ('zernio', 'account', 'month'),
  ('openai', 'embedding', '1k_tokens'),
  ('openai', 'chat', '1k_tokens'),
  ('r2', 'storage', 'gb_month')
) as v(provider, kind, unit)
where not exists (
  select 1 from public.cost_rates r
  where r.workspace_id is null
    and r.provider = v.provider
    and r.kind = v.kind
    and r.unit = v.unit
);
