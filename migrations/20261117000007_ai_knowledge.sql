-- Simplixin AI + knowledge foundation (pgvector).
--
-- Depends on migration 01 (public.new_id(), public.set_updated_at(),
-- extensions.pgcrypto/vector), migration 02 (workspaces, membership helpers)
-- and migration 03 (billing/entitlements; usage is metered separately there).
--
-- Model names, dimensions and providers are DATA. No application code may
-- assume a particular provider/model; the vector(1536) column below is only
-- the initial physical storage shape.
--
-- pgvector is installed into the `extensions` schema by migration 01, so the
-- column type and operator class are temporarily made visible by the
-- search_path below. All SECURITY DEFINER functions override it with an empty
-- search_path and use fully qualified names.

set search_path = public, extensions;

-- ---------------------------------------------------------------------------
-- 1. Provider and model catalogs (global reference data)
-- ---------------------------------------------------------------------------

create table if not exists public.ai_providers (
  code text primary key,
  name text not null,
  provider_type text not null default 'other'
    constraint ai_providers_provider_type_check
      check (provider_type in ('openai', 'anthropic', 'gemini', 'openrouter', 'ollama', 'other')),
  base_url text,
  is_active boolean not null default false,
  config jsonb not null default '{}'::jsonb,
  credential_ref text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint ai_providers_code_check check (code ~ '^[a-z][a-z0-9_]*$'),
  constraint ai_providers_name_check check (char_length(name) between 1 and 120)
);

comment on column public.ai_providers.credential_ref is
  'Vault secret name only. Never store raw API keys in this table.';

create trigger ai_providers_set_updated_at
  before update on public.ai_providers
  for each row execute function public.set_updated_at();

alter table public.ai_providers enable row level security;
revoke all on public.ai_providers from anon, authenticated;
-- The Vault reference name is not exposed through PostgREST to clients.
grant select (code, name, provider_type, base_url, is_active, config,
              created_at, updated_at)
  on public.ai_providers to authenticated;
grant all on public.ai_providers to service_role;

create policy ai_providers_catalog_select on public.ai_providers
  for select to authenticated using (true);


create table if not exists public.ai_models (
  id uuid primary key default public.new_id(),
  provider_code text not null
    references public.ai_providers (code) on update cascade on delete cascade,
  model_key text not null,
  display_name text not null,
  modality text not null default 'text'
    constraint ai_models_modality_check
      check (modality in ('text', 'embedding', 'image', 'audio')),
  dimensions integer,
  max_tokens integer,
  cost_per_1k_input numeric,
  cost_per_1k_output numeric,
  is_active boolean not null default true,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint ai_models_provider_model_ukey unique (provider_code, model_key),
  constraint ai_models_model_key_check check (char_length(model_key) between 1 and 160),
  constraint ai_models_display_name_check check (char_length(display_name) between 1 and 200),
  constraint ai_models_dimensions_check check (dimensions is null or dimensions > 0),
  constraint ai_models_max_tokens_check check (max_tokens is null or max_tokens > 0),
  constraint ai_models_cost_check check (
    (cost_per_1k_input is null or cost_per_1k_input >= 0)
    and (cost_per_1k_output is null or cost_per_1k_output >= 0)
  )
);

create index ai_models_provider_active_idx
  on public.ai_models (provider_code, is_active, modality);

create trigger ai_models_set_updated_at
  before update on public.ai_models
  for each row execute function public.set_updated_at();

alter table public.ai_models enable row level security;
revoke all on public.ai_models from anon, authenticated;
grant select on public.ai_models to authenticated;
grant all on public.ai_models to service_role;

create policy ai_models_catalog_select on public.ai_models
  for select to authenticated using (true);


-- ---------------------------------------------------------------------------
-- 2. Agent definitions, versions, configs and conversational state
-- ---------------------------------------------------------------------------

