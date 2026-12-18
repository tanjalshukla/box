"""Apply one broken variant to the worktree's code, or undo it. Usage: mutate.py <name>|undo"""

import pathlib
import subprocess
import sys

WT = pathlib.Path(__file__).resolve().parents[2]
SYNC = "crates/cli/profile/src/storage_sync.rs"
EDIT = "crates/cli/profile/src/storage_edit.rs"

MUTATIONS = {
    # step(): a box-only change no longer stays
    "kept-branch": (SYNC, "        Some(last) if last == host => Step::Kept,\n", ""),
    # follow(): a value with no record keeps the box's copy, as a synced file does
    "no-record-adopts": (
        EDIT,
        "step(now.as_ref(), Some(recorded.and_then(Option::as_ref)), &held)",
        "step(now.as_ref(), recorded.map(Option::as_ref), &held)",
    ),
    # value_entry(): key order counts as a change
    "unsorted-hash": (
        SYNC,
        "    entry(sorted(value).to_string().as_bytes())\n",
        "    entry(value.to_string().as_bytes())\n",
    ),
    # Record::set_values(): a run drops the record of the paths another workspace keeps
    "record-insert": (
        SYNC,
        "        self.values\n            .entry(relative.to_string())\n            .or_default()\n            .extend(values);\n",
        "        self.values.insert(relative.to_string(), values);\n",
    ),
}


def undo():
    for path in {SYNC, EDIT}:
        text = subprocess.run(["git", "-C", str(WT), "show", f"HEAD:{path}"], check=True, capture_output=True).stdout
        (WT / path).write_bytes(text)
    print("restored", SYNC, EDIT)


def main(name):
    if name == "undo":
        undo()
        return
    path, old, new = MUTATIONS[name]
    file = WT / path
    text = file.read_text()
    if text.count(old) != 1:
        sys.exit(f"{name}: the text to change appears {text.count(old)} times in {path}")
    file.write_text(text.replace(old, new))
    print("applied", name, "to", path)


if __name__ == "__main__":
    main(sys.argv[1])
