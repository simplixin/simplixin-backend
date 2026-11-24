-- Simplixin durable jobs, outbound webhooks, realtime outbox and pg_cron.
--
-- Depends on migration 01 (foundation, pg_cron in the extensions install),
-- migration 02 (workspaces/membership helpers) and migration 03
-- (private.billing_is_service_role() for trusted backend calls).
--
-- Workers claim jobs with public.claim_jobs(); pg_cron only performs local
-- database housekeeping. No pg_net / HTTP calls to Edge Functions are made
-- here — long-running work stays in Cloudflare Workers/Queues.

-- ---------------------------------------------------------------------------
-- 1. Job catalog and run ledger
-- ---------------------------------------------------------------------------

create table if not exists public.job_definitions (
  name text primary key,
  queue text not null default 'default',
  concurrency integer not null default 1,
  max_attempts integer not null default 3,
  backoff_seconds integer not null default 60,
  timeout_seconds integer not null default 300,
  is_active boolean not null default true,
  metadata jsonb not null default '{}'::jsonb,
  constraint job_definitions_name_check check (name ~ '^[a-z][a-z0-9_]*$'),
  constraint job_definitions_queue_check check (char_length(queue) between 1 and 120),
  constraint job_definitions_concurrency_check check (concurrency > 0),
  constraint job_definitions_max_attempts_check check (max_attempts > 0),
  constraint job_definitions_backoff_check check (backoff_seconds >= 0),
  constraint job_definitions_timeout_check check (timeout_seconds > 0)
);

comment on table public.job_definitions is
  'Job type catalog. Limits/backoff are data; no job-specific limits are hardcoded in application code.';

alter table public.job_definitions enable row level security;
revoke all on public.job_definitions from anon, authenticated;
grant select on public.job_definitions to authenticated;
grant all on public.job_definitions to service_role;

create policy job_definitions_catalog_select on public.job_definitions
  for select to authenticated using (true);


create table if not exists public.job_runs (
  id uuid primary key default public.new_id(),
  workspace_id uuid references public.workspaces (id) on delete cascade,
  definition_name text not null references public.job_definitions (name) on update cascade,
  idempotency_key text not null unique,
  status text not null default 'queued'
    constraint job_runs_status_check
      check (status in ('queued', 'running', 'succeeded', 'failed', 'dead_letter', 'canceled')),
  attempts integer not null default 0,
  payload jsonb not null default '{}'::jsonb,
  result jsonb,
  last_error jsonb,
  run_after timestamptz not null default now(),
  locked_at timestamptz,
  locked_by text,
  started_at timestamptz,
  finished_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint job_runs_idempotency_key_check check (char_length(idempotency_key) between 1 and 512),
  constraint job_runs_attempts_check check (attempts >= 0),
  constraint job_runs_locked_by_check check (
    locked_by is null or char_length(locked_by) between 1 and 200
  ),
  constraint job_runs_finished_after_started check (
    finished_at is null or started_at is null or finished_at >= started_at
  )
);

comment on column public.job_runs.workspace_id is
  'NULL denotes a system-level job; client RLS exposes only rows for workspaces the caller belongs to.';

create index job_runs_status_run_after_idx on public.job_runs (status, run_after);
create index job_runs_workspace_status_idx on public.job_runs (workspace_id, status);
create index job_runs_definition_idx on public.job_runs (definition_name, created_at desc);

create trigger job_runs_set_updated_at
  before update on public.job_runs
  for each row execute function public.set_updated_at();

alter table public.job_runs enable row level security;
revoke all on public.job_runs from anon, authenticated;
grant select on public.job_runs to authenticated;
grant all on public.job_runs to service_role;

create policy job_runs_select on public.job_runs
  for select to authenticated
  using (
    workspace_id is not null
    and (select public.is_workspace_member(workspace_id))
  );


create table if not exists public.dead_letters (
  id uuid primary key default public.new_id(),
  job_run_id uuid not null references public.job_runs (id) on delete cascade,
  workspace_id uuid references public.workspaces (id) on delete cascade,
  reason text not null,
  payload jsonb not null default '{}'::jsonb,
  error jsonb,
  created_at timestamptz not null default now(),
  constraint dead_letters_reason_check check (char_length(reason) between 1 and 2000)
);

