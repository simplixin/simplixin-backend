-- Rust auth tables: refresh sessions, email tokens, and API keys.
-- All secrets are stored as hashes; plaintext values are shown to the client once.

create table if not exists private.refresh_sessions (
  id uuid primary key default public.new_id(),
  user_id uuid not null references auth.users (id) on delete cascade,
  token_hash text not null unique,
  user_agent text,
  ip inet,
  expires_at timestamptz not null,
  revoked_at timestamptz,
  created_at timestamptz not null default now()
);
create index if not exists refresh_sessions_user_idx on private.refresh_sessions (user_id, created_at desc);

create table if not exists private.email_tokens (
  token_hash text primary key,
  user_id uuid not null references auth.users (id) on delete cascade,
  kind text not null check (kind in ('verify', 'reset')),
  expires_at timestamptz not null,
  consumed_at timestamptz,
  created_at timestamptz not null default now()
);
create index if not exists email_tokens_user_idx on private.email_tokens (user_id, kind, created_at desc);

create table if not exists private.api_keys (
  id uuid primary key default public.new_id(),
  workspace_id uuid not null references public.workspaces (id) on delete cascade,
  user_id uuid not null references auth.users (id) on delete cascade,
  name text not null,
  key_hash text not null unique,
  last_used_at timestamptz,
  expires_at timestamptz,
  revoked_at timestamptz,
  created_at timestamptz not null default now()
);
create index if not exists api_keys_workspace_idx on private.api_keys (workspace_id, created_at desc);
