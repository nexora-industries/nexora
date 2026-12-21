#!/bin/sh
# Verify core tables and counts in a restored database.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
usage() { echo "Usage: $0 [database]"; }
if [ "${1:-}" = --help ]; then usage; exit 0; fi
database=${1:-nexora_restore}
case "$database" in
  ''|*[!a-zA-Z0-9_]*) echo "Invalid database name" >&2; exit 2 ;;
esac
compose up -d --wait db
counts=$(compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$database" -Atc "
  SELECT 'tenants='||(SELECT count(*) FROM tenants)||
         ',projects='||(SELECT count(*) FROM projects)||
         ',records='||(SELECT count(*) FROM records)||
         ',revisions='||(SELECT count(*) FROM record_revisions)||
         ',attachments='||(SELECT count(*) FROM attachments)||
         ',instances='||(SELECT count(*) FROM flow_instances)||
         ',tasks='||(SELECT count(*) FROM tasks)||
         ',wait_items='||(SELECT count(*) FROM flow_waits)||
         ',agent_runs='||(SELECT count(*) FROM agent_runs)||
         ',usage_entries='||(SELECT count(*) FROM usage_entries)||
         ',documents='||(SELECT count(*) FROM documents)||
         ',document_versions='||(SELECT count(*) FROM document_versions)||
         ',knowledge_bytes='||(SELECT coalesce(sum(size),0) FROM document_versions)||
         ',knowledge_base_grants='||(SELECT count(*) FROM knowledge_base_grants)||
         ',task_actions='||(SELECT count(*) FROM task_actions)||
         ',node_runs='||(SELECT count(*) FROM node_runs)||
         ',events='||(SELECT count(*) FROM events)||
         ',jobs='||(SELECT count(*) FROM jobs)||
         ',job_logs='||(SELECT count(*) FROM job_logs)")
echo "Restore verify passed: $database"
echo "$counts"
