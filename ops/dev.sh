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
# The database survives builds, so file-backed storage must survive them too.
# In particular, cargo clean must never remove HTML versions or Git objects
# while their database references remain. Preserve the old directory once.
data_root=${NEXORA_DEV_DATA_ROOT:-"$PWD/server/data"}
git_root="$data_root/dev-git/$database"
workspace_root=${NEXORA_WORKSPACE_ROOT:-"$data_root/workspaces/$database"}
knowledge_root=${NEXORA_KNOWLEDGE_ROOT:-"$data_root/knowledge/$database"}
legacy_git_root="$PWD/server/target/dev-git/$database"
if [ "$legacy_git_root" != "$git_root" ] && [ -d "$legacy_git_root" ]; then
  if [ -e "$git_root" ]; then
    echo "Both legacy and persistent storage exist: $legacy_git_root and $git_root" >&2
    echo "Move or merge them explicitly before starting the development services." >&2
    exit 1
  fi
  mkdir -p "$(dirname "$git_root")"
  mv "$legacy_git_root" "$git_root"
fi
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
mkdir -p "$git_root" "$workspace_root" "$knowledge_root" "$PWD/server/target/dev-directories"
NEXORA_ENV=development NEXORA_MIGRATE_ONLY=1 \
  NEXORA_GIT_ROOT="$git_root" \
  NEXORA_WORKSPACE_ROOT="$workspace_root" \
  NEXORA_KNOWLEDGE_ROOT="$knowledge_root" \
  DATABASE_URL="postgres://postgres:postgres@127.0.0.1:55432/$database" \
  NEXORA_APP_DATABASE_URL="postgres://nexora_dev_app:nexora-local-app@127.0.0.1:55432/$database" \
  server/target/debug/nexora-api
NEXORA_ENV=development NEXORA_HTTP_ADDR=${NEXORA_HTTP_ADDR:-127.0.0.1:3000} \
  NEXORA_GIT_ROOT="$git_root" \
  NEXORA_WORKSPACE_ROOT="$workspace_root" \
  NEXORA_KNOWLEDGE_ROOT="$knowledge_root" \
  NEXORA_GIT_HTTP_BASE="http://127.0.0.1:3000/git" \
  NEXORA_SSH_ADDR="127.0.0.1:${NEXORA_SSH_PORT:-2222}" \
  NEXORA_GIT_SSH_BASE="ssh://git@127.0.0.1:${NEXORA_SSH_PORT:-2222}" \
  NEXORA_AGENT_DIRECTORY_ALLOWLIST="$PWD/server/target/dev-directories" \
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
wait_for_service "${NEXORA_API_URL:-http://127.0.0.1:3000}/health" "$api_pid"
compose exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d "$database" < server/seed.sql
cargo build --locked --manifest-path server/Cargo.toml --bin nexora-worker
NEXORA_WORKER_POLL_MS=500 \
  NEXORA_GIT_ROOT="$git_root" \
  NEXORA_WORKSPACE_ROOT="$workspace_root" \
  NEXORA_KNOWLEDGE_ROOT="$knowledge_root" \
  DATABASE_URL="postgres://postgres:postgres@127.0.0.1:55432/$database" \
  NEXORA_APP_DATABASE_URL="postgres://nexora_dev_app:nexora-local-app@127.0.0.1:55432/$database" \
  server/target/debug/nexora-worker &
worker_pid=$!
(cd web && exec node node_modules/vite/bin/vite.js --host 127.0.0.1) &
web_pid=$!
if [ "$database" = nexora_dev ]; then
  wait "$web_pid"
else
  sleep 1
  wait_for_service http://127.0.0.1:5173/ "$web_pid"
  (cd web && NEXORA_E2E_BASE_URL=${NEXORA_E2E_BASE_URL:-http://127.0.0.1:${NEXORA_WEB_PORT:-5173}} bunx playwright test)
fi
