-- Simplixin content domain: provider-independent content, labels, notes, RSS,
-- repurposing, and global changelog tables.
--
-- Assumptions (kept explicit so they are easy to revisit):
--   * public.is_workspace_member(uuid) / public.is_workspace_admin(uuid) take a
--     workspace_id and check membership of the calling public.app_current_user_id().
--   * public.workspaces, public.workspace_members, public.social_accounts,
--     public.social_posts, public.media_assets and the migration-06 media tables
--     already exist (this file only references them).
--   * Child/junction tables keep the explicit composite primary keys from the
--     spec, but still carry workspace_id, created_at and updated_at so that RLS
--     is uniform across the domain. A surrogate id is added only where the spec
--     did not define a composite key.
--   * Reference/config tables (idea_stages, labels, signatures, rss_collections)
--     are admin-managed; the remaining workspace tables are member-managed.
--   * Enum-like free-text columns for which the spec did not list values
--     (content_ideas.status, repurposing_items.status) get a conservative check.

-- ============================================================================
-- 1. brands
-- ============================================================================
create table public.brands (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  name text not null,
  website text,
  description text,
  tone text,
  voice_notes text,
  voice_traits jsonb not null default '{}'::jsonb,
  primary_color text,
  background_color text,
  text_color text,
  font text,
  image_style text,
  content_language text,
  logo_media_id uuid,
  metadata jsonb not null default '{}'::jsonb,
  is_default boolean not null default false,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint brands_name_length check (char_length(name) between 1 and 200)
);

create index if not exists brands_workspace_default_idx
  on public.brands (workspace_id, is_default desc, created_at desc);
create index if not exists brands_workspace_name_idx
  on public.brands (workspace_id, name);

alter table public.brands enable row level security;
revoke all on public.brands from public, anon, authenticated;
grant select, insert, update, delete on public.brands to authenticated;
grant all on public.brands to service_role;

create policy brands_select on public.brands for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy brands_insert on public.brands for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy brands_update on public.brands for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy brands_delete on public.brands for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 2. products_services
-- ============================================================================
create table public.products_services (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  brand_id uuid references public.brands (id) on delete set null,
  name text not null,
  description text,
  price numeric,
  currency text,
  url text,
  media_ids jsonb not null default '[]'::jsonb,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint products_services_name_length check (char_length(name) between 1 and 200)
);

create index if not exists products_services_workspace_brand_idx
  on public.products_services (workspace_id, brand_id);
create index if not exists products_services_workspace_name_idx
  on public.products_services (workspace_id, name);

alter table public.products_services enable row level security;
revoke all on public.products_services from public, anon, authenticated;
grant select, insert, update, delete on public.products_services to authenticated;
grant all on public.products_services to service_role;

create policy products_services_select on public.products_services for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy products_services_insert on public.products_services for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy products_services_update on public.products_services for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy products_services_delete on public.products_services for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 3. campaigns
-- ============================================================================
create table public.campaigns (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  name text not null,
  description text,
  goal text,
  status text not null default 'draft'
    check (status in ('draft', 'active', 'paused', 'completed', 'archived')),
  starts_at timestamptz,
  ends_at timestamptz,
  budget numeric,
  currency text,
  brief text,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint campaigns_name_length check (char_length(name) between 1 and 200)
);

create index if not exists campaigns_workspace_status_idx
  on public.campaigns (workspace_id, status, created_at desc);
create index if not exists campaigns_workspace_starts_idx
  on public.campaigns (workspace_id, starts_at);

alter table public.campaigns enable row level security;
revoke all on public.campaigns from public, anon, authenticated;
grant select, insert, update, delete on public.campaigns to authenticated;
grant all on public.campaigns to service_role;

create policy campaigns_select on public.campaigns for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy campaigns_insert on public.campaigns for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy campaigns_update on public.campaigns for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy campaigns_delete on public.campaigns for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 4. strategies
-- ============================================================================
create table public.strategies (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  campaign_id uuid references public.campaigns (id) on delete set null,
  name text not null,
  summary text,
  target_audience jsonb not null default '{}'::jsonb,
  pillars jsonb not null default '[]'::jsonb,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint strategies_name_length check (char_length(name) between 1 and 200)
);

