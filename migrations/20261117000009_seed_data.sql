-- Simplixin catalog seed data. Every statement is safe to re-run:
-- catalog rows are keyed by stable codes/slugs and use ON CONFLICT upserts.
--
-- Nothing here is hardcoded in application code. Provider/model/platform
-- capabilities, entitlements, plan features and job limits are all DATA.
-- Raw secrets are never stored: only Vault reference names (credential_ref /
-- secret_ref) appear, and no Supabase Storage buckets are created.

-- ---------------------------------------------------------------------------
-- 1. Social provider catalog
-- ---------------------------------------------------------------------------

insert into public.social_providers (
  code, name, base_url, auth_type, is_active, capability_matrix, limits, metadata
)
values (
  'zernio',
  'Zernio',
  null, -- deployment-specific REST origin, held server-side only
  'oauth2',
  true,
  '{
    "connect": true,
    "publish_now": true,
    "schedule": true,
    "edit": false,
    "delete": false,
    "media_image": true,
    "media_video": true,
    "analytics": true,
    "inbox": false,
    "comments": false,
    "ads": false,
    "targeting": false,
    "drafts": false
  }'::jsonb,
  '{
    "presign_max_file_bytes": 5368709120,
    "presign_url_ttl_seconds": 3600,
    "unused_media_ttl_days": 7
  }'::jsonb,
  '{
    "notes": "First implemented provider. Inbox/comment management and advertising are not implemented in the current adapter; ads remains false until explicitly verified. Zernio account limits/pricing are unrelated to Simplixin entitlements."
  }'::jsonb
)
on conflict (code) do update
set name = excluded.name,
    auth_type = excluded.auth_type,
    is_active = excluded.is_active,
    capability_matrix = excluded.capability_matrix,
    limits = excluded.limits,
    metadata = excluded.metadata;

-- Conservative per-platform matrix: only the capabilities exercised by the
-- current adapter are true; everything else is explicitly false with a note.
-- Rows already created by the social-integration migration keep their notes
-- (ON CONFLICT DO NOTHING); this seed adds the remaining common platforms.
insert into public.social_platform_capabilities (
  provider_code, platform, capability, supported, notes
)
select
  'zernio',
  platforms.platform,
  caps.capability,
  caps.supported,
  caps.notes
from (values
  ('bluesky'),
  ('discord'),
  ('facebook'),
  ('googlebusiness'),
  ('instagram'),
  ('linkedin'),
  ('mastodon'),
  ('pinterest'),
  ('reddit'),
  ('telegram'),
  ('threads'),
  ('tiktok'),
  ('twitter'),
  ('youtube')
) as platforms(platform)
cross join (values
  ('connect', true,
   'Zernio OAuth connect endpoint returns a profile-scoped URL.'),
  ('publish_now', true,
   'Zernio publish endpoint supports immediate publishing.'),
  ('schedule', true,
   'Zernio publish endpoint supports a future scheduled time.'),
  ('edit', false,
   'Editing an existing provider post is not implemented.'),
  ('delete', false,
   'Deleting or cancelling a provider post is not implemented.'),
  ('media_image', true,
   'Presigned media upload accepts images; platform rules still apply.'),
  ('media_video', true,
   'Presigned media upload accepts video; platform rules still apply.'),
  ('analytics', true,
   'Provider analytics endpoint returns post metrics.'),
  ('inbox', false,
   'Inbox is not implemented in the current adapter.'),
  ('comments', false,
   'Comment management is not implemented in the current adapter.'),
  ('ads', false,
   'Advertising is not exposed by the current provider integration.'),
  ('targeting', false,
   'Audience targeting is not exposed by the current provider integration.'),
  ('drafts', false,
   'Drafts are not implemented; posts publish or schedule on submit.')
) as caps(capability, supported, notes)
on conflict (provider_code, platform, capability) do nothing;


-- ---------------------------------------------------------------------------
-- 2. Entitlement catalog
--    A subscription is not an entitlement: these codes gate features
--    independently. seeded defaults are 'off'; plans grant the actual values.
-- ---------------------------------------------------------------------------

