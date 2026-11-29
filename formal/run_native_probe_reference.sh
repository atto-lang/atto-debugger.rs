#!/usr/bin/env bash
# Local native reference only: no Atto compilation or runtime qualification.
set -euo pipefail
src="$(cd "$(dirname "$0")" && pwd)/native_probe_reference.c"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for cc in gcc clang; do
  "$cc" --version
  for opt in 0 2; do
    for stripped in 0 1; do
      bin="$tmp/$cc-$opt-$stripped"
      "$cc" -std=c11 -Wall -Wextra -Werror -O"$opt" -DSTRIPPED="$stripped" "$src" -o "$bin"
      "$bin"
      if [[ "$stripped" == 1 ]]; then
        nm "$bin" > "$tmp/symbols"
        if grep -E 'diagnostic_(state|probe)' "$tmp/symbols"; then
          echo "unexpected diagnostic symbol in stripped reference" >&2
          exit 1
        fi
      fi
    done
    for mutant in 1 2 3; do
      bin="$tmp/$cc-$opt-m$mutant"
      "$cc" -std=c11 -Wall -Wextra -Werror -O"$opt" -DMUTANT="$mutant" "$src" -o "$bin"
      status=0
      "$bin" >"$tmp/out" 2>"$tmp/err" || status=$?
      [[ "$status" == 1 ]]
      grep -q '^check failed:' "$tmp/err"
    done
  done
done
echo "scope=synthetic-native-reference baseline=8/8 negative_controls=12/12"