create index dead_letters_workspace_created_idx
  on public.dead_letters (workspace_id, created_at desc);
create index dead_letters_job_run_idx on public.dead_letters (job_run_id);

alter table public.dead_letters enable row level security;
revoke all on public.dead_letters from anon, authenticated;
grant select on public.dead_letters to authenticated;
grant all on public.dead_letters to service_role;

create policy dead_letters_select on public.dead_letters
  for select to authenticated
  using (
    (
      workspace_id is not null
      and (select public.is_workspace_member(workspace_id))
    )
    or exists (
      select 1 from public.job_runs jr
      where jr.id = dead_letters.job_run_id
        and jr.workspace_id is not null
        and (select public.is_workspace_member(jr.workspace_id))
    )
  );


-- ---------------------------------------------------------------------------
-- 2. Outbound webhooks (secret_ref is a Vault secret name, never a raw key)
-- ---------------------------------------------------------------------------

create table if not exists public.webhooks (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  endpoint text not null,
  events text[] not null,
  status text not null default 'enabled'
    constraint webhooks_status_check
      check (status in ('enabled', 'disabled', 'paused')),
  secret_ref text,
  consecutive_failures integer not null default 0,
  paused_at timestamptz,
  last_sent_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint webhooks_endpoint_check check (
    char_length(endpoint) between 8 and 2048 and endpoint ~ '^https?://'
  ),
  constraint webhooks_events_check check (
    cardinality(events) > 0
    and array_position(events, ''::text) is null
    and array_position(events, null::text) is null
  ),
  constraint webhooks_secret_ref_check check (
    secret_ref is null or char_length(secret_ref) between 1 and 255
  ),
  constraint webhooks_consecutive_failures_check check (consecutive_failures >= 0)
);

comment on column public.webhooks.secret_ref is
  'Vault signing-secret name. Column privileges intentionally hide it from authenticated clients.';

create index webhooks_workspace_status_idx on public.webhooks (workspace_id, status);

create trigger webhooks_set_updated_at
  before update on public.webhooks
  for each row execute function public.set_updated_at();

alter table public.webhooks enable row level security;
revoke all on public.webhooks from anon, authenticated;
-- Column-level grants keep the Vault reference out of PostgREST responses.
grant select (id, workspace_id, endpoint, events, status, consecutive_failures,
              paused_at, last_sent_at, created_at, updated_at)
  on public.webhooks to authenticated;
grant insert (workspace_id, endpoint, events, status, consecutive_failures,
              paused_at, last_sent_at)
  on public.webhooks to authenticated;
grant update (endpoint, events, status, consecutive_failures, paused_at, last_sent_at)
  on public.webhooks to authenticated;
grant delete on public.webhooks to authenticated;
grant all on public.webhooks to service_role;

create policy webhooks_select on public.webhooks
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));

create policy webhooks_insert on public.webhooks
  for insert to authenticated
  with check ((select public.is_workspace_admin(workspace_id)));

create policy webhooks_update on public.webhooks
  for update to authenticated
  using ((select public.is_workspace_admin(workspace_id)))
  with check ((select public.is_workspace_admin(workspace_id)));

create policy webhooks_delete on public.webhooks
  for delete to authenticated
  using ((select public.is_workspace_admin(workspace_id)));


create table if not exists public.webhook_deliveries (
  id uuid primary key default public.new_id(),
  webhook_id uuid not null references public.webhooks (id) on delete cascade,
  event_type text not null,
  payload jsonb not null default '{}'::jsonb,
  response_status integer,
  response_body text,
  attempts integer not null default 0,
  delivered_at timestamptz,
  failed_at timestamptz,
  created_at timestamptz not null default now(),
  constraint webhook_deliveries_event_type_check check (char_length(event_type) between 1 and 160),
  constraint webhook_deliveries_attempts_check check (attempts >= 0),
  constraint webhook_deliveries_response_status_check check (
    response_status is null or response_status between 100 and 599
  )
);

