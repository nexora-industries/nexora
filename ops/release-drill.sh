#!/bin/sh
# Release readiness drill: verify release artifacts, production config and a
# temporary production-mode API/Worker startup against the development PostgreSQL.
set -eu
cd "$(dirname "$0")/.."
usage() { echo "Usage: $0 [--static-only]"; }
case "${1:-}" in
  --help) usage; exit 0 ;;
  --static-only) static_only=yes ;;
  "") static_only=no ;;
  *) usage >&2; exit 2 ;;
esac
for binary in nexora-api nexora-worker nexora-runner; do
  test -f "server/target/release/$binary" || {
    echo "Missing release artifact: server/target/release/$binary (run cargo build --release first)" >&2
    exit 1
  }
done
test -s web/dist/index.html || { echo "Missing Web build: web/dist" >&2; exit 1; }
tmp=$(mktemp -d)
api_pid=""
worker_pid=""
created=""
db="nexora_release_$$"
cleanup() {
  if [ -n "$api_pid" ]; then kill "$api_pid" 2>/dev/null || true; fi
  if [ -n "$worker_pid" ]; then kill "$worker_pid" 2>/dev/null || true; fi
  if [ -n "$created" ]; then
    docker compose -f server/compose.yaml exec -T db dropdb -U postgres --force "$db" \
      >/dev/null 2>&1 || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT INT TERM
ops/release-manifest.sh "$tmp/release-manifest.txt" >/dev/null
NEXORA_DB_PASSWORD=release-drill-placeholder \
NEXORA_APP_DATABASE_URL=postgres://nexora_app:release-drill-placeholder@db:5432/nexora \
docker compose -f deploy/compose.prod.yaml config --quiet
ops/production-readiness.sh --static-only --dist web/dist
if [ "$static_only" = yes ]; then
  echo "Release static drill passed: manifest, production compose and Web bundle checks"
  exit 0
fi
docker compose -f server/compose.yaml up -d --wait db
docker compose -f server/compose.yaml exec -T db createdb -U postgres "$db"
created=yes
port=${NEXORA_RELEASE_DRILL_PORT:-3900}
database_url="postgres://postgres:postgres@127.0.0.1:55432/$db"
app_url="postgres://nexora_dev_app:nexora-local-app@127.0.0.1:55432/$db"
# Validate the separate migration step before starting the API.
NEXORA_ENV=production NEXORA_MIGRATE_ONLY=1 \
  DATABASE_URL="$database_url" NEXORA_APP_DATABASE_URL="$app_url" \
  server/target/release/nexora-api >"$tmp/migrate.log" 2>&1
grep -q "migrations complete" "$tmp/migrate.log" || {
  cat "$tmp/migrate.log" >&2
  echo "Release migration step failed" >&2
  exit 1
}
NEXORA_ENV=production NEXORA_HTTP_ADDR="127.0.0.1:$port" \
  DATABASE_URL="$database_url" NEXORA_APP_DATABASE_URL="$app_url" \
  server/target/release/nexora-api >"$tmp/api.log" 2>&1 &
api_pid=$!
tries=0
until curl -fsS --max-time 2 "http://127.0.0.1:$port/health" >/dev/null 2>&1; do
  kill -0 "$api_pid" 2>/dev/null || { cat "$tmp/api.log" >&2; exit 1; }
  tries=$((tries + 1))
  [ "$tries" -lt 60 ] || { cat "$tmp/api.log" >&2; echo "Release API did not become healthy" >&2; exit 1; }
  sleep 1
done
docker compose -f server/compose.yaml exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$db" \
  < server/seed.sql >/dev/null
NEXORA_API_URL="http://127.0.0.1:$port" ops/healthcheck.sh >/dev/null
curl -fsS -D "$tmp/login.headers" -H 'Content-Type: application/json' \
  -d '{"tenant":"atlas","username":"lin","password":"Nexora-demo-42"}' \
  "http://127.0.0.1:$port/api/v1/sessions" >"$tmp/login.json"
token=$(sed -n 's/^.*[Ss]et-[Cc]ookie: *nexora_session=\([^;]*\).*$/\1/p' "$tmp/login.headers" | tr -d '\r' | tail -1)
[ -n "$token" ] || { cat "$tmp/login.headers" >&2; echo "Release API did not issue a session" >&2; exit 1; }
curl -fsS -H "Cookie: nexora_session=$token" "http://127.0.0.1:$port/api/v1/me" >"$tmp/me.json"
grep -q '"username"[[:space:]]*:[[:space:]]*"lin"' "$tmp/me.json" || {
  cat "$tmp/me.json" >&2
  echo "Release API session check failed" >&2
  exit 1
}
DATABASE_URL="$database_url" NEXORA_APP_DATABASE_URL="$app_url" NEXORA_WORKER_POLL_MS=600000 \
  server/target/release/nexora-worker >"$tmp/worker.log" 2>&1 &
worker_pid=$!
sleep 1
kill -0 "$worker_pid" 2>/dev/null || { cat "$tmp/worker.log" >&2; echo "Release Worker did not stay running" >&2; exit 1; }
echo "Release drill passed: manifest, compose, Web gate, API migration/health/session and Worker startup"