create table if not exists public.agents (
  id uuid primary key default public.new_id(),
  workspace_id uuid references public.workspaces (id) on delete cascade,
  organization_id uuid references public.organizations (id) on delete cascade,
  created_by uuid references auth.users (id) on delete set null,
  name text not null,
  description text,
  kind text not null default 'assistant'
    constraint agents_kind_check
      check (kind in ('assistant', 'growth', 'external', 'workflow')),
  status text not null default 'draft'
    constraint agents_status_check
      check (status in ('draft', 'active', 'paused', 'archived')),
  config jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint agents_name_check check (char_length(name) between 1 and 200),
  constraint agents_description_check check (description is null or char_length(description) <= 2000)
);

comment on column public.agents.workspace_id is
  'NULL means a system-provided agent definition; writable by trusted backend only.';

create index agents_workspace_idx on public.agents (workspace_id);
create index agents_organization_idx on public.agents (organization_id);
create index agents_created_by_idx on public.agents (created_by);

create trigger agents_set_updated_at
  before update on public.agents
  for each row execute function public.set_updated_at();

alter table public.agents enable row level security;
revoke all on public.agents from anon, authenticated;
grant select, insert, update, delete on public.agents to authenticated;
grant all on public.agents to service_role;

create policy agents_select on public.agents
  for select to authenticated
  using (
    workspace_id is null
    or (select public.is_workspace_member(workspace_id))
  );

create policy agents_insert on public.agents
  for insert to authenticated
  with check (
    workspace_id is not null
    and created_by = (select public.app_current_user_id())
    and (select public.is_workspace_admin(workspace_id))
  );

create policy agents_update on public.agents
  for update to authenticated
  using (workspace_id is not null and (select public.is_workspace_admin(workspace_id)))
  with check (workspace_id is not null and (select public.is_workspace_admin(workspace_id)));

create policy agents_delete on public.agents
  for delete to authenticated
  using (workspace_id is not null and (select public.is_workspace_admin(workspace_id)));


create table if not exists public.agent_versions (
  agent_id uuid not null references public.agents (id) on delete cascade,
  version integer not null,
  config jsonb not null default '{}'::jsonb,
  system_prompt text,
  model_id uuid references public.ai_models (id) on delete set null,
  tools jsonb not null default '[]'::jsonb,
  is_active boolean not null default false,
  created_at timestamptz not null default now(),
  primary key (agent_id, version),
  constraint agent_versions_version_check check (version > 0)
);

create index agent_versions_active_idx on public.agent_versions (agent_id, is_active);

alter table public.agent_versions enable row level security;
revoke all on public.agent_versions from anon, authenticated;
grant select, insert, update, delete on public.agent_versions to authenticated;
grant all on public.agent_versions to service_role;

create policy agent_versions_select on public.agent_versions
  for select to authenticated
  using (
    exists (
      select 1 from public.agents a
      where a.id = agent_versions.agent_id
        and (a.workspace_id is null or (select public.is_workspace_member(a.workspace_id)))
    )
  );

create policy agent_versions_write on public.agent_versions
  for all to authenticated
  using (
    exists (
      select 1 from public.agents a
      where a.id = agent_versions.agent_id
        and a.workspace_id is not null
        and (select public.is_workspace_admin(a.workspace_id))
    )
  )
  with check (
    exists (
      select 1 from public.agents a
      where a.id = agent_versions.agent_id
        and a.workspace_id is not null
        and (select public.is_workspace_admin(a.workspace_id))
    )
  );


create table if not exists public.agent_configs (
  agent_id uuid not null references public.agents (id) on delete cascade,
  key text not null,
  value jsonb not null default 'null'::jsonb,
  scope text not null default 'global'
    constraint agent_configs_scope_check
      check (scope in ('global', 'workspace', 'session')),
  primary key (agent_id, key, scope),
  constraint agent_configs_key_check check (char_length(key) between 1 and 160)
);

alter table public.agent_configs enable row level security;
revoke all on public.agent_configs from anon, authenticated;
grant select, insert, update, delete on public.agent_configs to authenticated;
grant all on public.agent_configs to service_role;

