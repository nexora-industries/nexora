#!/bin/sh
# Backup and restore drill covering the database and all Git-managed storage.
# It creates a fresh backup, restores the database into a temporary database,
# extracts file storage, compares database row fingerprints and verifies refs,
# LFS objects, HTML and knowledge Markdown versions, artifacts, release assets,
# package files and export archives.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
usage() { echo "Usage: $0 [source-database] [source-git-root] [source-knowledge-root]"; }
case "${1:-}" in
  --help|-h) usage; exit 0 ;;
esac
source_db=${1:-nexora_dev}
source_git=${2:-server/data/dev-git/$source_db}
source_knowledge=${3:-server/data/knowledge/$source_db}
case "$source_db" in
  ''|*[!a-zA-Z0-9_]*) echo "Invalid source database name" >&2; exit 2 ;;
esac
[ -d "$source_git" ] || { echo "Git storage directory not found: $source_git" >&2; exit 1; }
[ -d "$source_knowledge" ] || { echo "Knowledge storage directory not found: $source_knowledge" >&2; exit 1; }
source_git_abs=$(cd "$source_git" && pwd)
source_knowledge_abs=$(cd "$source_knowledge" && pwd)
restore_db="nexora_code_restore_$$"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/nexora-code-restore.XXXXXX")
cleanup() {
  compose exec -T db dropdb -U postgres --force "$restore_db" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT INT TERM
compose up -d --wait db >/dev/null
ops/code-backup.sh "$source_db" "$source_git_abs" "$tmp/backup.tar.gz" "$source_knowledge_abs" >/dev/null
mkdir -p "$tmp/restore"
tar -xzf "$tmp/backup.tar.gz" -C "$tmp/restore"
compose exec -T db createdb -U postgres "$restore_db"
compose exec -T db pg_restore --exit-on-error -U postgres -d "$restore_db" < "$tmp/restore/database.dump"
content_sql() {
  tables=$(compose exec -T db psql -U postgres -d "$source_db" -Atc \
    "SELECT tablename FROM pg_tables WHERE schemaname='public' AND tablename<>'_sqlx_migrations' ORDER BY tablename")
  sql=""
  for table in $tables; do
    [ -n "$sql" ] && sql="$sql UNION ALL "
    sql="$sql SELECT '$table='||count(*)||':'||coalesce(md5(string_agg(x::text,'' ORDER BY x::text)),'') line FROM $table x"
  done
  echo "SELECT line FROM ($sql) s ORDER BY line;"
}
query=$(content_sql)
compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$source_db" -Atc "$query" > "$tmp/source-content"
compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$restore_db" -Atc "$query" > "$tmp/restore-content"
if ! cmp -s "$tmp/source-content" "$tmp/restore-content"; then
  echo "Database content mismatch between source and restored database" >&2
  diff -u "$tmp/source-content" "$tmp/restore-content" | head -80 >&2 || true
  exit 1
fi
pending_operations=$(compose exec -T db psql -U postgres -d "$restore_db" -Atc \
  "SELECT count(*) FROM ref_operations WHERE status IN ('pending','uncertain')")
[ "$pending_operations" = "0" ] || {
  echo "Restored backup contains $pending_operations unresolved Git reference operations" >&2
  exit 1
}
mkdir -p "$tmp/git-refs"
checked=0
while IFS='|' read -r tenant repo; do
  [ -n "$tenant" ] || continue
  src="$source_git_abs/$tenant/$repo.git"
  dst="$tmp/restore/$tenant/$repo.git"
  [ -d "$src" ] || { echo "Missing source bare repository: $src" >&2; exit 1; }
  [ -d "$dst" ] || { echo "Missing restored bare repository: $dst" >&2; exit 1; }
  git --git-dir="$src" for-each-ref --format='%(refname) %(objectname)' | LC_ALL=C sort > "$tmp/git-refs/source"
  git --git-dir="$dst" for-each-ref --format='%(refname) %(objectname)' | LC_ALL=C sort > "$tmp/git-refs/restore"
  if ! cmp -s "$tmp/git-refs/source" "$tmp/git-refs/restore"; then
    echo "Git refs differ for repository $repo" >&2
    diff -u "$tmp/git-refs/source" "$tmp/git-refs/restore" | head -40 >&2 || true
    exit 1
  fi
  checked=$((checked + 1))
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT tenant_id,id FROM repositories ORDER BY id")
EOF
while IFS='|' read -r tenant repo oid label; do
  [ -n "$tenant" ] || continue
  dst="$tmp/restore/$tenant/$repo.git"
  [ -d "$dst" ] || { echo "Missing PR repository: $dst" >&2; exit 1; }
  if ! git --git-dir="$dst" cat-file -e "$oid^{commit}" 2>/dev/null; then
    echo "PR $label commit $oid is not reachable from restored object storage" >&2
    exit 1
  fi
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "
  SELECT tenant_id,source_repository_id,head_oid,'head#'||number FROM pull_requests
  UNION ALL
  SELECT tenant_id,repository_id,merged_oid,'merge#'||number FROM pull_requests
  WHERE state='merged' AND merged_oid IS NOT NULL
  ORDER BY 1,2,3,4")
EOF
check_file() {
  path=$1
  expected=$2
  [ -f "$path" ] || { echo "Missing restored storage file: $path" >&2; exit 1; }
  if [ -n "$expected" ]; then
    actual=$(wc -c < "$path" | tr -d ' ')
    [ "$actual" = "$expected" ] || { echo "Size mismatch for $path (db=$expected file=$actual)" >&2; exit 1; }
  fi
}
check_html_version() {
  path=$1
  expected=$2
  expected_sha=$3
  check_file "$tmp/restore/html/$path" "$expected"
  actual_sha=$(sha256sum "$tmp/restore/html/$path" | awk '{print $1}')
  [ "$actual_sha" = "$expected_sha" ] || {
    echo "HTML SHA-256 mismatch for $path (db=$expected_sha file=$actual_sha)" >&2
    exit 1
  }
}
while IFS='|' read -r path size expected_sha; do
  [ -n "$path" ] || continue
  check_html_version "$path" "$size" "$expected_sha"
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT storage_key,size,sha256 FROM record_html_document_versions ORDER BY id")
EOF
while IFS='|' read -r path size expected_sha; do
  [ -n "$path" ] || continue
  check_html_version "$path" "$size" "$expected_sha"
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT storage_key,size,sha256 FROM workspace_versions WHERE storage_key IS NOT NULL ORDER BY id")
EOF
while IFS='|' read -r path size expected_sha; do
  [ -n "$path" ] || continue
  check_file "$tmp/restore/$path" "$size"
  actual_sha=$(sha256sum "$tmp/restore/$path" | awk '{print $1}')
  [ "$actual_sha" = "$expected_sha" ] || {
    echo "Knowledge Markdown SHA-256 mismatch for $path (db=$expected_sha file=$actual_sha)" >&2
    exit 1
  }
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT storage_key,size,sha256 FROM document_versions ORDER BY id")
EOF
while IFS='|' read -r tenant repo oid size; do
  [ -n "$tenant" ] || continue
  prefix=$(printf '%s' "$oid" | cut -c1-2)
  check_file "$tmp/restore/lfs/$tenant/$repo/$prefix/$oid" "$size"
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT tenant_id,repository_id,oid,size FROM lfs_objects ORDER BY repository_id,oid")
EOF
while IFS='|' read -r path size expected_sha; do
  [ -n "$path" ] || continue
  check_file "$tmp/restore/$path" "$size"
  actual_sha=$(sha256sum "$tmp/restore/$path" | awk '{print $1}')
  [ "$actual_sha" = "$expected_sha" ] || {
    echo "SHA-256 mismatch for $path (db=$expected_sha file=$actual_sha)" >&2
    exit 1
  }
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT storage_path,size,sha256 FROM pipeline_artifacts ORDER BY id")
EOF
while IFS='|' read -r path size; do
  [ -n "$path" ] || continue
  check_file "$tmp/restore/$path" "$size"
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT storage_path,size FROM release_assets ORDER BY id")
EOF
while IFS='|' read -r path size; do
  [ -n "$path" ] || continue
  check_file "$tmp/restore/$path" "$size"
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT storage_path,size FROM package_versions ORDER BY id")
EOF
while IFS='|' read -r path; do
  [ -n "$path" ] || continue
  check_file "$tmp/restore/$path" ""
done <<EOF
$(compose exec -T db psql -U postgres -d "$restore_db" -At -F '|' -c "SELECT archive_path FROM repository_exports WHERE archive_path<>'' ORDER BY id")
EOF
counts=$(compose exec -T db psql -U postgres -d "$restore_db" -Atc "
  SELECT 'repositories='||(SELECT count(*) FROM repositories)||
         ',lfs_objects='||(SELECT count(*) FROM lfs_objects)||
         ',artifacts='||(SELECT count(*) FROM pipeline_artifacts)||
         ',release_assets='||(SELECT count(*) FROM release_assets)||
         ',package_versions='||(SELECT count(*) FROM package_versions)||
         ',exports='||(SELECT count(*) FROM repository_exports)||
         ',record_html_versions='||(SELECT count(*) FROM record_html_document_versions)||
         ',workspace_html_versions='||(SELECT count(*) FROM workspace_versions WHERE storage_key IS NOT NULL)||
         ',knowledge_versions='||(SELECT count(*) FROM document_versions)")
echo "Code backup/restore drill passed for database=$source_db, git_root=$source_git_abs and knowledge_root=$source_knowledge_abs"
echo "Database content, $checked Git repositories and storage files verified"
echo "$counts"
