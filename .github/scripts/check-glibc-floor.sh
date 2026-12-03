#!/usr/bin/env bash
# Fail if a Linux binary requires a newer glibc than the supported floor.
#
# Usage: check-glibc-floor.sh <binary> <floor>   e.g. check-glibc-floor.sh target/.../quichash 2.17
set -euo pipefail

bin=$1
floor=$2

versions=$(readelf -V --wide "$bin" | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | sed 's/^GLIBC_//' | sort -uV)
if [ -z "$versions" ]; then
  echo "error: $bin has no GLIBC version requirements (is it a glibc binary?)" >&2
  exit 1
fi

highest=$(tail -n1 <<<"$versions")
echo "$bin requires glibc symbol versions: $(tr '\n' ' ' <<<"$versions")"

if [ "$(printf '%s\n%s\n' "$highest" "$floor" | sort -V | tail -n1)" != "$floor" ]; then
  echo "error: $bin requires glibc $highest, above the supported floor of $floor. Symbols:" >&2
  readelf --dyn-syms --wide "$bin" | grep -F "@GLIBC_$highest" >&2 || true
  exit 1
fi

echo "OK: highest required glibc is $highest (floor $floor)"