create policy agent_configs_select on public.agent_configs
  for select to authenticated
  using (
    exists (
      select 1 from public.agents a
      where a.id = agent_configs.agent_id
        and (a.workspace_id is null or (select public.is_workspace_member(a.workspace_id)))
    )
  );

create policy agent_configs_write on public.agent_configs
  for all to authenticated
  using (
    exists (
      select 1 from public.agents a
      where a.id = agent_configs.agent_id
        and a.workspace_id is not null
        and (select public.is_workspace_admin(a.workspace_id))
    )
  )
  with check (
    exists (
      select 1 from public.agents a
      where a.id = agent_configs.agent_id
        and a.workspace_id is not null
        and (select public.is_workspace_admin(a.workspace_id))
    )
  );


create table if not exists public.agent_sessions (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  agent_id uuid not null references public.agents (id) on delete cascade,
  user_id uuid references auth.users (id) on delete set null,
  title text,
  status text not null default 'active'
    constraint agent_sessions_status_check
      check (status in ('active', 'completed', 'aborted')),
  context jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint agent_sessions_title_check check (title is null or char_length(title) <= 300)
);

create index agent_sessions_workspace_status_idx
  on public.agent_sessions (workspace_id, status, created_at desc);
create index agent_sessions_agent_idx on public.agent_sessions (agent_id);

create trigger agent_sessions_set_updated_at
  before update on public.agent_sessions
  for each row execute function public.set_updated_at();

alter table public.agent_sessions enable row level security;
revoke all on public.agent_sessions from anon, authenticated;
grant select, insert, update, delete on public.agent_sessions to authenticated;
grant all on public.agent_sessions to service_role;

create policy agent_sessions_select on public.agent_sessions
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));

create policy agent_sessions_insert on public.agent_sessions
  for insert to authenticated
  with check (
    user_id = (select public.app_current_user_id())
    and (select public.is_workspace_member(workspace_id))
  );

create policy agent_sessions_update on public.agent_sessions
  for update to authenticated
  using (
    (select public.is_workspace_member(workspace_id))
    and (user_id = (select public.app_current_user_id()) or (select public.is_workspace_admin(workspace_id)))
  )
  with check (
    (select public.is_workspace_member(workspace_id))
    and (user_id = (select public.app_current_user_id()) or (select public.is_workspace_admin(workspace_id)))
  );

create policy agent_sessions_delete on public.agent_sessions
  for delete to authenticated
  using (
    (select public.is_workspace_member(workspace_id))
    and (user_id = (select public.app_current_user_id()) or (select public.is_workspace_admin(workspace_id)))
  );


create table if not exists public.agent_messages (
  id uuid primary key default public.new_id(),
  session_id uuid not null references public.agent_sessions (id) on delete cascade,
  role text not null
    constraint agent_messages_role_check
      check (role in ('system', 'user', 'assistant', 'tool')),
  content text,
  tool_calls jsonb not null default '[]'::jsonb,
  token_usage jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now()
);

create index agent_messages_session_created_idx
  on public.agent_messages (session_id, created_at);

alter table public.agent_messages enable row level security;
revoke all on public.agent_messages from anon, authenticated;
grant select, insert, update, delete on public.agent_messages to authenticated;
grant all on public.agent_messages to service_role;

create policy agent_messages_select on public.agent_messages
  for select to authenticated
  using (
    exists (
      select 1 from public.agent_sessions s
      where s.id = agent_messages.session_id
        and (select public.is_workspace_member(s.workspace_id))
    )
  );

create policy agent_messages_insert on public.agent_messages
  for insert to authenticated
  with check (
    exists (
      select 1 from public.agent_sessions s
      where s.id = agent_messages.session_id
        and (select public.is_workspace_member(s.workspace_id))
        and (s.user_id = (select public.app_current_user_id()) or (select public.is_workspace_admin(s.workspace_id)))
    )
  );