create index if not exists strategies_workspace_campaign_idx
  on public.strategies (workspace_id, campaign_id);
create index if not exists strategies_workspace_created_idx
  on public.strategies (workspace_id, created_at desc);

alter table public.strategies enable row level security;
revoke all on public.strategies from public, anon, authenticated;
grant select, insert, update, delete on public.strategies to authenticated;
grant all on public.strategies to service_role;

create policy strategies_select on public.strategies for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy strategies_insert on public.strategies for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy strategies_update on public.strategies for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy strategies_delete on public.strategies for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 6. idea_stages (created before content_ideas so the FK can be added below)
-- ============================================================================
create table public.idea_stages (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  name text not null,
  position int not null default 0,
  color text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint idea_stages_workspace_name_key unique (workspace_id, name)
);

create index if not exists idea_stages_workspace_position_idx
  on public.idea_stages (workspace_id, position);

alter table public.idea_stages enable row level security;
revoke all on public.idea_stages from public, anon, authenticated;
grant select on public.idea_stages to authenticated;
grant all on public.idea_stages to service_role;

create policy idea_stages_select on public.idea_stages for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy idea_stages_insert on public.idea_stages for insert to authenticated
  with check (public.is_workspace_admin(workspace_id));
create policy idea_stages_update on public.idea_stages for update to authenticated
  using (public.is_workspace_admin(workspace_id))
  with check (public.is_workspace_admin(workspace_id));
create policy idea_stages_delete on public.idea_stages for delete to authenticated
  using (public.is_workspace_admin(workspace_id));

-- ============================================================================
-- 5. content_ideas
-- ============================================================================
create table public.content_ideas (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  campaign_id uuid references public.campaigns (id) on delete set null,
  strategy_id uuid references public.strategies (id) on delete set null,
  stage_id uuid, -- FK to public.idea_stages added after both tables exist
  title text not null,
  body text,
  media jsonb not null default '[]'::jsonb,
  position int not null default 0,
  status text not null default 'draft'
    check (status in ('draft', 'todo', 'in_progress', 'done', 'published', 'archived')),
  created_by uuid default public.app_current_user_id(),
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint content_ideas_title_length check (char_length(title) between 1 and 500)
);

create index if not exists content_ideas_workspace_stage_position_idx
  on public.content_ideas (workspace_id, stage_id, position);
create index if not exists content_ideas_workspace_status_idx
  on public.content_ideas (workspace_id, status, created_at desc);
create index if not exists content_ideas_workspace_campaign_idx
  on public.content_ideas (workspace_id, campaign_id);

alter table public.content_ideas enable row level security;
revoke all on public.content_ideas from public, anon, authenticated;
grant select, insert, update, delete on public.content_ideas to authenticated;
grant all on public.content_ideas to service_role;

create policy content_ideas_select on public.content_ideas for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy content_ideas_insert on public.content_ideas for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy content_ideas_update on public.content_ideas for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy content_ideas_delete on public.content_ideas for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- Deferred FK: content_ideas.stage_id -> idea_stages.id
alter table public.content_ideas
  add constraint content_ideas_stage_id_fkey
  foreign key (stage_id) references public.idea_stages (id) on delete set null;

-- ============================================================================
-- 7. content_templates
-- ============================================================================
create table public.content_templates (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  created_by uuid default public.app_current_user_id(),
  visibility text not null default 'personal'
    check (visibility in ('personal', 'workspace', 'library')),
  emoji text,
  title text not null,
  description text,
  body text,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint content_templates_title_length check (char_length(title) between 1 and 300)
);

create index if not exists content_templates_workspace_visibility_idx
  on public.content_templates (workspace_id, visibility, created_at desc);
create index if not exists content_templates_workspace_creator_idx
  on public.content_templates (workspace_id, created_by);

alter table public.content_templates enable row level security;
revoke all on public.content_templates from public, anon, authenticated;
grant select, insert, update, delete on public.content_templates to authenticated;
grant all on public.content_templates to service_role;

