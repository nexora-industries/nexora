#!/bin/sh
# Restore a fresh backup into an isolated database and verify core tables.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
case "${1:-}" in
  --help) echo "Usage: $0 [source-database]"; exit 0 ;;
esac
source_db=${1:-nexora_dev}
case "$source_db" in
  ''|*[!a-zA-Z0-9_]*) echo "Invalid database name" >&2; exit 2 ;;
esac
restore_db="nexora_restore_$$"
dump_file=$(mktemp "${TMPDIR:-/tmp}/nexora-restore.XXXXXX.dump")
cleanup() {
  rm -f "$dump_file"
  compose exec -T db dropdb -U postgres --force "$restore_db" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM
compose up -d --wait db
compose exec -T db pg_dump -U postgres -Fc "$source_db" > "$dump_file"
test -s "$dump_file" || { echo "Backup is empty" >&2; exit 1; }
compose exec -T db createdb -U postgres "$restore_db"
compose exec -T db pg_restore --exit-on-error -U postgres -d "$restore_db" < "$dump_file"
counts=$(compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$restore_db" -Atc "
  SELECT 'tenants='||(SELECT count(*) FROM tenants)||
         ',projects='||(SELECT count(*) FROM projects)||
         ',records='||(SELECT count(*) FROM records)||
         ',revisions='||(SELECT count(*) FROM record_revisions)||
         ',attachments='||(SELECT count(*) FROM attachments)||
         ',instances='||(SELECT count(*) FROM flow_instances)||
         ',tasks='||(SELECT count(*) FROM tasks)||
         ',wait_items='||(SELECT count(*) FROM flow_waits)||
         ',agent_runs='||(SELECT count(*) FROM agent_runs)||
         ',events='||(SELECT count(*) FROM events)||
         ',jobs='||(SELECT count(*) FROM jobs)")
echo "Restore drill passed: source=$source_db restore=$restore_db"
echo "$counts"