create policy agent_messages_update on public.agent_messages
  for update to authenticated
  using (
    exists (
      select 1 from public.agent_sessions s
      where s.id = agent_messages.session_id
        and (select public.is_workspace_member(s.workspace_id))
        and (s.user_id = (select public.app_current_user_id()) or (select public.is_workspace_admin(s.workspace_id)))
    )
  )
  with check (
    exists (
      select 1 from public.agent_sessions s
      where s.id = agent_messages.session_id
        and (select public.is_workspace_member(s.workspace_id))
    )
  );

create policy agent_messages_delete on public.agent_messages
  for delete to authenticated
  using (
    exists (
      select 1 from public.agent_sessions s
      where s.id = agent_messages.session_id
        and (select public.is_workspace_member(s.workspace_id))
        and (s.user_id = (select public.app_current_user_id()) or (select public.is_workspace_admin(s.workspace_id)))
    )
  );


-- ---------------------------------------------------------------------------
-- 3. Executions, tool calls and human approvals
-- ---------------------------------------------------------------------------

create table if not exists public.agent_executions (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  agent_id uuid not null references public.agents (id) on delete cascade,
  session_id uuid references public.agent_sessions (id) on delete set null,
  trigger_type text not null default 'manual'
    constraint agent_executions_trigger_type_check
      check (trigger_type in ('manual', 'schedule', 'webhook', 'mcp', 'agent')),
  status text not null default 'queued'
    constraint agent_executions_status_check
      check (status in ('queued', 'running', 'awaiting_approval', 'succeeded', 'failed', 'canceled')),
  started_at timestamptz,
  finished_at timestamptz,
  cost numeric,
  error jsonb,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  constraint agent_executions_cost_check check (cost is null or cost >= 0),
  constraint agent_executions_finished_after_started
    check (finished_at is null or started_at is null or finished_at >= started_at)
);

create index agent_executions_workspace_status_idx
  on public.agent_executions (workspace_id, status, created_at desc);
create index agent_executions_agent_idx on public.agent_executions (agent_id);
create index agent_executions_session_idx on public.agent_executions (session_id);

alter table public.agent_executions enable row level security;
revoke all on public.agent_executions from anon, authenticated;
grant select on public.agent_executions to authenticated;
grant all on public.agent_executions to service_role;

create policy agent_executions_select on public.agent_executions
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));


create table if not exists public.agent_tool_calls (
  id uuid primary key default public.new_id(),
  execution_id uuid not null references public.agent_executions (id) on delete cascade,
  tool_name text not null,
  arguments jsonb not null default '{}'::jsonb,
  result jsonb,
  status text not null default 'pending'
    constraint agent_tool_calls_status_check
      check (char_length(status) between 1 and 40),
  permission text not null default 'read'
    constraint agent_tool_calls_permission_check
      check (permission in ('read', 'write', 'action')),
  duration_ms integer,
  created_at timestamptz not null default now(),
  constraint agent_tool_calls_tool_name_check check (char_length(tool_name) between 1 and 160),
  constraint agent_tool_calls_duration_check check (duration_ms is null or duration_ms >= 0)
);

create index agent_tool_calls_execution_idx
  on public.agent_tool_calls (execution_id, created_at);

alter table public.agent_tool_calls enable row level security;
revoke all on public.agent_tool_calls from anon, authenticated;
grant select on public.agent_tool_calls to authenticated;
grant all on public.agent_tool_calls to service_role;

create policy agent_tool_calls_select on public.agent_tool_calls
  for select to authenticated
  using (
    exists (
      select 1 from public.agent_executions e
      where e.id = agent_tool_calls.execution_id
        and (select public.is_workspace_member(e.workspace_id))
    )
  );