insert into public.entitlements (code, name, description, kind, default_value)
values
  ('connected_accounts', 'Connected accounts',
   'Maximum number of connected social accounts per workspace.',
   'limit', '0'::jsonb),
  ('ai_assistant', 'AI Assistant',
   'Human-in-the-loop AI assistance.', 'boolean', 'false'::jsonb),
  ('ai_growth', 'AI Growth',
   'Permission-controlled autonomous growth workflows.', 'boolean', 'false'::jsonb),
  ('autonomous_agents', 'Autonomous agents',
   'Managed autonomous agent executions.', 'boolean', 'false'::jsonb),
  ('ai_models', 'AI models',
   'Access to additional configurable AI models.', 'boolean', 'false'::jsonb),
  ('mcp', 'MCP',
   'Model Context Protocol client access.', 'boolean', 'false'::jsonb),
  ('workflows', 'Workflows',
   'Multi-step automation/workflow definitions.', 'boolean', 'false'::jsonb),
  ('analytics', 'Analytics',
   'Analytics dashboards and reports.', 'boolean', 'false'::jsonb),
  ('inbox', 'Inbox',
   'Unified comments/messages inbox.', 'boolean', 'false'::jsonb),
  ('extra_ai_usage', 'Extra AI usage',
   'Additional AI usage allowance beyond the plan baseline.',
   'limit', '0'::jsonb)
on conflict (code) do update
set name = excluded.name,
    description = excluded.description,
    kind = excluded.kind,
    default_value = excluded.default_value;


-- ---------------------------------------------------------------------------
-- 3. AI provider/model catalog (OpenAI is the initial embedding provider)
-- ---------------------------------------------------------------------------

insert into public.ai_providers (
  code, name, provider_type, base_url, is_active, config, credential_ref
)
values (
  'openai',
  'OpenAI',
  'openai',
  null,
  true,
  '{"notes": "Initial provider. Model names and dimensions are data, not schema."}'::jsonb,
  'openai_api_key'
)
on conflict (code) do update
set name = excluded.name,
    provider_type = excluded.provider_type,
    is_active = excluded.is_active,
    config = excluded.config,
    credential_ref = excluded.credential_ref;

insert into public.ai_models (
  provider_code, model_key, display_name, modality, dimensions, max_tokens,
  cost_per_1k_input, cost_per_1k_output, is_active, metadata
)
values
  ('openai', 'gpt-4o-mini', 'GPT-4o mini', 'text', null, 16384,
   0.00015, 0.0006, true,
   '{"example_pricing": true, "notes": "Example cost values; billing reads them as data."}'::jsonb),
  ('openai', 'text-embedding-3-small', 'Text Embedding 3 Small', 'embedding', 1536, null,
   0.00002, null, true,
   '{"example_pricing": true, "notes": "Initial 1536-dimension embedding model."}'::jsonb)
on conflict (provider_code, model_key) do update
set display_name = excluded.display_name,
    modality = excluded.modality,
    dimensions = excluded.dimensions,
    max_tokens = excluded.max_tokens,
    cost_per_1k_input = excluded.cost_per_1k_input,
    cost_per_1k_output = excluded.cost_per_1k_output,
    is_active = excluded.is_active,
    metadata = excluded.metadata;


-- ---------------------------------------------------------------------------
-- 4. Plans and plan features
--    Names, prices and limits are catalog DATA. Nothing below is encoded in
--    application logic; entitlements are evaluated by has_entitlement().
-- ---------------------------------------------------------------------------

insert into public.plans (
  code, name, description, billing_interval, currency, price_amount,
  is_active, sort_order, metadata
)
values
  ('starter', 'Starter', 'For individuals getting started.', 'monthly', 'USD', 0,
   true, 1,
   '{
     "example_price": true,
     "features": {
       "connected_accounts": 3,
       "ai_assistant": true,
       "ai_growth": false,
       "autonomous_agents": false,
       "ai_models": "basic",
       "mcp": false,
       "workflows": false,
       "analytics": true,
       "inbox": true,
       "extra_ai_usage": 0
     }
   }'::jsonb),
  ('growth', 'Growth', 'For growing creators and small teams.', 'monthly', 'USD', 49,
   true, 2,
   '{
     "example_price": true,
     "features": {
       "connected_accounts": 15,
       "ai_assistant": true,
       "ai_growth": true,
       "autonomous_agents": false,
       "ai_models": "standard",
       "mcp": true,
       "workflows": true,
       "analytics": true,
       "inbox": true,
       "extra_ai_usage": 100000
     }
   }'::jsonb),
  ('agency', 'Agency', 'For agencies managing many workspaces.', 'monthly', 'USD', 199,
   true, 3,
   '{
     "example_price": true,
     "features": {
       "connected_accounts": 100,
       "ai_assistant": true,
       "ai_growth": true,
       "autonomous_agents": true,
       "ai_models": "all",
       "mcp": true,
       "workflows": true,
       "analytics": true,
       "inbox": true,
       "extra_ai_usage": 1000000
     }
   }'::jsonb)
