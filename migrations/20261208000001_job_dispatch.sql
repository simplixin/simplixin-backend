-- Hybrid queue: Postgres remains the source of truth for job state; Redis
-- Streams carry delivery. `dispatched_at` marks jobs already handed to Redis so
-- the Postgres poller and the Redis dispatcher cannot claim the same run.

alter table public.job_runs
  add column if not exists dispatched_at timestamptz;

comment on column public.job_runs.dispatched_at is
  'NULL means not handed to Redis yet. Set by the dispatch relay; cleared when a failed job is requeued.';

-- Partial index for the dispatch relay's hot query.
create index if not exists job_runs_dispatch_idx
  on public.job_runs (run_after, created_at)
  where status = 'queued' and dispatched_at is null;