create table if not exists public.agent_approvals (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  execution_id uuid not null references public.agent_executions (id) on delete cascade,
  requested_by uuid references auth.users (id) on delete set null,
  approver_id uuid references auth.users (id) on delete set null,
  status text not null default 'pending'
    constraint agent_approvals_status_check
      check (status in ('pending', 'approved', 'rejected', 'expired')),
  requested_action jsonb not null default '{}'::jsonb,
  decided_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create index agent_approvals_workspace_status_idx
  on public.agent_approvals (workspace_id, status, created_at desc);
create index agent_approvals_execution_idx on public.agent_approvals (execution_id);

create trigger agent_approvals_set_updated_at
  before update on public.agent_approvals
  for each row execute function public.set_updated_at();

-- Record the decision time automatically so approvers cannot forget it.
create or replace function public.finalize_agent_approval()
returns trigger
language plpgsql
set search_path = ''
as $$
begin
  if new.status in ('approved', 'rejected', 'expired')
     and old.status = 'pending'
     and new.decided_at is null then
    new.decided_at := now();
  end if;
  return new;
end;
$$;

create trigger agent_approvals_finalize_decision
  before update on public.agent_approvals
  for each row execute function public.finalize_agent_approval();

alter table public.agent_approvals enable row level security;
revoke all on public.agent_approvals from anon, authenticated;
grant select, update on public.agent_approvals to authenticated;
grant all on public.agent_approvals to service_role;

create policy agent_approvals_select on public.agent_approvals
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));

create policy agent_approvals_decide on public.agent_approvals
  for update to authenticated
  using (
    (select public.is_workspace_admin(workspace_id))
    and (approver_id is null or approver_id = (select public.app_current_user_id()))
  )
  with check (
    (select public.is_workspace_admin(workspace_id))
    and status in ('approved', 'rejected', 'expired')
    and approver_id = (select public.app_current_user_id())
    and decided_at is not null
  );


-- ---------------------------------------------------------------------------
-- 4. Knowledge: source -> document -> chunk -> embedding
-- ---------------------------------------------------------------------------

create table if not exists public.knowledge_sources (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  source_type text not null
    constraint knowledge_sources_source_type_check
      check (source_type in (
        'brand', 'product', 'strategy', 'campaign', 'idea', 'template',
        'published_post', 'conversation_summary', 'performance_insight',
        'manual_document'
      )),
  source_ref text,
  title text not null,
  status text not null default 'active'
    constraint knowledge_sources_status_check
      check (status in ('active', 'archived', 'reindexing')),
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint knowledge_sources_title_check check (char_length(title) between 1 and 300),
  constraint knowledge_sources_source_ref_check check (
    source_ref is null or char_length(source_ref) between 1 and 512
  )
);

create index knowledge_sources_workspace_type_idx
  on public.knowledge_sources (workspace_id, source_type, status);

create trigger knowledge_sources_set_updated_at
  before update on public.knowledge_sources
  for each row execute function public.set_updated_at();

alter table public.knowledge_sources enable row level security;
revoke all on public.knowledge_sources from anon, authenticated;
grant select, insert, update, delete on public.knowledge_sources to authenticated;
grant all on public.knowledge_sources to service_role;

create policy knowledge_sources_select on public.knowledge_sources
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));

create policy knowledge_sources_insert on public.knowledge_sources
  for insert to authenticated
  with check ((select public.is_workspace_admin(workspace_id)));

create policy knowledge_sources_update on public.knowledge_sources
  for update to authenticated
  using ((select public.is_workspace_admin(workspace_id)))
  with check ((select public.is_workspace_admin(workspace_id)));

create policy knowledge_sources_delete on public.knowledge_sources
  for delete to authenticated
  using ((select public.is_workspace_admin(workspace_id)));


create table if not exists public.knowledge_documents (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  source_id uuid not null references public.knowledge_sources (id) on delete cascade,
  version integer not null,
  title text not null,
  content text,
  content_hash text,
  language text,
  status text not null default 'pending'
    constraint knowledge_documents_status_check
      check (status in ('pending', 'indexed', 'failed', 'superseded')),
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint knowledge_documents_source_version_ukey unique (source_id, version),
  constraint knowledge_documents_version_check check (version > 0),
  constraint knowledge_documents_title_check check (char_length(title) between 1 and 300),
  constraint knowledge_documents_content_hash_check check (
    content_hash is null or content_hash ~ '^[0-9a-f]+$'
  ),
  constraint knowledge_documents_language_check check (
    language is null or char_length(language) between 2 and 35
  )
);