create policy content_templates_select on public.content_templates for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy content_templates_insert on public.content_templates for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy content_templates_update on public.content_templates for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy content_templates_delete on public.content_templates for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 8. content_posts
-- ============================================================================
create table public.content_posts (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  campaign_id uuid references public.campaigns (id) on delete set null,
  title text,
  body text,
  status text not null default 'draft'
    check (status in ('draft', 'scheduled', 'published', 'archived')),
  scheduled_at timestamptz,
  published_at timestamptz,
  created_by uuid default public.app_current_user_id(),
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create index if not exists content_posts_workspace_status_idx
  on public.content_posts (workspace_id, status, created_at desc);
create index if not exists content_posts_workspace_scheduled_idx
  on public.content_posts (workspace_id, scheduled_at);
create index if not exists content_posts_workspace_campaign_idx
  on public.content_posts (workspace_id, campaign_id);

alter table public.content_posts enable row level security;
revoke all on public.content_posts from public, anon, authenticated;
grant select, insert, update, delete on public.content_posts to authenticated;
grant all on public.content_posts to service_role;

create policy content_posts_select on public.content_posts for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy content_posts_insert on public.content_posts for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy content_posts_update on public.content_posts for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy content_posts_delete on public.content_posts for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 9. content_post_publications
-- ============================================================================
create table public.content_post_publications (
  content_post_id uuid not null references public.content_posts (id) on delete cascade,
  social_post_id uuid not null references public.social_posts (id) on delete cascade,
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (content_post_id, social_post_id)
);

create index if not exists content_post_publications_workspace_post_idx
  on public.content_post_publications (workspace_id, content_post_id);
create index if not exists content_post_publications_workspace_social_idx
  on public.content_post_publications (workspace_id, social_post_id);

alter table public.content_post_publications enable row level security;
revoke all on public.content_post_publications from public, anon, authenticated;
grant select, insert, update, delete on public.content_post_publications to authenticated;
grant all on public.content_post_publications to service_role;

create policy content_post_publications_select on public.content_post_publications for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy content_post_publications_insert on public.content_post_publications for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy content_post_publications_update on public.content_post_publications for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy content_post_publications_delete on public.content_post_publications for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 10. labels (soft-delete)
-- ============================================================================
create table public.labels (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  name text not null,
  color text check (color ~ '^#[0-9A-Fa-f]{6}$'),
  deleted_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create unique index labels_workspace_name_key
  on public.labels (workspace_id, name) where (deleted_at is null);

create index if not exists labels_workspace_deleted_idx
  on public.labels (workspace_id, deleted_at);

alter table public.labels enable row level security;
revoke all on public.labels from public, anon, authenticated;
grant select, insert, update, delete on public.labels to authenticated;
grant all on public.labels to service_role;

create policy labels_select on public.labels for select to authenticated
  using (public.is_workspace_member(workspace_id) and deleted_at is null);
create policy labels_insert on public.labels for insert to authenticated
  with check (public.is_workspace_admin(workspace_id) and deleted_at is null);
create policy labels_update on public.labels for update to authenticated
  using (public.is_workspace_admin(workspace_id) and deleted_at is null)
  with check (public.is_workspace_admin(workspace_id));
create policy labels_delete on public.labels for delete to authenticated
  using (public.is_workspace_admin(workspace_id));

-- ============================================================================
-- 11. content_labels
-- ============================================================================
create table public.content_labels (
  content_type text not null
    check (content_type in ('content_post', 'content_idea', 'social_post')),
  content_id uuid not null,
  label_id uuid not null references public.labels (id) on delete cascade,
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (content_type, content_id, label_id)
);

create index if not exists content_labels_workspace_target_idx
  on public.content_labels (workspace_id, content_type, content_id);
create index if not exists content_labels_workspace_label_idx
  on public.content_labels (workspace_id, label_id);

alter table public.content_labels enable row level security;
revoke all on public.content_labels from public, anon, authenticated;
grant select, insert, update, delete on public.content_labels to authenticated;
grant all on public.content_labels to service_role;

create policy content_labels_select on public.content_labels for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy content_labels_insert on public.content_labels for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy content_labels_update on public.content_labels for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy content_labels_delete on public.content_labels for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 12. signatures (soft-delete)
-- ============================================================================
create table public.signatures (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  name text not null,
  content text,
  deleted_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create unique index signatures_workspace_name_key
  on public.signatures (workspace_id, name) where (deleted_at is null);

create index if not exists signatures_workspace_deleted_idx
  on public.signatures (workspace_id, deleted_at);

alter table public.signatures enable row level security;
revoke all on public.signatures from public, anon, authenticated;
grant select, insert, update, delete on public.signatures to authenticated;
grant all on public.signatures to service_role;

create policy signatures_select on public.signatures for select to authenticated
  using (public.is_workspace_member(workspace_id) and deleted_at is null);
create policy signatures_insert on public.signatures for insert to authenticated
  with check (public.is_workspace_admin(workspace_id) and deleted_at is null);
create policy signatures_update on public.signatures for update to authenticated
  using (public.is_workspace_admin(workspace_id) and deleted_at is null)
  with check (public.is_workspace_admin(workspace_id));
create policy signatures_delete on public.signatures for delete to authenticated
  using (public.is_workspace_admin(workspace_id));

-- ============================================================================
-- 13. post_notes
-- ============================================================================
create table public.post_notes (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  target_type text not null check (target_type in ('content_post', 'social_post')),
  target_id uuid not null,
  author_id uuid default public.app_current_user_id(),
  body text,
  parent_note_id uuid references public.post_notes (id) on delete cascade,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create index if not exists post_notes_workspace_target_created_idx
  on public.post_notes (workspace_id, target_type, target_id, created_at);
create index if not exists post_notes_workspace_parent_idx
  on public.post_notes (workspace_id, parent_note_id);

alter table public.post_notes enable row level security;
revoke all on public.post_notes from public, anon, authenticated;
grant select, insert, update, delete on public.post_notes to authenticated;
grant all on public.post_notes to service_role;

create policy post_notes_select on public.post_notes for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy post_notes_insert on public.post_notes for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy post_notes_update on public.post_notes for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy post_notes_delete on public.post_notes for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 14. post_note_reactions
-- ============================================================================
create table public.post_note_reactions (
  note_id uuid not null references public.post_notes (id) on delete cascade,
  user_id uuid not null default public.app_current_user_id(),
  emoji text not null,
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (note_id, user_id, emoji)
);

create index if not exists post_note_reactions_workspace_note_idx
  on public.post_note_reactions (workspace_id, note_id);

alter table public.post_note_reactions enable row level security;
revoke all on public.post_note_reactions from public, anon, authenticated;
grant select, insert, update, delete on public.post_note_reactions to authenticated;
grant all on public.post_note_reactions to service_role;

create policy post_note_reactions_select on public.post_note_reactions for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy post_note_reactions_insert on public.post_note_reactions for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy post_note_reactions_update on public.post_note_reactions for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy post_note_reactions_delete on public.post_note_reactions for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 15. post_note_mentions
-- ============================================================================
create table public.post_note_mentions (
  note_id uuid not null references public.post_notes (id) on delete cascade,
  user_id uuid not null,
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (note_id, user_id)
);

create index if not exists post_note_mentions_workspace_user_idx
  on public.post_note_mentions (workspace_id, user_id);

alter table public.post_note_mentions enable row level security;
revoke all on public.post_note_mentions from public, anon, authenticated;
grant select, insert, update, delete on public.post_note_mentions to authenticated;
grant all on public.post_note_mentions to service_role;

create policy post_note_mentions_select on public.post_note_mentions for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy post_note_mentions_insert on public.post_note_mentions for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy post_note_mentions_update on public.post_note_mentions for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy post_note_mentions_delete on public.post_note_mentions for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 17. rss_collections (created before rss_feeds so the FK can be added below)
-- ============================================================================
create table public.rss_collections (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  name text not null,
  position int not null default 0,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint rss_collections_workspace_name_key unique (workspace_id, name)
);

create index if not exists rss_collections_workspace_position_idx
  on public.rss_collections (workspace_id, position);

alter table public.rss_collections enable row level security;
revoke all on public.rss_collections from public, anon, authenticated;
grant select on public.rss_collections to authenticated;
grant all on public.rss_collections to service_role;

create policy rss_collections_select on public.rss_collections for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy rss_collections_insert on public.rss_collections for insert to authenticated
  with check (public.is_workspace_admin(workspace_id));
create policy rss_collections_update on public.rss_collections for update to authenticated
  using (public.is_workspace_admin(workspace_id))
  with check (public.is_workspace_admin(workspace_id));
create policy rss_collections_delete on public.rss_collections for delete to authenticated
  using (public.is_workspace_admin(workspace_id));

-- ============================================================================
-- 16. rss_feeds
-- ============================================================================
create table public.rss_feeds (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  collection_id uuid, -- FK to public.rss_collections added after both tables exist
  url text not null,
  url_hash text not null,
  format text not null default 'rss' check (format in ('rss', 'atom', 'json')),
  title text,
  custom_title text,
  site_url text,
  icon_url text,
  last_fetched_at timestamptz,
  last_succeeded_at timestamptz,
  next_fetch_at timestamptz,
  refresh_requested_at timestamptz,
  consecutive_failures int not null default 0,
  last_error text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint rss_feeds_workspace_url_hash_key unique (workspace_id, url_hash)
);

create index if not exists rss_feeds_workspace_next_fetch_idx
  on public.rss_feeds (workspace_id, next_fetch_at);
create index if not exists rss_feeds_workspace_collection_idx
  on public.rss_feeds (workspace_id, collection_id);
create index if not exists rss_feeds_workspace_refresh_idx
  on public.rss_feeds (workspace_id, refresh_requested_at);

alter table public.rss_feeds enable row level security;
revoke all on public.rss_feeds from public, anon, authenticated;
grant select, insert, update, delete on public.rss_feeds to authenticated;
grant all on public.rss_feeds to service_role;

create policy rss_feeds_select on public.rss_feeds for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy rss_feeds_insert on public.rss_feeds for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy rss_feeds_update on public.rss_feeds for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy rss_feeds_delete on public.rss_feeds for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- Deferred FK: rss_feeds.collection_id -> rss_collections.id
alter table public.rss_feeds
  add constraint rss_feeds_collection_id_fkey
  foreign key (collection_id) references public.rss_collections (id) on delete set null;

-- ============================================================================
-- 18. rss_feed_items
-- ============================================================================
create table public.rss_feed_items (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  rss_feed_id uuid not null references public.rss_feeds (id) on delete cascade,
  guid_hash text not null,
  title text,
  url text,
  excerpt text,
  image_url text,
  author text,
  published_at timestamptz,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint rss_feed_items_feed_guid_key unique (rss_feed_id, guid_hash)
);

create index if not exists rss_feed_items_workspace_published_idx
  on public.rss_feed_items (workspace_id, published_at desc);
create index if not exists rss_feed_items_feed_published_idx
  on public.rss_feed_items (rss_feed_id, published_at desc);

alter table public.rss_feed_items enable row level security;
revoke all on public.rss_feed_items from public, anon, authenticated;
grant select, insert, update, delete on public.rss_feed_items to authenticated;
grant all on public.rss_feed_items to service_role;

create policy rss_feed_items_select on public.rss_feed_items for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy rss_feed_items_insert on public.rss_feed_items for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy rss_feed_items_update on public.rss_feed_items for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy rss_feed_items_delete on public.rss_feed_items for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 19. repurposing_workflows
-- ============================================================================
create table public.repurposing_workflows (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  source_account_id uuid not null references public.social_accounts (id) on delete cascade,
  source_format text not null,
  publish_mode text not null default 'draft'
    check (publish_mode in ('draft', 'publish', 'schedule')),
  destinations jsonb not null default '[]'::jsonb,
  status text not null default 'draft'
    check (status in ('draft', 'active', 'paused', 'disabled', 'error')),
  paused_reason text,
  activated_at timestamptz,
  last_polled_at timestamptz,
  next_poll_at timestamptz,
  last_error text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint repurposing_workflows_source_key
    unique (workspace_id, source_account_id, source_format)
);

create index if not exists repurposing_workflows_workspace_status_idx
  on public.repurposing_workflows (workspace_id, status, created_at desc);
create index if not exists repurposing_workflows_workspace_next_poll_idx
  on public.repurposing_workflows (workspace_id, next_poll_at);

alter table public.repurposing_workflows enable row level security;
revoke all on public.repurposing_workflows from public, anon, authenticated;
grant select, insert, update, delete on public.repurposing_workflows to authenticated;
grant all on public.repurposing_workflows to service_role;

create policy repurposing_workflows_select on public.repurposing_workflows for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy repurposing_workflows_insert on public.repurposing_workflows for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy repurposing_workflows_update on public.repurposing_workflows for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy repurposing_workflows_delete on public.repurposing_workflows for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 20. repurposing_items
-- ============================================================================
create table public.repurposing_items (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  workflow_id uuid not null references public.repurposing_workflows (id) on delete cascade,
  source_media_id text not null,
  source_permalink text,
  source_created_at timestamptz,
  status text not null default 'pending'
    check (status in ('pending', 'processing', 'drafted', 'published', 'skipped', 'failed')),
  reason text,
  error text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint repurposing_items_workflow_media_key unique (workflow_id, source_media_id)
);

create index if not exists repurposing_items_workflow_status_idx
  on public.repurposing_items (workflow_id, status, created_at desc);
create index if not exists repurposing_items_workspace_status_idx
  on public.repurposing_items (workspace_id, status);

alter table public.repurposing_items enable row level security;
revoke all on public.repurposing_items from public, anon, authenticated;
grant select, insert, update, delete on public.repurposing_items to authenticated;
grant all on public.repurposing_items to service_role;

create policy repurposing_items_select on public.repurposing_items for select to authenticated
  using (public.is_workspace_member(workspace_id));
create policy repurposing_items_insert on public.repurposing_items for insert to authenticated
  with check (public.is_workspace_member(workspace_id));
create policy repurposing_items_update on public.repurposing_items for update to authenticated
  using (public.is_workspace_member(workspace_id))
  with check (public.is_workspace_member(workspace_id));
create policy repurposing_items_delete on public.repurposing_items for delete to authenticated
  using (public.is_workspace_member(workspace_id));

-- ============================================================================
-- 21. changelog_entries (global, not workspace scoped)
-- ============================================================================
create table public.changelog_entries (
  id uuid primary key default public.new_id(),
  slug text not null,
  title text not null,
  tags jsonb not null default '[]'::jsonb,
  body text,
  published_on date,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint changelog_entries_slug_key unique (slug)
);

create index if not exists changelog_entries_published_idx
  on public.changelog_entries (published_on desc, created_at desc);

alter table public.changelog_entries enable row level security;
revoke all on public.changelog_entries from public, anon, authenticated;
grant select on public.changelog_entries to authenticated;
grant all on public.changelog_entries to service_role;

create policy changelog_entries_select on public.changelog_entries for select to authenticated
  using (true);

-- ============================================================================
-- 22. changelog_entry_views (global; users manage only their own view/reaction)
-- ============================================================================
create table public.changelog_entry_views (
  entry_id uuid not null references public.changelog_entries (id) on delete cascade,
  user_id uuid not null default public.app_current_user_id(),
  reaction text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (entry_id, user_id)
);

create index if not exists changelog_entry_views_user_idx
  on public.changelog_entry_views (user_id);

alter table public.changelog_entry_views enable row level security;
revoke all on public.changelog_entry_views from public, anon, authenticated;
grant select, insert, update, delete on public.changelog_entry_views to authenticated;
grant all on public.changelog_entry_views to service_role;

create policy changelog_entry_views_select on public.changelog_entry_views for select to authenticated
  using (user_id = (select public.app_current_user_id()));
create policy changelog_entry_views_insert on public.changelog_entry_views for insert to authenticated
  with check (user_id = (select public.app_current_user_id()));
create policy changelog_entry_views_update on public.changelog_entry_views for update to authenticated
  using (user_id = (select public.app_current_user_id()))
  with check (user_id = (select public.app_current_user_id()));
create policy changelog_entry_views_delete on public.changelog_entry_views for delete to authenticated
  using (user_id = (select public.app_current_user_id()));

-- ============================================================================
-- 23. RPC: create_default_idea_stages
-- ============================================================================
create or replace function public.create_default_idea_stages(p_workspace uuid)
returns void
language plpgsql
security definer
set search_path = ''
as $$
begin
  if not public.is_workspace_member(p_workspace) then
    raise exception 'Caller is not a member of workspace %', p_workspace;
  end if;

  insert into public.idea_stages (workspace_id, name, position, color)
  values
    (p_workspace, 'todo',        0, '#eab308'),
    (p_workspace, 'in_progress', 1, '#3b82f6'),
    (p_workspace, 'done',        2, '#22c55e')
  on conflict (workspace_id, name) do nothing;
end;
$$;

comment on function public.create_default_idea_stages(uuid) is
  'Creates the default todo/in_progress/done idea stages for a workspace if missing.';

revoke all on function public.create_default_idea_stages(uuid) from public, anon;
grant execute on function public.create_default_idea_stages(uuid) to authenticated;
grant execute on function public.create_default_idea_stages(uuid) to service_role;

-- ============================================================================
-- 24. updated_at triggers on every table
-- ============================================================================
create trigger brands_set_updated_at
  before update on public.brands
  for each row execute function public.set_updated_at();

create trigger products_services_set_updated_at
  before update on public.products_services
  for each row execute function public.set_updated_at();

create trigger campaigns_set_updated_at
  before update on public.campaigns
  for each row execute function public.set_updated_at();

create trigger strategies_set_updated_at
  before update on public.strategies
  for each row execute function public.set_updated_at();

create trigger idea_stages_set_updated_at
  before update on public.idea_stages
  for each row execute function public.set_updated_at();

create trigger content_ideas_set_updated_at
  before update on public.content_ideas
  for each row execute function public.set_updated_at();

create trigger content_templates_set_updated_at
  before update on public.content_templates
  for each row execute function public.set_updated_at();

create trigger content_posts_set_updated_at
  before update on public.content_posts
  for each row execute function public.set_updated_at();

create trigger content_post_publications_set_updated_at
  before update on public.content_post_publications
  for each row execute function public.set_updated_at();

create trigger labels_set_updated_at
  before update on public.labels
  for each row execute function public.set_updated_at();

create trigger content_labels_set_updated_at
  before update on public.content_labels
  for each row execute function public.set_updated_at();

create trigger signatures_set_updated_at
  before update on public.signatures
  for each row execute function public.set_updated_at();

create trigger post_notes_set_updated_at
  before update on public.post_notes
  for each row execute function public.set_updated_at();

create trigger post_note_reactions_set_updated_at
  before update on public.post_note_reactions
  for each row execute function public.set_updated_at();

create trigger post_note_mentions_set_updated_at
  before update on public.post_note_mentions
  for each row execute function public.set_updated_at();

create trigger rss_feeds_set_updated_at
  before update on public.rss_feeds
  for each row execute function public.set_updated_at();

create trigger rss_collections_set_updated_at
  before update on public.rss_collections
  for each row execute function public.set_updated_at();

create trigger rss_feed_items_set_updated_at
  before update on public.rss_feed_items
  for each row execute function public.set_updated_at();

create trigger repurposing_workflows_set_updated_at
  before update on public.repurposing_workflows
  for each row execute function public.set_updated_at();

create trigger repurposing_items_set_updated_at
  before update on public.repurposing_items
  for each row execute function public.set_updated_at();

create trigger changelog_entries_set_updated_at
  before update on public.changelog_entries
  for each row execute function public.set_updated_at();

create trigger changelog_entry_views_set_updated_at
  before update on public.changelog_entry_views
  for each row execute function public.set_updated_at();
