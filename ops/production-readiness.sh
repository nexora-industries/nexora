#!/bin/sh
set -eu
usage() { echo "Usage: $0 --static-only --dist web/dist"; }
if [ "${1:-}" = --help ]; then usage; exit 0; fi
if [ "$#" -ne 3 ] || [ "$1" != --static-only ] || [ "$2" != --dist ]; then
  usage >&2
  exit 2
fi
dist=$3
test -s "$dist/index.html" && test -d "$dist/assets" || { echo "Missing Web build" >&2; exit 1; }
# Do not print matching lines, which may include credentials or a minified bundle.
if grep -rEl '(/dev[-/]login|/dev/sessions|[Ii]dentity[Pp]icker|切换测试身份|Nexora-demo-42|星图科技|青松设计|林序|陈安|周宁|"(atlas|pine|lin|chen|zhou)")' "$dist"; then
  echo "Development identity found in production assets" >&2
  exit 1
else
  result=$?
  [ "$result" -eq 1 ] || exit "$result"
fi
