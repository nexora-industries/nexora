#!/bin/sh
# Restore a custom-format dump into a new database using the development Compose service.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
usage() { echo "Usage: $0 <backup-file> <target-database>"; }
if [ "${1:-}" = --help ]; then usage; exit 0; fi
if [ "$#" -ne 2 ]; then usage >&2; exit 2; fi
backup=$1
target=$2
case "$target" in
  ''|*[!a-zA-Z0-9_]*) echo "Invalid target database name" >&2; exit 2 ;;
esac
[ -f "$backup" ] || { echo "Backup file not found: $backup" >&2; exit 1; }
compose up -d --wait db
compose exec -T db createdb -U postgres "$target"
compose exec -T db pg_restore --exit-on-error -U postgres -d "$target" < "$backup"
echo "Restore completed: $target"