create index webhook_deliveries_webhook_created_idx
  on public.webhook_deliveries (webhook_id, created_at desc);

alter table public.webhook_deliveries enable row level security;
revoke all on public.webhook_deliveries from anon, authenticated;
grant select on public.webhook_deliveries to authenticated;
grant all on public.webhook_deliveries to service_role;

create policy webhook_deliveries_select on public.webhook_deliveries
  for select to authenticated
  using (
    exists (
      select 1 from public.webhooks w
      where w.id = webhook_deliveries.webhook_id
        and (select public.is_workspace_member(w.workspace_id))
    )
  );


-- ---------------------------------------------------------------------------
-- 3. Realtime outbox (Supabase postgres_changes publishes these rows)
-- ---------------------------------------------------------------------------

create table if not exists public.realtime_events (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  event_type text not null,
  entity_type text,
  entity_id text,
  payload jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  constraint realtime_events_event_type_check check (char_length(event_type) between 1 and 160),
  constraint realtime_events_entity_type_check check (
    entity_type is null or char_length(entity_type) between 1 and 120
  ),
  constraint realtime_events_entity_id_check check (
    entity_id is null or char_length(entity_id) between 1 and 255
  )
);

create index realtime_events_workspace_created_idx
  on public.realtime_events (workspace_id, created_at desc);

alter table public.realtime_events enable row level security;
revoke all on public.realtime_events from anon, authenticated;
grant select on public.realtime_events to authenticated;
grant all on public.realtime_events to service_role;

create policy realtime_events_select on public.realtime_events
  for select to authenticated
  using ((select public.is_workspace_member(workspace_id)));


-- ---------------------------------------------------------------------------
-- 4. Schedule metadata
-- ---------------------------------------------------------------------------

create table if not exists public.scheduled_jobs (
  id uuid primary key default public.new_id(),
  workspace_id uuid references public.workspaces (id) on delete cascade,
  definition_name text not null references public.job_definitions (name) on update cascade,
  cron_expression text not null,
  payload jsonb not null default '{}'::jsonb,
  is_active boolean not null default true,
  last_run_at timestamptz,
  next_run_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint scheduled_jobs_cron_check check (char_length(cron_expression) between 1 and 120)
);

comment on column public.scheduled_jobs.cron_expression is
  'Data, not code: the scheduler that maintains next_run_at interprets it. NULL workspace = system schedule.';

create index scheduled_jobs_due_idx
  on public.scheduled_jobs (is_active, next_run_at)
  where is_active;
create index scheduled_jobs_workspace_idx on public.scheduled_jobs (workspace_id);

create trigger scheduled_jobs_set_updated_at
  before update on public.scheduled_jobs
  for each row execute function public.set_updated_at();

alter table public.scheduled_jobs enable row level security;
revoke all on public.scheduled_jobs from anon, authenticated;
grant select, insert, update, delete on public.scheduled_jobs to authenticated;
grant all on public.scheduled_jobs to service_role;

create policy scheduled_jobs_select on public.scheduled_jobs
  for select to authenticated
  using (
    workspace_id is not null
    and (select public.is_workspace_member(workspace_id))
  );

create policy scheduled_jobs_insert on public.scheduled_jobs
  for insert to authenticated
  with check (
    workspace_id is not null
    and (select public.is_workspace_admin(workspace_id))
  );

create policy scheduled_jobs_update on public.scheduled_jobs
  for update to authenticated
  using (
    workspace_id is not null
    and (select public.is_workspace_admin(workspace_id))
  )
  with check (
    workspace_id is not null
    and (select public.is_workspace_admin(workspace_id))
  );

create policy scheduled_jobs_delete on public.scheduled_jobs
  for delete to authenticated
  using (
    workspace_id is not null
    and (select public.is_workspace_admin(workspace_id))
  );


-- ---------------------------------------------------------------------------
-- 5. RPCs
-- ---------------------------------------------------------------------------

-- Idempotent enqueue. A workspace member may enqueue into their own tenant;
-- trusted service_role calls may enqueue system-wide jobs.
create or replace function public.enqueue_job(
  p_definition text,
  p_workspace uuid,
  p_payload jsonb,
  p_idempotency_key text,
  p_run_after timestamptz default now()
)
returns uuid
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_active boolean;
  v_run_id uuid;
