-- A provider profile (Zernio profile) belongs to exactly one Simplixin
-- workspace. Uniqueness is global, not per-workspace.
drop index if exists public.brands_workspace_provider_profile_key;
create unique index if not exists brands_provider_profile_global_key
  on public.brands (provider_code, external_profile_id)
  where external_profile_id is not null;

create unique index if not exists social_connections_provider_profile_global_key
  on public.social_connections (provider_code, external_profile_id);
