#!/bin/sh
# Restore a physical base backup to a target time using an external WAL archive.
# The base volume is configured for recovery and then promoted in a new container.
set -eu
cd "$(dirname "$0")/.."
usage() {
  echo "Usage: $0 <base-backup-volume> <wal-archive-volume> <target-time> <database> <container-name>"
}
if [ "${1:-}" = --help ]; then usage; exit 0; fi
if [ "$#" -ne 5 ]; then usage >&2; exit 2; fi
base=$1
archive=$2
target_time=$3
database=$4
container=$5
case "$database" in ''|*[!a-zA-Z0-9_]*) echo "Invalid database name" >&2; exit 2 ;; esac
case "$container" in ''|*[!a-zA-Z0-9_.-]*) echo "Invalid container name" >&2; exit 2 ;; esac
if docker ps -a --format '{{.Names}}' | grep -qx "$container"; then
  echo "Container already exists: $container" >&2
  exit 1
fi
docker run --rm -u postgres --entrypoint sh \
  -v "$base:/data" -v "$archive:/archive" pgvector/pgvector:pg17 -c '
  touch /data/recovery.signal
  cat > /data/postgresql.auto.conf <<EOF
restore_command = '\''cp /archive/%f %p'\''
recovery_target_time = '\''$1'\''
recovery_target_action = '\''promote'\''
EOF
  chmod 600 /data/recovery.signal /data/postgresql.auto.conf
' sh "$target_time" >/dev/null
docker run -d --name "$container" \
  -e POSTGRES_PASSWORD=postgres \
  -v "$base:/var/lib/postgresql/data" \
  -v "$archive:/archive:ro" \
  pgvector/pgvector:pg17 \
  -c archive_mode=off -c hot_standby=on >/dev/null
for _ in $(seq 1 120); do
  if docker exec -u postgres "$container" psql -U postgres -d "$database" -Atc 'SELECT pg_is_in_recovery()' 2>/dev/null | grep -q '^f$'; then
    echo "PITR restore promoted: $container (target $target_time)"
    exit 0
  fi
  sleep 1
done
docker logs "$container" >&2 || true
echo "PITR restore did not reach target time: $container" >&2
exit 1