create index knowledge_documents_workspace_status_idx
  on public.knowledge_documents (workspace_id, status, created_at desc);

create trigger knowledge_documents_set_updated_at
  before update on public.knowledge_documents
  for each row execute function public.set_updated_at();

alter table public.knowledge_documents enable row level security;
revoke all on public.knowledge_documents from anon, authenticated;
grant select, insert, update, delete on public.knowledge_documents to authenticated;
grant all on public.knowledge_documents to service_role;

create policy knowledge_documents_select on public.knowledge_documents
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));

create policy knowledge_documents_insert on public.knowledge_documents
  for insert to authenticated
  with check (
    (select public.is_workspace_admin(workspace_id))
    and exists (
      select 1 from public.knowledge_sources s
      where s.id = source_id and s.workspace_id = knowledge_documents.workspace_id
    )
  );

create policy knowledge_documents_update on public.knowledge_documents
  for update to authenticated
  using ((select public.is_workspace_admin(workspace_id)))
  with check (
    (select public.is_workspace_admin(workspace_id))
    and exists (
      select 1 from public.knowledge_sources s
      where s.id = source_id and s.workspace_id = knowledge_documents.workspace_id
    )
  );

create policy knowledge_documents_delete on public.knowledge_documents
  for delete to authenticated
  using ((select public.is_workspace_admin(workspace_id)));


create table if not exists public.knowledge_chunks (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  document_id uuid not null references public.knowledge_documents (id) on delete cascade,
  chunk_index integer not null,
  content text not null,
  token_count integer,
  content_hash text,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  constraint knowledge_chunks_document_chunk_ukey unique (document_id, chunk_index),
  constraint knowledge_chunks_chunk_index_check check (chunk_index >= 0),
  constraint knowledge_chunks_token_count_check check (token_count is null or token_count >= 0),
  constraint knowledge_chunks_content_hash_check check (
    content_hash is null or content_hash ~ '^[0-9a-f]+$'
  )
);

create index knowledge_chunks_workspace_document_idx
  on public.knowledge_chunks (workspace_id, document_id);

alter table public.knowledge_chunks enable row level security;
revoke all on public.knowledge_chunks from anon, authenticated;
grant select on public.knowledge_chunks to authenticated;
grant all on public.knowledge_chunks to service_role;

create policy knowledge_chunks_select on public.knowledge_chunks
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));


create table if not exists public.embeddings (
  chunk_id uuid not null references public.knowledge_chunks (id) on delete cascade,
  document_id uuid not null references public.knowledge_documents (id) on delete cascade,
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  provider_code text not null,
  model_key text not null,
  dimensions integer not null,
  embedding vector(1536) not null,
  created_at timestamptz not null default now(),
  primary key (chunk_id, provider_code, model_key),
  constraint embeddings_dimensions_check check (dimensions > 0),
  constraint embeddings_provider_model_length check (
    char_length(provider_code) between 1 and 120
    and char_length(model_key) between 1 and 160
  )
);

comment on column public.embeddings.embedding is
  'Initial OpenAI text-embedding-3-small shape. provider_code/model_key/dimensions are data: a future model with a different size may add a second vector column (or use halfvec) rather than assuming 1536 everywhere.';

create index embeddings_workspace_idx on public.embeddings (workspace_id);
create index embeddings_document_idx on public.embeddings (document_id);

-- Cosine HNSW index; the extension operator class is made visible by the
-- search_path set at the top of this migration.
create index if not exists embeddings_embedding_hnsw_idx
  on public.embeddings using hnsw (embedding vector_cosine_ops)
  with (m = 16, ef_construction = 64);

alter table public.embeddings enable row level security;
revoke all on public.embeddings from anon, authenticated;
grant select on public.embeddings to authenticated;
grant all on public.embeddings to service_role;

create policy embeddings_select on public.embeddings
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));