on conflict (code) do update
set name = excluded.name,
    description = excluded.description,
    billing_interval = excluded.billing_interval,
    currency = excluded.currency,
    price_amount = excluded.price_amount,
    is_active = excluded.is_active,
    sort_order = excluded.sort_order,
    metadata = excluded.metadata;

-- Denormalized, queryable view of the same feature data (no code constants).
insert into public.plan_features (plan_id, feature_key, value, description)
select p.id, f.feature_key, f.value, f.description
from public.plans p
cross join (values
  ('connected_accounts', '{"limit": 3}'::jsonb, 'Connected account limit.'),
  ('ai_assistant', '{"enabled": true}'::jsonb, 'Human-in-the-loop AI.'),
  ('ai_growth', '{"enabled": false}'::jsonb, 'Autonomous growth workflows.'),
  ('autonomous_agents', '{"enabled": false}'::jsonb, 'Autonomous agents.'),
  ('ai_models', '{"tier": "basic"}'::jsonb, 'AI model access tier.'),
  ('mcp', '{"enabled": false}'::jsonb, 'MCP access.'),
  ('workflows', '{"enabled": false}'::jsonb, 'Workflow definitions.'),
  ('analytics', '{"enabled": true}'::jsonb, 'Analytics access.'),
  ('inbox', '{"enabled": true}'::jsonb, 'Inbox access.'),
  ('extra_ai_usage', '{"tokens": 0}'::jsonb, 'Extra AI usage allowance.')
) as f(feature_key, value, description)
where p.code = 'starter'
on conflict (plan_id, feature_key) do update
set value = excluded.value, description = excluded.description;

insert into public.plan_features (plan_id, feature_key, value, description)
select p.id, f.feature_key, f.value, f.description
from public.plans p
cross join (values
  ('connected_accounts', '{"limit": 15}'::jsonb, 'Connected account limit.'),
  ('ai_assistant', '{"enabled": true}'::jsonb, 'Human-in-the-loop AI.'),
  ('ai_growth', '{"enabled": true}'::jsonb, 'Autonomous growth workflows.'),
  ('autonomous_agents', '{"enabled": false}'::jsonb, 'Autonomous agents.'),
  ('ai_models', '{"tier": "standard"}'::jsonb, 'AI model access tier.'),
  ('mcp', '{"enabled": true}'::jsonb, 'MCP access.'),
  ('workflows', '{"enabled": true}'::jsonb, 'Workflow definitions.'),
  ('analytics', '{"enabled": true}'::jsonb, 'Analytics access.'),
  ('inbox', '{"enabled": true}'::jsonb, 'Inbox access.'),
  ('extra_ai_usage', '{"tokens": 100000}'::jsonb, 'Extra AI usage allowance.')
) as f(feature_key, value, description)
where p.code = 'growth'
on conflict (plan_id, feature_key) do update
set value = excluded.value, description = excluded.description;

insert into public.plan_features (plan_id, feature_key, value, description)
select p.id, f.feature_key, f.value, f.description
from public.plans p
cross join (values
  ('connected_accounts', '{"limit": 100}'::jsonb, 'Connected account limit.'),
  ('ai_assistant', '{"enabled": true}'::jsonb, 'Human-in-the-loop AI.'),
  ('ai_growth', '{"enabled": true}'::jsonb, 'Autonomous growth workflows.'),
  ('autonomous_agents', '{"enabled": true}'::jsonb, 'Autonomous agents.'),
  ('ai_models', '{"tier": "all"}'::jsonb, 'AI model access tier.'),
  ('mcp', '{"enabled": true}'::jsonb, 'MCP access.'),
  ('workflows', '{"enabled": true}'::jsonb, 'Workflow definitions.'),
  ('analytics', '{"enabled": true}'::jsonb, 'Analytics access.'),
  ('inbox', '{"enabled": true}'::jsonb, 'Inbox access.'),
  ('extra_ai_usage', '{"tokens": 1000000}'::jsonb, 'Extra AI usage allowance.')
) as f(feature_key, value, description)
where p.code = 'agency'
on conflict (plan_id, feature_key) do update
set value = excluded.value, description = excluded.description;


-- ---------------------------------------------------------------------------
-- 5. Role permissions (defensive re-seed; identity migration owns this table)
-- ---------------------------------------------------------------------------

