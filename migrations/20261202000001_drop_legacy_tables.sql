-- Remove legacy TryPost/Supabase tables that have no Rust implementation and
-- are not part of the agency-first product:
--   * RSS feeds and repurposing pipelines
--   * ads, changelog, products/strategies/campaign content
--   * labels/signatures and post notes/reactions/mentions
--   * payment/invoice/discount scaffolding superseded by the cost ledger
--   * duplicate job/publishing queues (job_runs is authoritative)
--
-- Intended-feature tables kept: automation_*, workflows*, knowledge_*,
-- embeddings*, usage_* (reused for cost), agent_*, inbox_*, brands,
-- social_* (provider boundary), plans/entitlements, jobs, webhooks.

drop table if exists public.rss_feed_items cascade;
drop table if exists public.rss_feeds cascade;
drop table if exists public.rss_collections cascade;
drop table if exists public.repurposing_items cascade;
drop table if exists public.repurposing_workflows cascade;

drop table if exists public.ad_campaign_metrics cascade;
drop table if exists public.ad_campaigns cascade;
drop table if exists public.campaigns cascade;
drop table if exists public.strategies cascade;
drop table if exists public.products_services cascade;

drop table if exists public.changelog_entry_views cascade;
drop table if exists public.changelog_entries cascade;

drop table if exists public.content_labels cascade;
drop table if exists public.content_post_publications cascade;
drop table if exists public.content_posts cascade;
drop table if exists public.post_note_mentions cascade;
drop table if exists public.post_note_reactions cascade;
drop table if exists public.post_notes cascade;
drop table if exists public.labels cascade;
drop table if exists public.signatures cascade;

drop table if exists public.discount_redemptions cascade;
drop table if exists public.discounts cascade;
drop table if exists public.invoice_lines cascade;
drop table if exists public.manual_adjustments cascade;
drop table if exists public.subscription_events cascade;
drop table if exists public.usage_allowances cascade;

drop table if exists public.media_asset_links cascade;
drop table if exists public.media_retention_policies cascade;

drop table if exists public.publishing_jobs cascade;
drop table if exists public.scheduled_jobs cascade;
drop table if exists public.social_post_destinations cascade;
