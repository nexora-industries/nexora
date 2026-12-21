#!/bin/sh
# Back up the database plus all file-backed storage (bare repositories, LFS,
# HTML versions, knowledge Markdown versions, artifacts, release/package files,
# imports/exports) into one protected tarball.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
usage() {
  echo "Usage: $0 [database] [git-root] [output] [knowledge-root]"
  echo "  Defaults: database=nexora_dev git-root=server/data/dev-git/<database> knowledge-root=server/data/knowledge/<database>"
}
case "${1:-}" in
  --help|-h) usage; exit 0 ;;
esac
database=${1:-nexora_dev}
git_root=${2:-server/data/dev-git/$database}
output=${3:-backups/nexora-code-$(date +%Y%m%d%H%M%S).tar.gz}
knowledge_root=${4:-server/data/knowledge/$database}
case "$database" in
  ''|*[!a-zA-Z0-9_]*) echo "Invalid database name" >&2; exit 2 ;;
esac
[ -d "$git_root" ] || { echo "Git storage directory not found: $git_root" >&2; exit 1; }
[ -d "$knowledge_root" ] || { echo "Knowledge storage directory not found: $knowledge_root" >&2; exit 1; }
umask 077
git_root_abs=$(cd "$git_root" && pwd)
knowledge_root_abs=$(cd "$knowledge_root" && pwd)
mkdir -p "$(dirname "$output")"
output_abs="$(cd "$(dirname "$output")" && pwd)/$(basename "$output")"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/nexora-code-backup.XXXXXX")
lock_pid=""
lock_app_name="nexora-code-backup-$$"
release_backup_lock() {
  if [ -n "$lock_pid" ]; then
    # Terminate the server-side session as well as the local Docker client.
    # Killing only `docker compose exec` can otherwise leave the lock held.
    compose exec -T db psql -U postgres -d "$database" -Atc \
      "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = '$lock_app_name' AND pid <> pg_backend_pid();" \
      >/dev/null 2>&1 || true
    kill "$lock_pid" >/dev/null 2>&1 || true
    wait "$lock_pid" >/dev/null 2>&1 || true
    lock_pid=""
  fi
}
cleanup() { release_backup_lock; rm -rf "$tmp"; }
trap cleanup EXIT INT TERM

backup_lock_acquired() {
  [ "$(compose exec -T db psql -U postgres -d "$database" -Atc "SELECT count(*) FROM pg_stat_activity a JOIN pg_locks l ON l.pid = a.pid WHERE a.application_name = '$lock_app_name' AND l.locktype = 'advisory' AND l.granted AND l.classid::bigint = (824617289045617293 >> 32) AND l.objid::bigint = (824617289045617293 & 4294967295);")" = "1" ]
}

git_ref_fingerprint() {
  find "$git_root_abs" -type d -name '*.git' -print | LC_ALL=C sort | while IFS= read -r repo; do
    printf '%s\n' "$repo"
    git --git-dir="$repo" for-each-ref --format='%(refname) %(objectname)' | LC_ALL=C sort
  done
}

compose up -d --wait db >/dev/null
compose exec -T -e "PGAPPNAME=$lock_app_name" db psql -U postgres -d "$database" -v ON_ERROR_STOP=1 -Atc \
  "SELECT pg_advisory_lock(824617289045617293); SELECT pg_sleep(86400);" \
  > "$tmp/backup-lock.log" 2>&1 &
lock_pid=$!
waited=0
while ! backup_lock_acquired; do
  if ! kill -0 "$lock_pid" 2>/dev/null; then
    cat "$tmp/backup-lock.log" >&2
    echo "Unable to acquire backup write-window lock" >&2
    exit 1
  fi
  waited=$((waited + 1))
  [ "$waited" -le 120 ] || { echo "Timed out waiting for active storage writes" >&2; exit 1; }
  sleep 1
done
git_ref_fingerprint > "$tmp/git-refs-before"
compose exec -T db pg_dump -U postgres -Fc "$database" > "$tmp/database.dump"
test -s "$tmp/database.dump" || { echo "Database dump is empty" >&2; exit 1; }
repositories=$(compose exec -T db psql -U postgres -d "$database" -Atc "SELECT count(*) FROM repositories")
lfs_objects=$(compose exec -T db psql -U postgres -d "$database" -Atc "SELECT count(*) FROM lfs_objects")
knowledge_versions=$(compose exec -T db psql -U postgres -d "$database" -Atc "SELECT count(*) FROM document_versions")
{
  echo "format=nexora-code-backup/1"
  echo "created_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "database=$database"
  echo "git_root=$git_root"
  echo "knowledge_root=$knowledge_root"
  echo "repositories=$repositories"
  echo "lfs_objects=$lfs_objects"
  echo "knowledge_versions=$knowledge_versions"
  echo "database_dump=database.dump"
  echo "layout=git-and-knowledge-root-contents-at-archive-root"
  echo "consistency=advisory-write-window-and-git-ref-verification"
  echo "warning=archive contains deployment and encryption keys; protect this file"
} > "$tmp/manifest.txt"
# The database dump and manifest are top-level entries; Git and knowledge
# storage share the archive root using their disjoint UUID-based layouts.
tar -czf "$output_abs" -C "$tmp" database.dump manifest.txt -C "$git_root_abs" . -C "$knowledge_root_abs" .
git_ref_fingerprint > "$tmp/git-refs-after"
if ! cmp -s "$tmp/git-refs-before" "$tmp/git-refs-after"; then
  rm -f "$output_abs"
  echo "Git refs changed during backup; archive discarded" >&2
  exit 1
fi
release_backup_lock
test -s "$output_abs" || { echo "Backup archive is empty" >&2; exit 1; }
chmod 600 "$output_abs"
echo "Code backup written to $output_abs"
echo "Database: $database; Git root: $git_root_abs; repositories: $repositories; LFS objects: $lfs_objects"
echo "Knowledge root: $knowledge_root_abs; Markdown versions: $knowledge_versions"
echo "Warning: this archive contains database rows and storage encryption keys; store it encrypted."
