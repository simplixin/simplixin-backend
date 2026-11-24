-- Fixes found by the full endpoint test run.

-- ON CONFLICT cannot target a partial index unless its predicate is repeated;
-- NULL profile ids are already distinct in a plain unique index, so use that.
drop index if exists public.brands_workspace_provider_profile_key;
create unique index if not exists brands_workspace_provider_profile_key
  on public.brands (workspace_id, provider_code, external_profile_id);

-- webhook_deliveries had no workspace_id, so workspace-scoped CRUD could not
-- read it. Derive tenancy from the parent webhook row instead of trusting a
-- client-supplied value.
alter table public.webhook_deliveries
  add column if not exists workspace_id uuid
    references public.workspaces (id) on delete cascade;

create or replace function private.webhook_delivery_workspace()
returns trigger
language plpgsql
set search_path = ''
as $$
begin
  select w.workspace_id into new.workspace_id
  from public.webhooks w where w.id = new.webhook_id;
  return new;
end;
$$;

drop trigger if exists webhook_deliveries_set_workspace on public.webhook_deliveries;
create trigger webhook_deliveries_set_workspace
  before insert or update of webhook_id on public.webhook_deliveries
  for each row execute function private.webhook_delivery_workspace();

update public.webhook_deliveries d
set workspace_id = w.workspace_id
from public.webhooks w
where w.id = d.webhook_id and d.workspace_id is null;

create index if not exists webhook_deliveries_workspace_created_idx
  on public.webhook_deliveries (workspace_id, created_at desc);
