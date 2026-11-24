-- Plain-Postgres/Neon bootstrap replacing Supabase-only objects.
-- The reference migrations assume these roles/schemas exist and that auth.uid()
-- is available; this file supplies compatible equivalents before they run.

create schema if not exists extensions;
create schema if not exists private;
create schema if not exists auth;

do $$
begin
  if not exists (select 1 from pg_roles where rolname = 'anon') then
    create role anon nologin noinherit;
  end if;
  if not exists (select 1 from pg_roles where rolname = 'authenticated') then
    create role authenticated nologin noinherit;
  end if;
  if not exists (select 1 from pg_roles where rolname = 'service_role') then
    create role service_role nologin noinherit;
  end if;
  -- The local supabase/postgres image's extension scripts grant to this role.
  if not exists (select 1 from pg_roles where rolname = 'supabase_admin') then
    create role supabase_admin nologin noinherit;
  end if;
end
$$;

-- Identity table owned by our Rust auth module (argon2 hashes + JWT sessions).
create table if not exists auth.users (
  id uuid primary key default gen_random_uuid(),
  email text not null unique,
  encrypted_password text not null default '',
  email_verified_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

-- Server-only secret store (replaces Supabase Vault). Values are never exposed
-- through the API; only trusted Rust code reads them.
create table if not exists private.secrets (
  name text primary key,
  value text not null,
  updated_at timestamptz not null default now()
);

-- Session variables set by the Rust server inside a transaction so RLS
-- policies can use them as the second authorization boundary.
create or replace function public.app_current_user_id()
returns uuid
language sql
stable
set search_path = ''
as $$
  select nullif(current_setting('app.user_id', true), '')::uuid
$$;

create or replace function public.app_current_workspace_id()
returns uuid
language sql
stable
set search_path = ''
as $$
  select nullif(current_setting('app.workspace_id', true), '')::uuid
$$;
