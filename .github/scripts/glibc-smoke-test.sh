#!/bin/sh
# Exercise a quichash binary inside an old-glibc container (e.g. centos:7, glibc 2.17):
# version, stdin, file hashing (memory-mapped), and a threaded scan + verify round trip.
#
# Usage: glibc-smoke-test.sh <binary> <expected-version> [<expected-glibc>]
set -eu

bin=$1
expected_version=$2
expected_glibc=${3:-}

if [ -n "$expected_glibc" ]; then
  libc=$(getconf GNU_LIBC_VERSION)
  echo "Running on: $libc"
  if [ "$libc" != "glibc $expected_glibc" ]; then
    echo "error: expected glibc $expected_glibc in this environment, found '$libc'" >&2
    exit 1
  fi
fi

test "$("$bin" version)" = "quichash v$expected_version"

# sha256("hello\n")
test "$(printf 'hello\n' | "$bin" -a sha256)" = \
  "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03  -"

work=$(mktemp -d)
mkdir -p "$work/data/sub"
printf 'alpha\n' >"$work/data/a.txt"
printf 'beta\n' >"$work/data/sub/b.txt"
head -c 4194304 /dev/zero >"$work/data/sub/zeros.bin"

"$bin" "$work/data/sub/zeros.bin"
"$bin" scan -d "$work/data" -b "$work/manifest"
"$bin" verify -b "$work/manifest.qh" -d "$work/data"

# A modified file must be reported as a mismatch (verify itself exits 0 either way).
printf 'changed\n' >"$work/data/a.txt"
if ! "$bin" verify -b "$work/manifest.qh" -d "$work/data" | grep -Eq '^ *Mismatches: +1$'; then
  echo "error: verify did not report the modified file as a mismatch" >&2
  exit 1
fi

rm -rf "$work"
echo "glibc smoke test passed"
