-- Neon compatibility. Runs after the bootstrap (20261116000000) and before the
-- adapted Supabase migrations, so bare `vector` references resolve during the
-- migration session. Normal pooled connections get the same setting at role
-- level (Neon PgBouncer does not allow session-level SET).
set search_path = "$user", public, extensions;

do $$
begin
  execute format(
    'alter role %I set search_path to "$user", public, extensions',
    current_user
  );
end
$$;
