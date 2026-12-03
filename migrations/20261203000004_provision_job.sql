-- Scheduled profile/brand provisioning for new workspaces.
insert into public.job_definitions (name, queue, concurrency, max_attempts, backoff_seconds, timeout_seconds, metadata)
values (
  'provision_brand_profile', 'default', 1, 5, 60, 300,
  '{"description": "Create the workspace default Zernio profile (brand) after signup"}'
)
on conflict (name) do nothing;
