-- Simplixin foundation: extensions, schemas, and shared database helpers.
-- Run after all legacy Supabase tables/functions have been removed.

create extension if not exists pgcrypto with schema extensions;
create extension if not exists vector with schema extensions;
create extension if not exists pg_cron with schema extensions;
create extension if not exists pgmq with schema extensions;

-- Trusted backend-only schema. No anon/authenticated grants are ever made here.
create schema if not exists private;
comment on schema private is 'Server-only tables and helpers. Never exposed through PostgREST.';

-- Revoke default creation rights from public roles.
revoke all on schema public from anon, authenticated;
grant usage on schema public to anon, authenticated;
grant usage on schema private to service_role;

-- Standard updated_at trigger.
create or replace function public.set_updated_at()
returns trigger
language plpgsql
set search_path = ''
as $$
begin
  new.updated_at := now();
  return new;
end;
$$;

comment on function public.set_updated_at() is 'Attach to any table with an updated_at timestamptz column.';

-- UUID v4/v7 helper for application-generated identifiers.
create or replace function public.new_id()
returns uuid
language sql
stable
set search_path = ''
as $$
  select gen_random_uuid();
$$;

-- Generic JSONB merge used by RPCs that patch provider metadata without
-- overwriting unknown provider-specific fields.
create or replace function public.jsonb_merge(target jsonb, patch jsonb)
returns jsonb
language sql
immutable
set search_path = ''
as $$
  select coalesce(target, '{}'::jsonb) || coalesce(patch, '{}'::jsonb);
$$;

-- Audit trail. Business tables register triggers through public.write_audit_log().
create table if not exists public.audit_logs (
  id uuid primary key default public.new_id(),
  workspace_id uuid,
  organization_id uuid,
  actor_id uuid,
  action text not null,
  entity_type text not null,
  entity_id text,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  constraint audit_logs_action_check check (char_length(action) between 1 and 120),
  constraint audit_logs_entity_type_check check (char_length(entity_type) between 1 and 120)
);

create index if not exists audit_logs_workspace_created_idx
  on public.audit_logs (workspace_id, created_at desc);
create index if not exists audit_logs_organization_created_idx
  on public.audit_logs (organization_id, created_at desc);
create index if not exists audit_logs_entity_idx
  on public.audit_logs (entity_type, entity_id);

alter table public.audit_logs enable row level security;
revoke all on public.audit_logs from anon, authenticated;
grant select on public.audit_logs to authenticated;
grant all on public.audit_logs to service_role;

-- RLS policy is added in the identity/tenancy migration once membership
-- tables exist (policies are parsed at creation time).

-- Generic audit trigger factory. Pass 'insert', 'update', or 'delete' as TG_ARGV[0].
create or replace function public.write_audit_log()
returns trigger
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_action text := coalesce(TG_ARGV[0], TG_OP);
  v_workspace uuid;
  v_organization uuid;
  v_entity_id text;
begin
  if TG_TABLE_NAME in ('workspaces', 'workspace_members') then
    v_workspace := coalesce(NEW.workspace_id, OLD.workspace_id);
  elsif to_regclass('public.' || TG_TABLE_NAME) is not null then
    begin
      v_workspace := coalesce(NEW.workspace_id, OLD.workspace_id);
    exception when undefined_column then
      v_workspace := null;
    end;
  end if;

  v_entity_id := coalesce(
    case when TG_OP <> 'DELETE' then (NEW.id)::text end,
    case when TG_OP <> 'INSERT' then (OLD.id)::text end
  );

  insert into public.audit_logs (workspace_id, organization_id, actor_id, action, entity_type, entity_id, metadata)
  values (v_workspace, v_organization, (select auth.uid()), v_action, TG_TABLE_NAME, v_entity_id,
          jsonb_build_object('op', TG_OP));
  return coalesce(NEW, OLD);
end;
$$;

comment on function public.write_audit_log() is 'Audit trigger. Handles tables with or without workspace_id.';

-- Idempotency key store. Edge Functions claim a key before performing a side effect.
create table if not exists private.idempotency_keys (
  key text primary key,
  scope text not null,
  workspace_id uuid,
  request_hash text,
  response jsonb,
  status text not null default 'pending'
    check (status in ('pending', 'completed', 'failed')),
  created_at timestamptz not null default now(),
  completed_at timestamptz
);

create index if not exists idempotency_keys_scope_idx
  on private.idempotency_keys (scope, created_at desc);

-- Rate-limit counters shared by Edge Functions and RPCs.
create table if not exists private.rate_limit_counters (
  bucket text not null,
  subject text not null,
  window_start timestamptz not null,
  count integer not null default 0,
  primary key (bucket, subject, window_start)
);
