#!/bin/sh
# Generate checksums for release binaries and the production Web bundle.
set -eu
if [ "${1:-}" = --help ]; then
  echo "Usage: $0 [output-file]"
  exit 0
fi
output=${1:-release-manifest.txt}
checksum() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}
: > "$output"
for binary in nexora-api nexora-worker nexora-runner; do
  file="server/target/release/$binary"
  [ -f "$file" ] || { echo "Missing release artifact: $file" >&2; exit 1; }
  printf '%s  %s\n' "$(checksum "$file")" "$file" >> "$output"
done
[ -d web/dist ] || { echo "Missing Web build: web/dist" >&2; exit 1; }
for file in $(find web/dist -type f | sort); do
  printf '%s  %s\n' "$(checksum "$file")" "$file" >> "$output"
done
echo "Release manifest written to $output"
