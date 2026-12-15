#!/bin/sh
# Create a database backup using the development Compose service.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
case "${1:-}" in
  --help) echo "Usage: $0 [database] [output-file]"; exit 0 ;;
esac
database=${1:-nexora_dev}
output=${2:-backups/nexora-$(date +%Y%m%d%H%M%S).dump}
case "$database" in
  ''|*[!a-zA-Z0-9_]*) echo "Invalid database name" >&2; exit 2 ;;
esac
mkdir -p "$(dirname "$output")"
compose up -d --wait db
compose exec -T db pg_dump -U postgres -Fc "$database" > "$output"
test -s "$output" || { echo "Backup is empty" >&2; exit 1; }
echo "Backup written to $output"
