#!/bin/sh
# Create a physical base backup through the development Compose database.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
if [ "${1:-}" = --help ]; then
  echo "Usage: $0 [output-file]"
  exit 0
fi
output=${1:-backups/base-$(date +%Y%m%d%H%M%S).tar}
mkdir -p "$(dirname "$output")"
compose up -d --wait db
compose exec -T db pg_basebackup -D - -Ft -X fetch -U postgres > "$output"
test -s "$output" || { echo "Base backup is empty" >&2; exit 1; }
echo "Base backup written to $output"
