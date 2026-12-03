-- Durable job definitions for features added after the original seed data.
insert into public.job_definitions (name, queue, concurrency, max_attempts, backoff_seconds, timeout_seconds, metadata)
values
  ('process_automation_event', 'default', 2, 5, 30, 120,
   '{"description": "One inbound comment/inbox event processed idempotently"}'),
  ('run_workflow', 'default', 2, 3, 60, 600,
   '{"description": "Execute a saved workflow graph from the studio"}')
on conflict (name) do nothing;
