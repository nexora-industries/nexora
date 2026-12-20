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
source_content=$(mktemp "${TMPDIR:-/tmp}/nexora-source-content.XXXXXX")
restore_content=$(mktemp "${TMPDIR:-/tmp}/nexora-restore-content.XXXXXX")
cleanup() {
  rm -f "$dump_file"
  rm -f "$source_content" "$restore_content"
  compose exec -T db dropdb -U postgres --force "$restore_db" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM
compose up -d --wait db
compose exec -T db pg_dump -U postgres -Fc "$source_db" > "$dump_file"
test -s "$dump_file" || { echo "Backup is empty" >&2; exit 1; }
content_tables=$(compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$source_db" -Atc "
  SELECT tablename FROM pg_tables WHERE schemaname='public' AND tablename IN (
    'projects','project_members','records','record_revisions','record_links',
    'comments','attachments','templates','template_versions','flow_instances',
    'instance_records','node_runs','tasks','task_actions','flow_waits',
    'flow_subflows','providers','models','model_prices','agents','agent_versions',
    'agent_runs','usage_entries','knowledge_bases','documents','document_versions',
    'chunks','knowledge_base_grants','resource_pools','runners','jobs','job_logs'
  ) ORDER BY tablename")
content_sql=""
for table in $content_tables; do
  if [ -n "$content_sql" ]; then content_sql="$content_sql UNION ALL "; fi
  content_sql="$content_sql SELECT '$table='||count(*)||':'||coalesce(md5(string_agg(x::text,'' ORDER BY x::text)),'') line FROM $table x"
done
content_sql="SELECT line FROM ($content_sql) s ORDER BY line;"
compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$source_db" -Atc "$content_sql" > "$source_content"
compose exec -T db createdb -U postgres "$restore_db"
compose exec -T db pg_restore --exit-on-error -U postgres -d "$restore_db" < "$dump_file"
compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$restore_db" -Atc "$content_sql" > "$restore_content"
if ! cmp -s "$source_content" "$restore_content"; then
  echo "Restore content mismatch between source and restored database" >&2
  diff -u "$source_content" "$restore_content" >&2 || true
  exit 1
fi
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
echo "Content verified for projects, records, attachments, workflow, agents, knowledge, resources and jobs"
echo "$counts"