begin
  if p_definition is null or p_workspace is null or p_idempotency_key is null then
    raise exception 'Definition, workspace and idempotency key are required'
      using errcode = '22023';
  end if;

  if not (
    (select public.is_workspace_member(p_workspace))
    or private.billing_is_service_role()
  ) then
    raise exception 'Not authorized to enqueue a job for this workspace'
      using errcode = '42501';
  end if;

  select d.is_active into v_active
    from public.job_definitions d
   where d.name = p_definition;

  if not found or not v_active then
    raise exception 'Unknown or inactive job definition: %', p_definition
      using errcode = '22023';
  end if;

  insert into public.job_runs (workspace_id, definition_name, idempotency_key, payload, run_after)
  values (p_workspace, p_definition, p_idempotency_key,
          coalesce(p_payload, '{}'::jsonb), coalesce(p_run_after, now()))
  on conflict (idempotency_key) do nothing;

  select jr.id into v_run_id
    from public.job_runs jr
   where jr.idempotency_key = p_idempotency_key;

  return v_run_id;
end;
$$;

comment on function public.enqueue_job(text, uuid, jsonb, text, timestamptz) is
  'Idempotently enqueue a defined job with workspace attribution and membership/service-role authorization.';

revoke all on function public.enqueue_job(text, uuid, jsonb, text, timestamptz) from public, anon;
grant execute on function public.enqueue_job(text, uuid, jsonb, text, timestamptz)
  to authenticated, service_role;

-- Workers call this to claim a bounded batch atomically. Only service_role
-- workers may call it; SKIP LOCKED prevents two workers taking the same row.
create or replace function public.claim_jobs(p_limit integer, p_worker text)
returns setof public.job_runs
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_limit integer := least(greatest(coalesce(p_limit, 1), 1), 500);
begin
  if not private.billing_is_service_role() then
    raise exception 'Only service-role workers may claim jobs' using errcode = '42501';
  end if;

  if p_worker is null or char_length(p_worker) = 0 then
    raise exception 'A worker identifier is required' using errcode = '22023';
  end if;

  return query
  with claimed as (
    select jr.id
      from public.job_runs jr
     where jr.status = 'queued'
       and jr.run_after <= now()
     order by jr.run_after, jr.created_at
     limit v_limit
     for update skip locked
  )
  update public.job_runs jr
     set status = 'running',
         locked_at = now(),
         locked_by = p_worker,
         attempts = jr.attempts + 1,
         started_at = coalesce(jr.started_at, now())
    from claimed c
   where jr.id = c.id
  returning jr.*;
end;
$$;

comment on function public.claim_jobs(integer, text) is
  'Atomically claim due jobs with FOR UPDATE SKIP LOCKED; service-role workers only.';

revoke all on function public.claim_jobs(integer, text) from public, anon, authenticated;
grant execute on function public.claim_jobs(integer, text) to service_role;


-- ---------------------------------------------------------------------------
-- 6. pg_cron housekeeping helpers (DB-local only; no HTTP, no pg_net)
-- ---------------------------------------------------------------------------

create or replace function public.cron_heartbeat()
returns void
language plpgsql
security definer
set search_path = ''
as $$
begin
  perform pg_notify('simplixin:heartbeat', now()::text);
end;
$$;

revoke all on function public.cron_heartbeat() from public, anon, authenticated;
grant execute on function public.cron_heartbeat() to service_role;

