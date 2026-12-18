#!/usr/bin/env bash
# Probe, never a PR: why OpenCode's terminal panel fails in a Linux box. Evidence goes to $RUNNER_TEMP/out.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=$RUNNER_TEMP/out
mkdir -p "$OUT"
BIN=$GITHUB_WORKSPACE/target/debug
PY=/usr/bin/python3.12

{
  uname -a; head -3 /etc/os-release; id
  ls -la /dev/ptmx /dev/pts; mount | grep -E 'devpts| on /dev '
  sysctl kernel.apparmor_restrict_unprivileged_userns 2>/dev/null; "$PY" --version
} > "$OUT/0-env.txt" 2>&1

# 1. The control: the stand-in outside any box.
"$PY" -I "$HERE/probe.py" > "$OUT/1-standin-outside.txt" 2>&1

# 2. The stand-in as a box's agent, with strands-box and a minimal box.toml.
W=$RUNNER_TEMP/ptyprobe
mkdir -p "$W/work" "$W/home"
cp "$HERE/probe.py" "$W/probe.py"
echo '// No rule: the probe asks the box for nothing.' > "$W/policy.dw"
cat > "$W/box.toml" <<TOML
name = "pty-probe"
box_dir = "$W/state"
policy = "policy.dw"

[agent]
command = ["$PY", "-I", "$W/probe.py"]
workspace = "$W/work"
env = { PATH = "/usr/bin:/bin", HOME = "$W/home" }

[agent.filesystem]
read_file = ["$W/probe.py"]
read = ["/usr/lib/python3.12", "$W/home"]
exec = ["$PY", "/usr/lib/python3.12/lib-dynload"]
write = ["$W/home"]
TOML
cp "$W/box.toml" "$OUT/2-box.toml"
"$BIN/strands-box" run --config "$W/box.toml" < /dev/null > "$OUT/2-standin-in-box.txt" 2>&1
echo "strands-box exit $?" >> "$OUT/2-standin-in-box.txt"

# 3. OpenCode 2.6.1 in a box: the panel's own call, pty.create, through the e2e setup's profile.
export E2E_ROOT=$RUNNER_TEMP/oc-e2e
export E2E_BOX=$BIN/box
export E2E_OPENCODE_DIR=$RUNNER_TEMP/oc/node_modules/.bin
export E2E_POLICY=$GITHUB_WORKSPACE/resources/policies/scoped/policy.dw
export BOX_TELEMETRY=0
rustc -O "$GITHUB_WORKSPACE/probe/opencode-e2e/ping.rs" -o "$RUNNER_TEMP/ping" \
  && sudo install -m 0755 "$RUNNER_TEMP/ping" /usr/local/bin/e2e-mcp-ping
export E2E_PING=/usr/local/bin/e2e-mcp-ping
python3 -I "$GITHUB_WORKSPACE/probe/opencode-e2e/e2e.py" setup > "$OUT/3-setup.txt" 2>&1
cd "$E2E_ROOT/project" || exit 1
export BOX_HOME=$E2E_ROOT/boxhome PATH=$E2E_OPENCODE_DIR:$PATH
"$E2E_BOX" run oc-e2e -- api --standalone --print-logs pty.create -d '{}' < /dev/null \
  > "$OUT/3-opencode-pty-create.txt" 2>&1
echo "box run exit $?" >> "$OUT/3-opencode-pty-create.txt"
# The same run under strace, to name the failing call.
strace -f -qq -e trace=openat,open,ioctl -e signal=none -o "$RUNNER_TEMP/strace.txt" \
  "$E2E_BOX" run oc-e2e -- api --standalone --print-logs pty.create -d '{}' < /dev/null \
  > "$OUT/3-opencode-pty-create-strace.out.txt" 2>&1
echo "box run under strace exit $?" >> "$OUT/3-opencode-pty-create-strace.out.txt"
grep -E 'ptmx|/dev/pts|posix_openpt|TIOCGPTN|TIOCSPTLCK|TCGETS' "$RUNNER_TEMP/strace.txt" > "$OUT/3-strace-terminal-calls.txt"
wc -l < "$RUNNER_TEMP/strace.txt" > "$OUT/3-strace-size.txt"
cd "$GITHUB_WORKSPACE" || exit 1

# 4. A private devpts instance in an unprivileged user and mount namespace, outside Box.
bash "$HERE/devpts.sh" > "$OUT/4-private-devpts.txt" 2>&1

# 5. What the panel's shell meets next: the pack sets SHELL to the box's bash alias, and pty.create adds -l.
A=$RUNNER_TEMP/aliasroot/bin
mkdir -p "$A"
# A copy, not a link: the alias reads its own image name, and refuses its real one.
cp "$BIN/strands-box-sock-alias" "$A/bash"
{ echo '$ bash -l   (bash = the box Shell alias)'; "$A/bash" -l < /dev/null; echo "exit $?";
  echo '$ bash -lc true'; "$A/bash" -lc true < /dev/null; echo "exit $?"; } > "$OUT/5-alias-login-shell.txt" 2>&1
echo done