create table if not exists public.embedding_jobs (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  document_id uuid not null references public.knowledge_documents (id) on delete cascade,
  provider_code text not null,
  model_key text not null,
  status text not null default 'queued'
    constraint embedding_jobs_status_check
      check (status in ('queued', 'running', 'succeeded', 'failed', 'dead_letter')),
  attempts integer not null default 0,
  next_run_at timestamptz not null default now(),
  last_error jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint embedding_jobs_attempts_check check (attempts >= 0),
  constraint embedding_jobs_provider_model_length check (
    char_length(provider_code) between 1 and 120
    and char_length(model_key) between 1 and 160
  )
);

create index embedding_jobs_workspace_status_idx
  on public.embedding_jobs (workspace_id, status, next_run_at);
create index embedding_jobs_document_idx on public.embedding_jobs (document_id);

create trigger embedding_jobs_set_updated_at
  before update on public.embedding_jobs
  for each row execute function public.set_updated_at();

alter table public.embedding_jobs enable row level security;
revoke all on public.embedding_jobs from anon, authenticated;
grant select on public.embedding_jobs to authenticated;
grant all on public.embedding_jobs to service_role;

create policy embedding_jobs_select on public.embedding_jobs
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));


-- ---------------------------------------------------------------------------
-- 5. Workspace memory and AI usage accounting
-- ---------------------------------------------------------------------------

create table if not exists public.workspace_memories (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  memory_type text not null
    constraint workspace_memories_memory_type_check
      check (memory_type in ('fact', 'preference', 'decision', 'summary')),
  content text not null,
  source_ref text,
  importance numeric not null default 0,
  status text not null default 'active'
    constraint workspace_memories_status_check
      check (char_length(status) between 1 and 40),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint workspace_memories_content_check check (char_length(content) between 1 and 10000),
  constraint workspace_memories_importance_check check (importance >= 0)
);

create index workspace_memories_workspace_type_status_idx
  on public.workspace_memories (workspace_id, memory_type, status);

create trigger workspace_memories_set_updated_at
  before update on public.workspace_memories
  for each row execute function public.set_updated_at();

alter table public.workspace_memories enable row level security;
revoke all on public.workspace_memories from anon, authenticated;
grant select, insert, update, delete on public.workspace_memories to authenticated;
grant all on public.workspace_memories to service_role;

create policy workspace_memories_select on public.workspace_memories
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));

create policy workspace_memories_insert on public.workspace_memories
  for insert to authenticated
  with check ((select public.is_workspace_admin(workspace_id)));

create policy workspace_memories_update on public.workspace_memories
  for update to authenticated
  using ((select public.is_workspace_admin(workspace_id)))
  with check ((select public.is_workspace_admin(workspace_id)));

create policy workspace_memories_delete on public.workspace_memories
  for delete to authenticated
  using ((select public.is_workspace_admin(workspace_id)));


create table if not exists public.ai_usage_records (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  organization_id uuid references public.organizations (id) on delete cascade,
  agent_id uuid references public.agents (id) on delete set null,
  provider_code text not null,
  model_key text not null,
  usage_type text not null
    constraint ai_usage_records_usage_type_check
      check (usage_type in (
        'input_tokens', 'output_tokens', 'embedding_tokens', 'image', 'audio', 'request'
      )),
  quantity numeric not null default 0,
  cost numeric not null default 0,
  external_ref text,
  occurred_at timestamptz not null default now(),
  created_at timestamptz not null default now(),
  metadata jsonb not null default '{}'::jsonb,
  constraint ai_usage_records_quantity_check check (quantity >= 0),
  constraint ai_usage_records_cost_check check (cost >= 0),
  constraint ai_usage_records_provider_model_length check (
    char_length(provider_code) between 1 and 120
    and char_length(model_key) between 1 and 160
  )
);

create index ai_usage_records_workspace_occurred_idx
  on public.ai_usage_records (workspace_id, occurred_at desc);
create index ai_usage_records_agent_idx on public.ai_usage_records (agent_id);
create index ai_usage_records_organization_idx on public.ai_usage_records (organization_id);

