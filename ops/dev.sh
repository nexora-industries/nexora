#!/bin/sh
# All database operations in this script target the loopback Compose service.
set -eu
cd "$(dirname "$0")/.."
compose() { docker compose -f server/compose.yaml "$@"; }
database=nexora_dev
case ${1:-} in
  --e2e) database=nexora_e2e_$$ ;;
  --help) echo "Usage: $0 [--e2e]"; exit 0 ;;
  "") ;;
  *) exit 2 ;;
esac
compose up -d --wait db
(cd web && bun install --frozen-lockfile)
cargo build --locked --manifest-path server/Cargo.toml --bin nexora-api
cleanup() {
  if [ -n "${web_pid:-}" ]; then kill "$web_pid" 2>/dev/null || true; fi
  if [ -n "${worker_pid:-}" ]; then kill "$worker_pid" 2>/dev/null || true; fi
  if [ -n "${api_pid:-}" ]; then kill "$api_pid" 2>/dev/null || true; fi
  if [ -n "${created:-}" ]; then compose exec -T db dropdb -U postgres --force "$database"; fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM
if [ "$database" != nexora_dev ]; then
  compose exec -T db createdb -U postgres "$database"
  created=yes
fi
NEXORA_ENV=development NEXORA_HTTP_ADDR=127.0.0.1:3000 \
  DATABASE_URL="postgres://postgres:postgres@127.0.0.1:55432/$database" \
  NEXORA_APP_DATABASE_URL="postgres://nexora_dev_app:nexora-local-app@127.0.0.1:55432/$database" \
  server/target/debug/nexora-api &
api_pid=$!
wait_for_service() {
  tries=0
  until curl -fsS --max-time 2 "$1" >/dev/null 2>&1; do
    kill -0 "$2" && [ "$tries" -lt 60 ] || return 1
    tries=$((tries+1))
    sleep 1
  done
  kill -0 "$2"
}
sleep 1
wait_for_service http://127.0.0.1:3000/health "$api_pid"
compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$database" < server/seed.sql
if [ "$database" != nexora_dev ]; then
  cargo build --locked --manifest-path server/Cargo.toml --bin nexora-worker
  NEXORA_WORKER_POLL_MS=500 \
    DATABASE_URL="postgres://postgres:postgres@127.0.0.1:55432/$database" \
    NEXORA_APP_DATABASE_URL="postgres://nexora_dev_app:nexora-local-app@127.0.0.1:55432/$database" \
    server/target/debug/nexora-worker &
  worker_pid=$!
fi
(cd web && exec node node_modules/vite/bin/vite.js --host 127.0.0.1) &
web_pid=$!
if [ "$database" = nexora_dev ]; then
  wait "$web_pid"
else
  sleep 1
  wait_for_service http://127.0.0.1:5173/ "$web_pid"
  (cd web && NEXORA_E2E_BASE_URL=http://127.0.0.1:5173 bunx playwright test)
fi
