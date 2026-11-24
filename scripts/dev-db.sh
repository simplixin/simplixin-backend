#!/usr/bin/env bash
# Local-only Postgres setup for `supabase/postgres:15.8.1.085`.
# Normally the Rust server runs against a separately started DB image (master prompt §10).
# Supabase's image intercepts CREATE EXTENSION and executes its hook as the
# supabase_admin role, so that role needs superuser + pg_read_file access in
# each database the migrations are applied to.
set -euo pipefail
DB=simplixin_api
docker start db >/dev/null 2>&1 || true
PGPASSWORD=password psql -h 127.0.0.1 -U user -d postgres -tc \
  "select 1 from pg_database where datname = '$DB'" | grep -q 1 \
  || PGPASSWORD=password psql -h 127.0.0.1 -U user -d postgres -c "create database $DB"
PGPASSWORD=password psql -h 127.0.0.1 -U user -d "$DB" <<'SQL'
alter role supabase_admin with superuser inherit;
grant execute on function pg_read_file(text), pg_read_file(text,bigint,bigint),
  pg_read_file(text,bigint,bigint,boolean) to supabase_admin;
SQL
echo "Database $DB ready at postgres://user:password@127.0.0.1:5432/$DB"