insert into public.role_permissions (role, permission, description)
values
  ('owner', 'workspace:read', 'View workspace data'),
  ('owner', 'workspace:write', 'Edit workspace settings'),
  ('owner', 'posts:publish', 'Publish posts'),
  ('owner', 'posts:approve', 'Approve posts'),
  ('owner', 'team:manage', 'Manage members and invitations'),
  ('owner', 'billing:manage', 'Manage billing and subscription'),
  ('owner', 'mcp:use', 'Use MCP integrations'),
  ('owner', 'ai:use', 'Use AI features'),
  ('owner', 'analytics:read', 'View analytics'),
  ('owner', 'inbox:read', 'View the inbox'),
  ('admin', 'workspace:read', 'View workspace data'),
  ('admin', 'workspace:write', 'Edit workspace settings'),
  ('admin', 'posts:publish', 'Publish posts'),
  ('admin', 'posts:approve', 'Approve posts'),
  ('admin', 'team:manage', 'Manage members and invitations'),
  ('admin', 'mcp:use', 'Use MCP integrations'),
  ('admin', 'ai:use', 'Use AI features'),
  ('admin', 'analytics:read', 'View analytics'),
  ('admin', 'inbox:read', 'View the inbox'),
  ('member', 'workspace:read', 'View workspace data'),
  ('member', 'workspace:write', 'Edit workspace content'),
  ('member', 'posts:publish', 'Publish posts'),
  ('member', 'posts:approve', 'Approve posts'),
  ('member', 'ai:use', 'Use AI features'),
  ('member', 'analytics:read', 'View analytics'),
  ('member', 'inbox:read', 'View the inbox'),
  ('restricted', 'workspace:read', 'View workspace data'),
  ('restricted', 'inbox:read', 'View the inbox')
on conflict (role, permission) do update
set description = excluded.description;


-- ---------------------------------------------------------------------------
-- 6. Job definitions (limits/backoff are catalog data)
-- ---------------------------------------------------------------------------

insert into public.job_definitions (
  name, queue, concurrency, max_attempts, backoff_seconds, timeout_seconds,
  is_active, metadata
)
values
  ('publish_social_post', 'publishing', 4, 5, 60, 300, true,
   '{"description": "Publish a queued post through the configured provider."}'::jsonb),
  ('sync_provider_status', 'publishing', 4, 3, 30, 120, true,
   '{"description": "Reconcile remote post state with the local ledger."}'::jsonb),
  ('refresh_social_tokens', 'connections', 1, 3, 300, 120, true,
   '{"description": "Refresh expiring provider tokens."}'::jsonb),
  ('collect_analytics', 'analytics', 2, 3, 120, 300, true,
   '{"description": "Collect post analytics snapshots."}'::jsonb),
  ('fetch_rss_feed', 'content', 2, 3, 120, 120, true,
   '{"description": "Poll an RSS feed for new items."}'::jsonb),
  ('poll_repurposing', 'content', 2, 3, 120, 300, true,
   '{"description": "Advance repurposing jobs."}'::jsonb),
  ('generate_embeddings', 'ai', 2, 4, 30, 300, true,
   '{"description": "Embed knowledge chunks via the configured model."}'::jsonb),
  ('dispatch_webhook', 'webhooks', 4, 3, 60, 60, true,
   '{"description": "Deliver signed outbound webhook payloads."}'::jsonb),
  ('cleanup_media', 'maintenance', 1, 2, 300, 300, true,
   '{"description": "Clean up expired R2 artifacts and incomplete uploads."}'::jsonb)
on conflict (name) do update
set queue = excluded.queue,
    concurrency = excluded.concurrency,
    max_attempts = excluded.max_attempts,
    backoff_seconds = excluded.backoff_seconds,
    timeout_seconds = excluded.timeout_seconds,
    is_active = excluded.is_active,
    metadata = excluded.metadata;


-- ---------------------------------------------------------------------------
-- 7. R2 bucket allow-list (backend-only; no Supabase Storage buckets)
-- ---------------------------------------------------------------------------

insert into private.storage_bucket_config (bucket_name, visibility, is_active, description)
values
  ('simplixin-media-private', 'private', true,
   'Default private R2 bucket for workspace media'),
  ('simplixin-media-public', 'public', true,
   'Default public R2 bucket for shareable media')
on conflict (bucket_name) do update
set visibility = excluded.visibility,
    is_active = excluded.is_active,
    description = excluded.description;

-- Knowledge source types are enforced by the check constraint on
-- public.knowledge_sources.source_type; there is no source-type table to seed.
