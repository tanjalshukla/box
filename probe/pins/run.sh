#!/usr/bin/env bash
# Probe, never a PR: each test the two perf PRs add passes as written, and fails once the code it checks is broken.
set -u
cd "$(dirname "$0")/../.."
OUT=${RUNNER_TEMP:-/tmp}/pins
mkdir -p "$OUT"
SUMMARY=$OUT/summary.txt
: > "$SUMMARY"
status=0
result() {  # the libtest line for one filtered test: passed, failed, or not run
  if grep -q '^test result: ok. 1 passed' "$1"; then echo passed
  elif grep -q '^test result: FAILED. 0 passed; 1 failed' "$1"; then echo failed
  else echo "not run"; fi
}
case_of() {  # label package target test patch
  local label=$1 package=$2 target=$3 test=$4 patch=$5
  cargo test --locked -p "$package" --all-features "$target" -- "$test" > "$OUT/$label.as-written.txt" 2>&1
  local written; written=$(result "$OUT/$label.as-written.txt")
  git apply "probe/pins/$patch" || { echo "$label: $patch did not apply" >> "$SUMMARY"; status=1; return; }
  cargo test --locked -p "$package" --all-features "$target" -- "$test" > "$OUT/$label.broken.txt" 2>&1
  local broken; broken=$(result "$OUT/$label.broken.txt")
  git apply -R "probe/pins/$patch"
  local verdict="not a pin"
  [ "$written" = passed ] && [ "$broken" = failed ] && verdict=pin
  [ "$verdict" = pin ] || status=1
  echo "$label: as written $written; with $patch $broken; $verdict" >> "$SUMMARY"
}
cargo build --locked -p strands-box -p strands-box-containment --all-features > "$OUT/build.txt" 2>&1 || { tail -40 "$OUT/build.txt"; exit 1; }
case_of hard-links-two-directories strands-box-containment --lib \
  hard_links_in_two_directories_each_pull_their_own_origin_libraries M1-key-without-the-directory.patch
case_of missing-read-names-every-link strands-box-containment --lib \
  a_missing_read_names_every_hard_link_of_the_image M2-record-a-walk-with-a-missing-read.patch
case_of ended-input-sent-at-once strands-box "--bin=strands-box-sock-alias" \
  ended_input_is_sent_without_the_coalescing_wait M3-the-old-coalescing-sleep.patch
case_of second-name-not-walked strands-box-containment --lib \
  a_hard_link_in_the_same_directory_is_walked_once M4-no-skip-of-a-walked-image.patch
case_of second-name-not-walked-record strands-box-containment --lib \
  a_hard_link_in_the_same_directory_is_walked_once M5-no-walk-recorded.patch
case_of window-deadline strands-box "--bin=strands-box-sock-alias" \
  writes_inside_the_window_go_out_together_while_the_input_stays_open M6-no-deadline-on-more-input.patch
case_of window-merges strands-box "--bin=strands-box-sock-alias" \
  writes_inside_the_window_go_out_together_while_the_input_stays_open M7-the-window-closes-at-once.patch
cat "$SUMMARY"
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && { echo "## Pins for the perf PRs"; echo; sed 's/^/- /' "$SUMMARY"; } >> "$GITHUB_STEP_SUMMARY"
exit $status
