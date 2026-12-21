#!/bin/sh
# Periodic database + Git and knowledge file backup for production Compose.
# Runs inside the backup service; configure retention and optional offsite mount.
set -eu

interval=${NEXORA_BACKUP_INTERVAL_SECONDS:-86400}
retention=${NEXORA_BACKUP_RETENTION_DAYS:-14}
backup_dir=${NEXORA_BACKUP_DIR:-/backups}
git_root=${NEXORA_BACKUP_GIT_ROOT:-/data/nexora-git}
knowledge_root=${NEXORA_BACKUP_KNOWLEDGE_ROOT:-/data/nexora-knowledge}
database=${PGDATABASE:-nexora}
offsite=${NEXORA_BACKUP_OFFSITE_DIR:-}
once=${NEXORA_BACKUP_ONCE:-0}
lock_pid=""
lock_app_name="nexora-code-backup-$$"

release_backup_lock() {
  if [ -n "$lock_pid" ]; then
    # Kill the server-side session too; a disconnected local psql must not
    # leave the storage write window closed until pg_sleep finishes.
    psql -d "$database" -Atc \
      "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = '$lock_app_name' AND pid <> pg_backend_pid();" \
      >/dev/null 2>&1 || true
    kill "$lock_pid" >/dev/null 2>&1 || true
    wait "$lock_pid" >/dev/null 2>&1 || true
    lock_pid=""
  fi
}

backup_lock_acquired() {
  [ "$(psql -d "$database" -Atc "SELECT count(*) FROM pg_stat_activity a JOIN pg_locks l ON l.pid = a.pid WHERE a.application_name = '$lock_app_name' AND l.locktype = 'advisory' AND l.granted AND l.classid::bigint = (824617289045617293 >> 32) AND l.objid::bigint = (824617289045617293 & 4294967295);")" = "1" ]
}

git_ref_fingerprint() {
  find "$git_root" -type d -name '*.git' -print | LC_ALL=C sort | while IFS= read -r repo; do
    printf '%s\n' "$repo"
    git --git-dir="$repo" for-each-ref --format='%(refname) %(objectname)' | LC_ALL=C sort
  done
}

acquire_backup_lock() {
  PGAPPNAME="$lock_app_name" psql -d "$database" -v ON_ERROR_STOP=1 -Atc \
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
    if [ "$waited" -gt 120 ]; then
      echo "Timed out waiting for active storage writes" >&2
      exit 1
    fi
    sleep 1
  done
}

case "$interval" in ''|*[!0-9]*) echo "NEXORA_BACKUP_INTERVAL_SECONDS must be an integer" >&2; exit 2 ;; esac
case "$retention" in ''|*[!0-9]*) echo "NEXORA_BACKUP_RETENTION_DAYS must be an integer" >&2; exit 2 ;; esac
[ -d "$git_root" ] || { echo "Git storage directory not found: $git_root" >&2; exit 1; }
[ -d "$knowledge_root" ] || { echo "Knowledge storage directory not found: $knowledge_root" >&2; exit 1; }
mkdir -p "$backup_dir"

backup_once() {
  timestamp=$(date -u +%Y%m%d%H%M%S)
  target="$backup_dir/nexora-code-$timestamp.tar.gz"
  tmp=$(mktemp -d)
  trap 'release_backup_lock; rm -rf "$tmp"' EXIT INT TERM
  acquire_backup_lock
  git_ref_fingerprint > "$tmp/git-refs-before"
  pg_dump -Fc "$database" > "$tmp/database.dump"
  test -s "$tmp/database.dump" || { echo "Database dump is empty" >&2; exit 1; }
  repositories=$(psql -d "$database" -Atc "SELECT count(*) FROM repositories")
  lfs_objects=$(psql -d "$database" -Atc "SELECT count(*) FROM lfs_objects")
  knowledge_versions=$(psql -d "$database" -Atc "SELECT count(*) FROM document_versions")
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
  tar -czf "$target" -C "$tmp" database.dump manifest.txt -C "$git_root" . -C "$knowledge_root" .
  git_ref_fingerprint > "$tmp/git-refs-after"
  if ! cmp -s "$tmp/git-refs-before" "$tmp/git-refs-after"; then
    rm -f "$target"
    echo "Git refs changed during backup; archive discarded" >&2
    exit 1
  fi
  release_backup_lock
  chmod 600 "$target"
  echo "Backup written to $target (repositories=$repositories lfs_objects=$lfs_objects knowledge_versions=$knowledge_versions)"
  if [ -n "$offsite" ]; then
    mkdir -p "$offsite"
    cp -p "$target" "$offsite/"
    (cd "$backup_dir" && sha256sum "$(basename "$target")") > "$offsite/$(basename "$target").sha256"
    echo "Offsite copy written to $offsite"
  fi
  find "$backup_dir" -type f -name 'nexora-code-*.tar.gz' -mtime +"$retention" -delete
  rm -rf "$tmp"
  trap - EXIT INT TERM
}

if [ "$once" = "1" ]; then
  backup_once
else
  while :; do
    backup_once
    sleep "$interval"
  done
fi
