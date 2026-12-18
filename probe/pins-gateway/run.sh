#!/usr/bin/env bash
# Probe, never a PR: each caller-check break must fail the named end-to-end tests, with the refactored
# test file and with main's test file beside it as `end_to_end_base`.
set -u
cd "$(dirname "$0")/../.."
OUT=${RUNNER_TEMP:-/tmp}/pins-gateway
mkdir -p "$OUT"
SUMMARY=$OUT/summary.txt
: > "$SUMMARY"
TB=crates/egress-gateway/tests/end_to_end_base.rs
cp probe/pins-gateway/end_to_end.base.rs "$TB"
A=only_the_expected_proxy_credentials_pass_on_both_paths
B=a_plain_websocket_handshake_meets_the_caller_check_first
C=a_refused_plain_caller_is_answered_before_its_body_is_read
D=only_a_caller_that_presents_other_credentials_is_recorded_and_none_reaches_policy
E=an_expected_token_that_is_empty_or_that_no_caller_could_present_refuses_startup
F=a_plaintext_upstream_is_no_longer_reachable_un_inspected
G=af_unix_pin_serves_connect_end_to_end
status=0
both() {  # log, then libtest arguments: run the refactored and main's tests in one cargo call
  local log=$OUT/$1.txt
  shift
  timeout 1500 cargo test --locked --no-fail-fast -p strands-box-egress-gateway --all-features \
    --test end_to_end --test end_to_end_base -- "$@" > "$log" 2>&1
}
outcome() {  # log, target, test: passed, FAILED or missing
  awk -v target="$2" -v name="$3" '
    /Running tests\/end_to_end_base\.rs/ {t = "end_to_end_base"; next}
    /Running tests\/end_to_end\.rs/ {t = "end_to_end"; next}
    t == target && $1 == "test" && $2 == name {print ($NF == "ok" ? "passed" : $NF); found = 1}
    END {if (!found) print "missing"}' "$1"
}
both as-written --exact "$A" "$B" "$C" "$D" "$E" "$F" "$G"
for name in "$A" "$B" "$C" "$D" "$E" "$F" "$G"; do
  echo "as written: $name: refactored $(outcome "$OUT/as-written.txt" end_to_end "$name"), main $(outcome "$OUT/as-written.txt" end_to_end_base "$name")" >> "$SUMMARY"
done
mutation() {  # name, then the tests it must fail
  local name=$1
  shift
  git checkout -q -- crates/egress-gateway/src
  if ! python3 -I probe/pins-gateway/mutate.py "$PWD" "$name" >> "$SUMMARY" 2>&1; then
    echo "$name: did not apply" >> "$SUMMARY"; status=1; return
  fi
  both "$name" --exact "$@"
  git checkout -q -- crates/egress-gateway/src
  for test in "$@"; do
    local new old
    new=$(outcome "$OUT/$name.txt" end_to_end "$test")
    old=$(outcome "$OUT/$name.txt" end_to_end_base "$test")
    local verdict=pin
    [ "$new" = FAILED ] || { verdict="NOT A PIN"; status=1; }
    echo "$name: $test: refactored $new, main $old: $verdict" >> "$SUMMARY"
  done
}
mutation M1 "$A" "$B" "$C" "$D"
mutation M2a "$A"
mutation M2b "$A"
mutation M3 "$A" "$B"
mutation M4 "$B"
mutation M5 "$C"
mutation M6 "$D"
mutation M7 "$A" "$D"
mutation M8 "$A" "$B" "$C" "$D"
mutation M9 "$D"
mutation M10 "$E"
mutation M11 "$F"
mutation M12 "$G"
rm -f "$TB"
cat "$SUMMARY"
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && { echo "## Pins for the gateway test refactor"; echo; sed 's/^/- /' "$SUMMARY"; } >> "$GITHUB_STEP_SUMMARY"
exit $status
