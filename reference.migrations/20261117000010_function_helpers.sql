-- RPC helpers used by Supabase Edge Functions. Never exposed to anon/authenticated.

-- Read a decrypted Vault secret by name. Only service_role may execute.
create or replace function public.vault_read_secret(p_name text)
returns text
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_value text;
begin
  select decrypted_secret into v_value
  from vault.decrypted_secrets
  where name = p_name
  limit 1;
  if v_value is null then
    raise exception 'Secret % is not configured', p_name;
  end if;
  return v_value;
end;
$$;

revoke all on function public.vault_read_secret(text) from public, anon, authenticated;
grant execute on function public.vault_read_secret(text) to service_role;

-- Atomically claim an idempotency key. Returns {claimed, response}.
create or replace function public.claim_idempotency_key(
  p_scope text,
  p_key text,
  p_workspace uuid,
  p_request_hash text
)
returns jsonb
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_inserted boolean := false;
  v_response jsonb;
begin
  insert into private.idempotency_keys (key, scope, workspace_id, request_hash, status)
  values (p_key, p_scope, p_workspace, p_request_hash, 'pending')
  on conflict (key) do nothing;
  get diagnostics v_inserted = row_count;

  if v_inserted then
    return jsonb_build_object('claimed', true, 'response', null);
  end if;

  select response into v_response
  from private.idempotency_keys
  where key = p_key and scope = p_scope;

  return jsonb_build_object('claimed', false, 'response', v_response);
end;
$$;

revoke all on function public.claim_idempotency_key(text, text, uuid, text) from public, anon, authenticated;
grant execute on function public.claim_idempotency_key(text, text, uuid, text) to service_role;

create or replace function public.complete_idempotency_key(
  p_scope text,
  p_key text,
  p_response jsonb
)
returns void
language plpgsql
security definer
set search_path = ''
as $$
begin
  update private.idempotency_keys
  set status = 'completed',
      response = p_response,
      completed_at = now()
  where key = p_key and scope = p_scope;
end;
$$;

revoke all on function public.complete_idempotency_key(text, text, jsonb) from public, anon, authenticated;
grant execute on function public.complete_idempotency_key(text, text, jsonb) to service_role;

-- Consume a rate-limit bucket. Returns true when the request is allowed.
create or replace function public.consume_rate_limit(
  p_bucket text,
  p_subject text,
  p_limit int,
  p_window_seconds int default 60
)
returns boolean
language plpgsql
security definer
set search_path = ''
as $$
declare
  v_window timestamptz;
  v_count int;
begin
  v_window := to_timestamp(floor(extract(epoch from now()) / p_window_seconds) * p_window_seconds);
  insert into private.rate_limit_counters (bucket, subject, window_start, count)
  values (p_bucket, p_subject, v_window, 1)
  on conflict (bucket, subject, window_start)
  do update set count = private.rate_limit_counters.count + 1
  returning count into v_count;
  return v_count <= p_limit;
end;
$$;

revoke all on function public.consume_rate_limit(text, text, int, int) from public, anon, authenticated;
grant execute on function public.consume_rate_limit(text, text, int, int) to service_role, authenticated;