-- Materialize due schedule metadata into the job ledger. cron_expression is
-- data: the next occurrence is deliberately cleared here so the external
-- scheduler (which interprets the expression) can set next_run_at again.
create or replace function public.dispatch_due_scheduled_jobs()
returns void
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_job record;
begin
  for v_job in
    select sj.id, sj.workspace_id, sj.definition_name, sj.payload, sj.next_run_at
      from public.scheduled_jobs sj
      join public.job_definitions jd on jd.name = sj.definition_name
     where sj.is_active
       and jd.is_active
       and sj.next_run_at is not null
       and sj.next_run_at <= now()
     order by sj.next_run_at
     for update of sj skip locked
  loop
    insert into public.job_runs (workspace_id, definition_name, idempotency_key, payload, run_after)
    values (
      v_job.workspace_id,
      v_job.definition_name,
      'scheduled:' || v_job.id::text || ':' || v_job.next_run_at::text,
      coalesce(v_job.payload, '{}'::jsonb),
      v_job.next_run_at
    )
    on conflict (idempotency_key) do nothing;

    update public.scheduled_jobs sj
       set last_run_at = v_job.next_run_at,
           next_run_at = null
     where sj.id = v_job.id;
  end loop;
end;
$$;

revoke all on function public.dispatch_due_scheduled_jobs() from public, anon, authenticated;
grant execute on function public.dispatch_due_scheduled_jobs() to service_role;

-- Retention sweep for DB-side artifacts only. No Supabase Storage buckets
-- exist; R2 object cleanup stays in the worker/Edge Function boundary.
create or replace function public.cleanup_expired_artifacts()
returns void
language plpgsql
security definer
set search_path = ''
as $$
begin
  delete from private.idempotency_keys ik
   where ik.status <> 'pending'
     and ik.created_at < now() - interval '7 days';

  delete from private.rate_limit_counters rl
   where rl.window_start < now() - interval '2 days';

  delete from public.realtime_events re
   where re.created_at < now() - interval '30 days';

  delete from public.webhook_deliveries wd
   where wd.created_at < now() - interval '30 days';
end;
$$;

revoke all on function public.cleanup_expired_artifacts() from public, anon, authenticated;
grant execute on function public.cleanup_expired_artifacts() to service_role;

-- Move retryable dead letters back to the queue using catalog-driven backoff.
create or replace function public.retry_dead_letters()
returns void
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_item record;
begin
  for v_item in
    select dl.id as dead_letter_id,
           jr.id as job_run_id,
           jr.attempts,
           jd.max_attempts,
           jd.backoff_seconds
      from public.dead_letters dl
      join public.job_runs jr on jr.id = dl.job_run_id
      join public.job_definitions jd on jd.name = jr.definition_name
     where jr.status = 'dead_letter'
       and jr.attempts < jd.max_attempts
     order by dl.created_at
     for update of jr skip locked
  loop
    update public.job_runs jr
       set status = 'queued',
           run_after = now() + (greatest(v_item.backoff_seconds, 1) || ' seconds')::interval,
           locked_at = null,
           locked_by = null
     where jr.id = v_item.job_run_id
       and jr.status = 'dead_letter';
  end loop;
end;
$$;

revoke all on function public.retry_dead_letters() from public, anon, authenticated;
grant execute on function public.retry_dead_letters() to service_role;


-- ---------------------------------------------------------------------------
-- 7. pg_cron registration (idempotent; unschedule before scheduling)
-- ---------------------------------------------------------------------------

do $$
begin
  -- Named jobs are replaced on every migration run. unschedule() is wrapped
  -- so a fresh database (or a partially applied earlier run) cannot break it.
  begin
    perform cron.unschedule('simplixin-heartbeat');
  exception when others then null;
  end;
  perform cron.schedule(
    'simplixin-heartbeat',
    '* * * * *',
    'select public.cron_heartbeat();'
  );

  begin
    perform cron.unschedule('simplixin-job-dispatcher');
  exception when others then null;
  end;
  perform cron.schedule(
    'simplixin-job-dispatcher',
    '* * * * *',
    'select public.dispatch_due_scheduled_jobs();'
  );

  begin
    perform cron.unschedule('simplixin-cleanup-expired-artifacts');
  exception when others then null;
  end;
  perform cron.schedule(
    'simplixin-cleanup-expired-artifacts',
    '0 * * * *',
    'select public.cleanup_expired_artifacts();'
  );

  begin
    perform cron.unschedule('simplixin-dead-letter-retry');
  exception when others then null;
  end;
  perform cron.schedule(
    'simplixin-dead-letter-retry',
    '*/15 * * * *',
    'select public.retry_dead_letters();'
  );
end;
$$;
