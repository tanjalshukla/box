#!/usr/bin/env bash
# Probe, never a PR: each test #982 adds passes as written, and fails once the call it checks is undone.
set -u
cd "$(dirname "$0")/../.."
OUT=${RUNNER_TEMP:-/tmp}/pins
mkdir -p "$OUT"
SUMMARY=$OUT/summary.txt
: > "$SUMMARY"
status=0
result() {  # the libtest line for one exact test: passed, failed, or not run
  if grep -q '^test result: ok. 1 passed' "$1"; then echo passed
  elif grep -q '^test result: FAILED. 0 passed; 1 failed' "$1"; then echo failed
  else echo "not run"; fi
}
case_of() {  # label test patch
  local label=$1 test=$2 patch=$3
  cargo test --locked -p strands-box-cli-profile --all-features --lib -- --exact "$test" > "$OUT/$label.as-written.txt" 2>&1
  local written; written=$(result "$OUT/$label.as-written.txt")
  git apply "probe/982/$patch" || { echo "$label: $patch did not apply" >> "$SUMMARY"; status=1; return; }
  cargo test --locked -p strands-box-cli-profile --all-features --lib -- --exact "$test" > "$OUT/$label.broken.txt" 2>&1
  local broken; broken=$(result "$OUT/$label.broken.txt")
  echo "== $label with $patch"; grep -E -A3 'panicked|assertion' "$OUT/$label.broken.txt" | head -12
  git apply -R "probe/982/$patch"
  local verdict="not a pin"
  [ "$written" = passed ] && [ "$broken" = failed ] && verdict=pin
  [ "$verdict" = pin ] || status=1
  echo "$label: as written $written; with $patch $broken; $verdict" >> "$SUMMARY"
}
cargo test --locked -p strands-box-cli-profile --all-features --lib --no-run > "$OUT/build.txt" 2>&1 || { tail -40 "$OUT/build.txt"; exit 1; }
case_of same-command mcp::tests::a_server_that_shares_a_command_saves_its_program_resolved M1-same-command-call-undone.patch
case_of overlap mcp::tests::a_server_whose_wildcards_overlap_saves_its_program_resolved M2-overlap-call-undone.patch
cat "$SUMMARY"
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && { echo "## Pins for #982"; echo; sed 's/^/- /' "$SUMMARY"; } >> "$GITHUB_STEP_SUMMARY"
exit $status
