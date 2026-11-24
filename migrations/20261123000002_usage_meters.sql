-- Usage meters referenced by the API and the record_usage() RPC.
insert into public.usage_meters (code, name, unit, aggregation, description)
values
  ('ai_tokens', 'AI tokens', 'tokens', 'sum', 'Tokens consumed by AI features.'),
  ('api_requests', 'API requests', 'requests', 'sum', 'Authenticated API requests.'),
  ('posts_published', 'Posts published', 'count', 'sum', 'Successful publishes.'),
  ('media_uploads', 'Media uploads', 'count', 'sum', 'Files uploaded to R2.'),
  ('mcp_calls', 'MCP tool calls', 'count', 'sum', 'MCP tool invocations.')
on conflict (code) do update
set name = excluded.name,
    unit = excluded.unit,
    aggregation = excluded.aggregation,
    description = excluded.description;

--plan_features store {"enabled": true} / {"limit": N} wrappers, but the
-- entitlement resolver's kind-aware truthiness expects a scalar. Normalize
-- any plan grants created before this conversion.
update public.entitlement_grants g
set value = case
    when e.kind = 'boolean' and pf.value ? 'enabled' then pf.value -> 'enabled'
    when e.kind = 'limit' and pf.value ? 'limit' then pf.value -> 'limit'
    else pf.value
  end
from public.entitlements e, public.plan_features pf
where g.plan_id = pf.plan_id
  and g.entitlement_id = e.id
  and e.code = pf.feature_key
  and g.source = 'plan';
