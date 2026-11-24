-- Zernio profile == Simplixin brand.
-- A Zernio profile is a named collection of social accounts. In Simplixin the
-- equivalent object is a brand: one workspace owns many brands, each brand maps
-- to exactly one provider profile, and each social account belongs to a brand.

alter table public.brands
  add column if not exists provider_code text not null default 'zernio',
  add column if not exists external_profile_id text;

create unique index if not exists brands_workspace_provider_profile_key
  on public.brands (workspace_id, provider_code, external_profile_id)
  where external_profile_id is not null;

-- Provider-level connection (the profile) carries the brand. Social accounts
-- also carry it so every account can be rendered under its brand directly.
alter table public.social_connections
  add column if not exists brand_id uuid references public.brands (id) on delete set null;
create index if not exists social_connections_brand_idx on public.social_connections (brand_id);

alter table public.social_accounts
  add column if not exists brand_id uuid references public.brands (id) on delete set null;
create index if not exists social_accounts_brand_idx on public.social_accounts (brand_id);

-- One workspace per user is a product rule. A unique partial index on active
-- membership makes it a database invariant, not just a handler check.
create unique index if not exists workspace_members_one_active_workspace_per_user
  on public.workspace_members (user_id)
  where status = 'active';

-- Multi-brand is an agency capability. Individuals get one brand by default.
insert into public.entitlements (code, name, description, kind, default_value)
values (
  'multiple_brands',
  'Multiple brands',
  'More than one brand (provider profile) per workspace.',
  'boolean',
  'false'::jsonb
)
on conflict (code) do update
set name = excluded.name,
    description = excluded.description,
    kind = excluded.kind,
    default_value = excluded.default_value;

-- Plan features are denormalized metadata; the entitlement resolver reads
-- plan_id grants, so seed those grants too. Agency features are pre-granted.
insert into public.plan_features (plan_id, feature_key, value, description)
select p.id, 'multiple_brands', '{"enabled": true}'::jsonb,
       'Multiple brands (provider profiles) per workspace.'
from public.plans p where p.code = 'agency'
on conflict (plan_id, feature_key) do update set value = excluded.value;

insert into public.entitlement_grants
  (entitlement_id, plan_id, value, source)
select e.id, p.id, 'true'::jsonb, 'plan'
from public.entitlements e
cross join public.plans p
where e.code = 'multiple_brands' and p.code = 'agency'
  and not exists (
    select 1 from public.entitlement_grants g
    where g.entitlement_id = e.id and g.plan_id = p.id
  );