alter table public.ai_usage_records enable row level security;
revoke all on public.ai_usage_records from anon, authenticated;
grant select on public.ai_usage_records to authenticated;
grant all on public.ai_usage_records to service_role;

create policy ai_usage_records_select on public.ai_usage_records
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));


-- ---------------------------------------------------------------------------
-- 6. RPCs
-- ---------------------------------------------------------------------------

-- Workspace-scoped cosine similarity search. Every join filters by the
-- requested workspace and membership is checked inside the function, so a
-- caller can never read another tenant's chunks through it.
create or replace function public.search_knowledge(
  p_workspace uuid,
  p_query_embedding extensions.vector(1536),
  p_match_count integer default 10,
  p_source_types text[] default null
)
returns table (
  chunk_id uuid,
  document_id uuid,
  source_id uuid,
  content text,
  similarity float,
  metadata jsonb
)
language sql
stable
security definer
set search_path = ''
as $$
  select q.chunk_id, q.document_id, q.source_id, q.content, q.similarity, q.metadata
  from (
    select distinct on (kc.id)
      kc.id as chunk_id,
      kc.document_id,
      kd.source_id,
      kc.content,
      (1 - extensions.cosine_distance(e.embedding, p_query_embedding))::double precision as similarity,
      kc.metadata
    from public.embeddings e
    join public.knowledge_chunks kc
      on kc.id = e.chunk_id
     and kc.workspace_id = p_workspace
    join public.knowledge_documents kd
      on kd.id = kc.document_id
     and kd.workspace_id = p_workspace
    join public.knowledge_sources ks
      on ks.id = kd.source_id
     and ks.workspace_id = p_workspace
    where e.workspace_id = p_workspace
      and kc.workspace_id = p_workspace
      and kd.workspace_id = p_workspace
      and ks.workspace_id = p_workspace
      and kd.status = 'indexed'
      and ks.status = 'active'
      and (p_source_types is null or ks.source_type = any(p_source_types))
      and public.is_workspace_member(p_workspace)
    order by kc.id, extensions.cosine_distance(e.embedding, p_query_embedding) asc
  ) q
  order by q.similarity desc
  limit least(greatest(coalesce(p_match_count, 10), 1), 100);
$$;

comment on function public.search_knowledge(uuid, extensions.vector, integer, text[]) is
  'Workspace-scoped HNSW-backed similarity search; membership and workspace filters are enforced in every branch.';

revoke all on function public.search_knowledge(uuid, extensions.vector, integer, text[]) from public, anon;
grant execute on function public.search_knowledge(uuid, extensions.vector, integer, text[])
  to authenticated, service_role;

-- Mark a document superseded, flag its source for reindexing and requeue its
-- embedding jobs. Tenant resolution is derived from the document row, never
-- from a client-supplied workspace id.
create or replace function public.mark_document_reindex(p_document uuid)
returns void
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_workspace uuid;
  v_source uuid;
begin
  select d.workspace_id, d.source_id
    into v_workspace, v_source
    from public.knowledge_documents d
   where d.id = p_document;

  if not found then
    raise exception 'Knowledge document not found' using errcode = '22023';
  end if;

  if not public.is_workspace_member(v_workspace) then
    raise exception 'Not authorized to reindex this document' using errcode = '42501';
  end if;

  update public.knowledge_documents d
     set status = 'superseded'
   where d.id = p_document
     and d.workspace_id = v_workspace;

  update public.knowledge_sources s
     set status = 'reindexing'
   where s.id = v_source
     and s.workspace_id = v_workspace;

  update public.embedding_jobs j
     set status = 'queued',
         attempts = 0,
         next_run_at = now(),
         last_error = null
   where j.document_id = p_document
     and j.workspace_id = v_workspace;
end;
$$;

comment on function public.mark_document_reindex(uuid) is
  'Queue a workspace document for reindexing; membership is derived from the document.';

revoke all on function public.mark_document_reindex(uuid) from public, anon;
grant execute on function public.mark_document_reindex(uuid) to authenticated, service_role;

reset search_path;
