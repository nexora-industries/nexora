#!/bin/sh
# Physical base backup + WAL archive + target-time restore drill.
set -eu
cd "$(dirname "$0")/.."
if [ "${1:-}" = --help ]; then
  echo "Usage: $0"
  exit 0
fi
image=pgvector/pgvector:pg17
suffix=$$
src="nexora-pitr-src-$suffix"
tgt="nexora-pitr-tgt-$suffix"
data_vol="nexora-pitr-data-$suffix"
archive_vol="nexora-pitr-archive-$suffix"
base_vol="nexora-pitr-base-$suffix"
cleanup() {
  docker rm -f "$src" "$tgt" >/dev/null 2>&1 || true
  docker volume rm "$data_vol" "$archive_vol" "$base_vol" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM
docker volume create "$data_vol" >/dev/null
docker volume create "$archive_vol" >/dev/null
docker volume create "$base_vol" >/dev/null
docker run --rm --entrypoint sh \
  -v "$archive_vol:/archive" -v "$base_vol:/backup" "$image" \
  -c 'chown -R postgres:postgres /archive /backup' >/dev/null
docker run -d --name "$src" \
  -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=nexora_pitr \
  -v "$data_vol:/var/lib/postgresql/data" \
  -v "$archive_vol:/archive" \
  -v "$base_vol:/backup" \
  "$image" \
  -c wal_level=replica -c archive_mode=on \
  -c 'archive_command=test ! -f /archive/%f && cp %p /archive/%f' \
  -c max_wal_senders=4 -c wal_keep_size=64MB >/dev/null
ready=0
for _ in $(seq 1 90); do
  if docker exec -u postgres "$src" psql -U postgres -d nexora_pitr -Atc 'SELECT 1' >/dev/null 2>&1; then
    ready=1
    break
  fi
  sleep 1
done
if [ "$ready" != 1 ]; then
  docker logs "$src" >&2 || true
  echo "PITR source database did not start" >&2
  exit 1
fi
docker exec -u postgres "$src" psql -U postgres -d nexora_pitr -v ON_ERROR_STOP=1 \
  -c 'CREATE TABLE probe(id int, note text)' >/dev/null
docker exec -u postgres -e PGPASSWORD=postgres "$src" \
  pg_basebackup -h 127.0.0.1 -U postgres -D /backup -Fp -Xs -P >/dev/null
docker exec -u postgres "$src" psql -U postgres -d nexora_pitr -v ON_ERROR_STOP=1 \
  -c "INSERT INTO probe VALUES (1,'before')" >/dev/null
target_time=$(docker exec -u postgres "$src" psql -U postgres -d nexora_pitr -Atc 'SELECT clock_timestamp()')
sleep 2
docker exec -u postgres "$src" psql -U postgres -d nexora_pitr -v ON_ERROR_STOP=1 \
  -c "INSERT INTO probe VALUES (2,'after')" >/dev/null
docker exec -u postgres "$src" psql -U postgres -d nexora_pitr -v ON_ERROR_STOP=1 \
  -c 'SELECT pg_switch_wal()' >/dev/null
last=0
stable=0
for _ in $(seq 1 30); do
  count=$(docker exec -u postgres "$src" sh -c 'ls -1 /archive | wc -l')
  if [ "$count" -gt 0 ] && [ "$count" = "$last" ]; then
    stable=$((stable + 1))
  else
    stable=0
  fi
  last=$count
  [ "$stable" -ge 2 ] && break
  sleep 1
done
docker stop "$src" >/dev/null
ops/pitr-restore.sh "$base_vol" "$archive_vol" "$target_time" nexora_pitr "$tgt" >/dev/null
result=$(docker exec -u postgres "$tgt" psql -U postgres -d nexora_pitr -Atc \
  "SELECT string_agg(note, ',' ORDER BY id) FROM probe")
if [ "$result" != before ]; then
  echo "PITR result mismatch: $result" >&2
  exit 1
fi
echo "PITR drill passed: target_time=$target_time result=$result"
