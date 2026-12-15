#!/bin/sh
# Verify the API health endpoint.
set -eu
if [ "${1:-}" = --help ]; then
  echo "Usage: NEXORA_API_URL=http://127.0.0.1:3000 $0"
  exit 0
fi
url=${NEXORA_API_URL:-http://127.0.0.1:3000}
timeout=${NEXORA_HEALTH_TIMEOUT:-5}
curl -fsS --max-time "$timeout" "${url%/}/health" >/dev/null
echo "API health check passed: ${url%/}/health"
