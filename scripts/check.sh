#!/bin/sh
# Runs `semguard check --format github`, as setup-semguard does after installing it.
# `SEMGUARD_ARGS` are more arguments to `semguard check`, and `SEMGUARD_SARIF`, if set,
# also writes a SARIF 2.1.0 report to that path from the warm cache.

set -eu

status=0
# shellcheck disable=SC2086 # SEMGUARD_ARGS is split into arguments, as a shell would
set -- ${SEMGUARD_ARGS:-}
echo "semguard check --format github $*"
semguard check --format github "$@" || status=$?

if [ -n "${SEMGUARD_SARIF:-}" ]; then
  sarif_dir=$(dirname "$SEMGUARD_SARIF")
  mkdir -p "$sarif_dir"
  sarif_status=0
  echo "semguard check --format sarif $* > $SEMGUARD_SARIF"
  semguard check --format sarif "$@" > "$SEMGUARD_SARIF" || sarif_status=$?
  if [ "$status" -eq 0 ]; then
    status=$sarif_status
  fi
fi

exit "$status"
