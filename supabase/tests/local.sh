#!/usr/bin/env bash
# Start a private, socket-only PostgreSQL cluster without using project credentials.
set -euo pipefail
cd "$(dirname "$0")"
work="$(mktemp -d)"
trap 'pg_ctl -D "$work/db" -m immediate stop >/dev/null || true; rm -r -- "$work"' EXIT
initdb --no-locale -E UTF8 -D "$work/db" -A trust >/dev/null
pg_ctl -D "$work/db" -l "$work/log" -o "-k $work -h ''" -w start >/dev/null
sql() { psql -X -q -v ON_ERROR_STOP=1 -h "$work" -d postgres "$@"; }
sql <<'SQL'
create role anon;
create role authenticated;
create schema auth;
create table auth.users(id uuid primary key);
create function auth.uid() returns uuid language sql stable as $$
  select nullif(current_setting('request.jwt.claim.sub', true), '')::uuid
$$;
grant usage on schema auth to anon, authenticated;
SQL
sql -f ../migrations/0003_instance_shares.sql
sql -f instance_shares.sql
echo "Checked instance share permissions and expiration"
sql -f ../migrations/0001_init.sql
sql -f ../migrations/0004_theme_workshop.sql
sql -f theme_workshop.sql
echo "Checked workshop publication, ownership, user feedback, moderation and private sync"
