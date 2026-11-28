-- Workflow Studio: visual workflow definitions and run history.
--
-- Assumptions (from migrations 01-11):
--   * public.new_id(), public.set_updated_at() and public.is_workspace_member(uuid)
--     already exist.
--   * public.workspaces exists; every exposed table carries workspace_id so RLS
--     can use the same membership predicate as the rest of the app.
--
-- The canvas graph is stored as two small JSONB arrays on the workflow row.
-- This keeps the editor dependency-free (no node/connection tables, no ORM) and
-- matches the shape React Flow already uses, so save/load is a straight copy.

create table public.workflows (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  name text not null,
  nodes jsonb not null default '[]'::jsonb,
  edges jsonb not null default '[]'::jsonb,
  enabled boolean not null default false,
  created_by uuid default auth.uid(),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint workflows_name_length check (char_length(name) between 1 and 200),
  constraint workflows_nodes_array check (jsonb_typeof(nodes) = 'array'),
  constraint workflows_edges_array check (jsonb_typeof(edges) = 'array')
);

create index if not exists workflows_workspace_updated_idx
  on public.workflows (workspace_id, updated_at desc);

create trigger workflows_set_updated_at
  before update on public.workflows
  for each row execute function public.set_updated_at();

alter table public.workflows enable row level security;
revoke all on public.workflows from public, anon, authenticated;
grant select, insert, update, delete on public.workflows to authenticated;
grant all on public.workflows to service_role;

create policy "workflows_select" on public.workflows for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy "workflows_insert" on public.workflows for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy "workflows_update" on public.workflows for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy "workflows_delete" on public.workflows for delete to authenticated
  using (public.is_workspace_member(workspace_id));

create table public.workflow_executions (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  workflow_id uuid not null references public.workflows (id) on delete cascade,
  status text not null default 'running'
    check (status in ('running', 'success', 'failed')),
  trigger_source text not null default 'manual',
  input jsonb not null default '{}'::jsonb,
  output jsonb not null default '{}'::jsonb,
  error text,
  started_at timestamptz not null default now(),
  finished_at timestamptz,
  triggered_by uuid default auth.uid()
);

create index if not exists workflow_executions_workflow_started_idx
  on public.workflow_executions (workflow_id, started_at desc);
create index if not exists workflow_executions_workspace_started_idx
  on public.workflow_executions (workspace_id, started_at desc);

alter table public.workflow_executions enable row level security;
revoke all on public.workflow_executions from public, anon, authenticated;
grant select, insert on public.workflow_executions to authenticated;
grant all on public.workflow_executions to service_role;

-- Runs are append-only for clients: results are written once with their final
-- status. Edge Functions / Workers (service_role) may update them if a run is
-- handed off to a durable runner.
create policy "workflow_executions_select" on public.workflow_executions for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy "workflow_executions_insert" on public.workflow_executions for insert to authenticated
  with check (public.is_workspace_member(workspace_id));

comment on table public.workflows is
  'Studio workflow graph. nodes/edges are plain React Flow arrays; workspace_id is the tenancy boundary.';
comment on table public.workflow_executions is
  'Append-only run history for studio workflows. No provider secrets are stored here.';
