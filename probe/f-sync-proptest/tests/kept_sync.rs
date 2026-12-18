//! Random sequences of host edits, box edits, removals, broken and missing files, and runs in two
//! workspaces, against the real `storage_sync::copy_files` of PR #961, compared after each run
//! with a small model of the three-way rule.
//!
//! `copy_files` is the entry `box run` calls: it takes the storage lock, loads copies.json, runs
//! `update_values` (`Edit::follow`, then `step`) or the first copy, and saves the record.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;
use serde_json::{Map, Value, json};
use strands_box_cli_profile::lang::Storage;
use strands_box_cli_profile::mcp::Format;
use strands_box_cli_profile::storage_edit::Edit;
use strands_box_cli_profile::storage_files::{Refusals, StorageFile};
use strands_box_cli_profile::storage_sync::{self, Copied};

// --- key paths and values ---

/// Each path a side writes: three kept ones, two outside `keep`, and the parent of three.
const PATHS: [&[&str]; 6] = [&["a"], &["p", "w1"], &["p", "w2"], &["z"], &["p", "o"], &["p"]];
/// The leaves of a random start.
const LEAVES: [usize; 5] = [0, 1, 2, 3, 4];

/// Two projects of one profile: each keeps `a` and its own path below `p`, as the Codex pack
/// keeps `projects."<workspace>".trust_level`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ws {
    One,
    Two,
}

fn path(index: usize) -> Vec<String> {
    PATHS[index].iter().map(|key| (*key).to_string()).collect()
}

fn keep(ws: Ws) -> Vec<Vec<String>> {
    match ws {
        Ws::One => vec![path(0), path(1)],
        Ws::Two => vec![path(0), path(2)],
    }
}

/// The values a side writes; 4 and 5 are one table in two key orders. TOML has no null.
fn value(format: Format, index: usize) -> Value {
    let count = if format == Format::Json { 9 } else { 8 };
    match index % count {
        0 => json!(1),
        1 => json!(2),
        2 => json!("s"),
        3 => json!(true),
        4 => json!({"m": 1, "n": 2}),
        5 => json!({"n": 2, "m": 1}),
        6 => json!([1, 2]),
        7 => json!({"m": 1}),
        _ => Value::Null,
    }
}

/// `path` as `storage_edit::shown` writes it, for these bare keys.
fn shown(path: &[String]) -> String {
    path.join(".")
}

// --- one value at a path, as JSON reads and writes it ---

fn get<'v>(document: &'v Value, path: &[String]) -> Option<&'v Value> {
    let (last, parents) = path.split_last()?;
    let mut map = document.as_object()?;
    for key in parents {
        map = map.get(key)?.as_object()?;
    }
    map.get(last)
}

/// Put `value` at `path`, making each missing table; refused below a value that is not a table.
fn put(document: &mut Value, path: &[String], value: Value) -> bool {
    let Some((last, parents)) = path.split_last() else {
        return false;
    };
    let mut current = document;
    for key in parents {
        let Value::Object(map) = current else {
            return false;
        };
        current = map
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    let Value::Object(map) = current else {
        return false;
    };
    map.insert(last.clone(), value);
    true
}

/// Remove the value at `path`; nothing to do below a missing table, refused below a value that is
/// not a table.
fn remove(document: &mut Value, path: &[String]) -> bool {
    let Some((last, parents)) = path.split_last() else {
        return false;
    };
    let mut current = document;
    for key in parents {
        match current.get_mut(key) {
            Some(next @ Value::Object(_)) => current = next,
            Some(_) => return false,
            None => return true,
        }
    }
    match current {
        Value::Object(map) => {
            map.shift_remove(last);
            true
        }
        _ => false,
    }
}

/// A side's own edit: it writes over a parent that is not a table.
fn force(document: &mut Value, path: &[String], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut current = document;
    for key in parents {
        if !current.is_object() {
            *current = Value::Object(Map::new());
        }
        let Value::Object(map) = current else {
            unreachable!()
        };
        let next = map
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !next.is_object() {
            *next = Value::Object(Map::new());
        }
        current = next;
    }
    if let Value::Object(map) = current {
        map.insert(last.clone(), value);
    }
}

// --- files as a side writes them ---

/// The same value with each table's keys in another order, as `layout` picks.
fn reorder(value: &Value, layout: u8, depth: u8) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map
                .iter()
                .map(|(key, inner)| (key.clone(), reorder(inner, layout, depth + 1)))
                .collect();
            if layout & (2 << depth.min(2)) != 0 {
                entries.reverse();
            }
            Value::Object(entries.into_iter().collect())
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| reorder(item, layout, depth)).collect())
        }
        other => other.clone(),
    }
}

fn toml_inline(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(key, inner)| format!("{key} = {}", toml_inline(inner)))
                .collect();
            if parts.is_empty() {
                "{}".to_string()
            } else {
                format!("{{ {} }}", parts.join(", "))
            }
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(toml_inline).collect::<Vec<_>>().join(", ")
        ),
        Value::String(text) => format!("{text:?}"),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Null => unreachable!("TOML has no null"),
    }
}

/// TOML text for `document`: tables inline, as `[table]` headers, or as dotted keys.
fn toml_text(document: &Value, layout: u8) -> String {
    let Value::Object(root) = document else {
        unreachable!("a TOML document is a table")
    };
    let mut head = String::new();
    let mut tail = String::new();
    if layout & 16 != 0 {
        head.push_str("# written by hand\n");
    }
    for (key, inner) in root {
        match (inner, (layout >> 5) % 4) {
            (Value::Object(map), 1) => {
                tail.push_str(&format!("[{key}]\n"));
                for (child, value) in map {
                    tail.push_str(&format!("{child} = {}\n", toml_inline(value)));
                }
            }
            (Value::Object(map), 2) if !map.is_empty() => {
                for (child, value) in map {
                    head.push_str(&format!("{key}.{child} = {}\n", toml_inline(value)));
                }
            }
            (Value::Object(map), 3) => {
                let mut nested = String::new();
                tail.push_str(&format!("[{key}]\n"));
                for (child, value) in map {
                    match value {
                        Value::Object(leaf) => {
                            nested.push_str(&format!("[{key}.{child}]\n"));
                            for (name, item) in leaf {
                                nested.push_str(&format!("{name} = {}\n", toml_inline(item)));
                            }
                        }
                        _ => tail.push_str(&format!("{child} = {}\n", toml_inline(value))),
                    }
                }
                tail.push_str(&nested);
            }
            _ => head.push_str(&format!("{key} = {}\n", toml_inline(inner))),
        }
    }
    head + tail.as_str()
}

fn text(format: Format, document: &Value, layout: u8) -> String {
    let document = reorder(document, layout, 0);
    match format {
        Format::Json if layout & 1 == 0 => {
            serde_json::to_string_pretty(&document).expect("JSON") + "\n"
        }
        Format::Json => serde_json::to_string(&document).expect("JSON"),
        Format::Toml => toml_text(&document, layout),
    }
}

fn broken(format: Format) -> &'static str {
    match format {
        Format::Json => "{\"a\": ",
        Format::Toml => "a = [",
    }
}

fn parse(format: Format, text: &str) -> Value {
    format.parse(text).expect("a copy that parses")
}

/// `value` with each table that holds nothing removed, from the leaves up.
fn without_empty_tables(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, inner)| (key, without_empty_tables(inner)))
                .filter(|(_, inner)| !matches!(inner, Value::Object(map) if map.is_empty()))
                .collect(),
        ),
        other => other,
    }
}

// --- the model ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostFile {
    Parses,
    Broken,
    Gone,
}

/// What the rule says the files hold.
#[derive(Clone, Debug)]
struct Model {
    host: Value,
    host_file: HostFile,
    /// The copy in storage, or `None` when it is gone.
    copy: Option<Value>,
    copy_broken: bool,
    /// copies.json `values` for the file, by shown path: what the host held when box last took
    /// it, `None` when the host lacked it. A path with no entry has no record.
    record: BTreeMap<String, Option<Value>>,
}

#[derive(Debug, PartialEq)]
enum Expect {
    Fails,
    Lines(Vec<String>),
}

impl Model {
    /// One run in `ws`, by the rule, and the lines it prints.
    fn run(&mut self, ws: Ws, relative: &str, source: &str) -> Expect {
        let keep = keep(ws);
        let Some(copy) = self.copy.as_mut() else {
            return match self.host_file {
                HostFile::Gone => Expect::Lines(Vec::new()),
                HostFile::Broken => Expect::Fails,
                HostFile::Parses => {
                    let mut fresh = Value::Object(Map::new());
                    let mut any = false;
                    for path in &keep {
                        if let Some(value) = get(&self.host, path) {
                            put(&mut fresh, path, value.clone());
                            any = true;
                        }
                    }
                    if any {
                        self.copy = Some(fresh);
                        self.copy_broken = false;
                        self.record = keep
                            .iter()
                            .map(|path| (shown(path), get(&self.host, path).cloned()))
                            .collect();
                    }
                    Expect::Lines(Vec::new())
                }
            };
        };
        match self.host_file {
            HostFile::Gone => return Expect::Lines(Vec::new()),
            HostFile::Broken => {
                return Expect::Lines(vec![format!(
                    "did not update {relative}: `storage.files[0]`: the host file is not "
                )]);
            }
            HostFile::Parses if self.copy_broken => return Expect::Fails,
            HostFile::Parses => {}
        }
        let before = copy.clone();
        let (mut copied, mut replaced, mut removed, mut removed_edits, mut blocked) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for path in &keep {
            let name = shown(path);
            let host = get(&self.host, path).cloned();
            let held = get(&before, path).cloned();
            // With no record, the host wins: the record reads as "the host lacked it".
            let last = self.record.get(&name).cloned().flatten();
            if host != held && last != host {
                let named = format!("{name} in {relative}");
                let written = match &host {
                    Some(value) => put(copy, path, value.clone()),
                    None => remove(copy, path),
                };
                if !written {
                    blocked.push(named);
                    continue;
                }
                if host.is_none() && last == held {
                    removed.push(named);
                } else if host.is_none() {
                    removed_edits.push(named);
                } else if last == held {
                    copied.push(named);
                } else {
                    replaced.push(named);
                }
            }
            self.record.insert(name, host);
        }
        let mut lines = Vec::new();
        if !copied.is_empty() {
            lines.push(format!("updated {} from {source}", copied.join(", ")));
        }
        if !replaced.is_empty() {
            lines.push(format!(
                "replaced the box's edit of {} with the host's version from {source}",
                replaced.join(", ")
            ));
        }
        if !removed.is_empty() {
            lines.push(format!(
                "removed {}, which {source} no longer has",
                removed.join(", ")
            ));
        }
        if !removed_edits.is_empty() {
            lines.push(format!(
                "removed the box's edit of {}, which {source} no longer has",
                removed_edits.join(", ")
            ));
        }
        for named in blocked {
            lines.push(format!(
                "did not update {named}: a value above it in the copy is not a table"
            ));
        }
        Expect::Lines(lines)
    }
}

// --- the real files ---

struct Fixture {
    _directory: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    format: Format,
}

impl Fixture {
    fn new(format: Format) -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let home = directory.path().canonicalize().expect("canonical");
        let root = home.join(".strands/box/storage/p/default");
        std::fs::create_dir_all(root.join("home")).expect("storage");
        std::fs::create_dir_all(home.join(".strands/box/r/r")).expect("a run folder");
        Self {
            _directory: directory,
            home,
            root,
            format,
        }
    }

    fn name(&self) -> &'static str {
        match self.format {
            Format::Json => "s.json",
            Format::Toml => "s.toml",
        }
    }

    fn host_path(&self) -> PathBuf {
        self.home.join(self.name())
    }

    fn relative(&self) -> String {
        format!("home/{}", self.name())
    }

    fn source(&self) -> String {
        format!("~/{}", self.name())
    }

    fn target(&self) -> PathBuf {
        self.root.join(self.relative())
    }

    /// A `sync = true` row with `kind` and `keep` for the host file `name`, as row `index`.
    fn row(&self, name: &str, keep: Vec<Vec<String>>, index: usize) -> StorageFile {
        let relative = format!("home/{name}");
        StorageFile {
            source: self.home.join(name),
            target: self.root.join(&relative),
            relative,
            optional: true,
            at: format!("storage.files[{index}]"),
            edit: Some(Edit {
                kind: self.format,
                keep: Some(keep),
                set: Vec::new(),
                fill: false,
            }),
            sync: true,
            exclude: Vec::new(),
        }
    }

    fn storage(&self, files: Vec<StorageFile>) -> Storage {
        Storage {
            root: self.root.clone(),
            directories: vec![self.root.join("home")],
            tool_states: Vec::new(),
            launcher_caches: Vec::new(),
            files,
            skipped: Vec::new(),
            links: Vec::new(),
            hooks: Vec::new(),
            hook_scripts: Vec::new(),
            refusals: Refusals {
                home: self.home.clone(),
                roots: vec![
                    (self.home.join("work/app"), "the workspace".into()),
                    (self.home.join(".strands/box"), "the box home".into()),
                ],
                shipped: None,
                protected: Vec::new(),
            },
        }
    }

    fn run(&self, ws: Ws) -> Result<Copied, String> {
        self.run_rows(vec![self.row(self.name(), keep(ws), 0)])
    }

    fn run_rows(&self, files: Vec<StorageFile>) -> Result<Copied, String> {
        self.run_in(files, "r")
    }

    /// One `box run`, with its own run folder `r/<run>`.
    fn run_in(&self, files: Vec<StorageFile>, run: &str) -> Result<Copied, String> {
        let folder = self.home.join(".strands/box/r").join(run);
        std::fs::create_dir_all(&folder).expect("a run folder");
        storage_sync::copy_files(&self.storage(files), &folder, &self.home, &self.home)
            .map_err(|error| error.to_string())
    }

    fn read(path: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    /// copies.json `values` for the file, as `None` (host lacked it) or the entry's SHA-256.
    fn record(&self) -> BTreeMap<String, Option<String>> {
        let Some(text) = Self::read(&self.root.join(storage_sync::RECORD)) else {
            return BTreeMap::new();
        };
        let record: Value = serde_json::from_str(&text).expect("copies.json");
        record["values"][self.relative()]
            .as_object()
            .map(|values| {
                values
                    .iter()
                    .map(|(path, entry)| {
                        (path.clone(), entry["sha256"].as_str().map(str::to_string))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The SHA-256 of `value` as JSON with each table's keys in order, as the PR states the record.
fn sha256(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<_> = map.iter().collect();
                keys.sort_by(|left, right| left.0.cmp(right.0));
                Value::Object(
                    keys.into_iter()
                        .map(|(key, inner)| (key.clone(), sorted(inner)))
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    ring::digest::digest(&ring::digest::SHA256, sorted(value).to_string().as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// --- the steps of a case ---

#[derive(Clone, Debug)]
enum Act {
    Set { host: bool, path: usize, value: usize },
    Remove { host: bool, path: usize },
    Break { host: bool },
    Gone { host: bool },
    Restore { host: bool },
    Relayout { host: bool, layout: u8 },
    Run(Ws),
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => (any::<bool>(), 0..PATHS.len(), 0..9usize)
            .prop_map(|(host, path, value)| Act::Set { host, path, value }),
        2 => (any::<bool>(), 0..PATHS.len()).prop_map(|(host, path)| Act::Remove { host, path }),
        1 => any::<bool>().prop_map(|host| Act::Break { host }),
        1 => any::<bool>().prop_map(|host| Act::Gone { host }),
        1 => any::<bool>().prop_map(|host| Act::Restore { host }),
        1 => (any::<bool>(), any::<u8>()).prop_map(|(host, layout)| Act::Relayout { host, layout }),
        4 => prop_oneof![Just(Ws::One), Just(Ws::Two)].prop_map(Act::Run),
    ]
}

/// A start: the host's leaves, and the leaves of a copy an earlier `box` made once, or none.
type Start = (Vec<Option<usize>>, Option<Vec<Option<usize>>>, u8, u8);

fn start() -> impl Strategy<Value = Start> {
    let leaves = || prop::collection::vec(prop::option::of(0..9usize), LEAVES.len());
    (leaves(), prop::option::of(leaves()), any::<u8>(), any::<u8>())
}

fn document(format: Format, leaves: &[Option<usize>]) -> Value {
    let mut document = Value::Object(Map::new());
    for (&index, leaf) in LEAVES.iter().zip(leaves) {
        if let Some(choice) = leaf {
            force(&mut document, &path(index), value(format, *choice));
        }
    }
    document
}

/// Set up `start` with no record, as the first run after #961 finds it.
fn begin(format: Format, start: &Start) -> (Fixture, Model) {
    let fixture = Fixture::new(format);
    let (host, copy, host_layout, copy_layout) = start;
    let host = document(format, host);
    std::fs::write(fixture.host_path(), text(format, &host, *host_layout)).expect("host");
    let copy = copy.as_ref().map(|leaves| document(format, leaves));
    if let Some(copy) = &copy {
        std::fs::write(fixture.target(), text(format, copy, *copy_layout)).expect("copy");
    }
    let model = Model {
        host,
        host_file: HostFile::Parses,
        copy,
        copy_broken: false,
        record: BTreeMap::new(),
    };
    (fixture, model)
}

/// Apply a side's step to the files and the model.
fn edit(fixture: &Fixture, model: &mut Model, act: &Act) {
    let format = fixture.format;
    let host_path = fixture.host_path();
    let target = fixture.target();
    match *act {
        Act::Set { host: true, path: at, value: choice } => {
            force(&mut model.host, &path(at), value(format, choice));
            model.host_file = HostFile::Parses;
            std::fs::write(&host_path, text(format, &model.host, 0)).expect("host");
        }
        Act::Remove { host: true, path: at } => {
            remove(&mut model.host, &path(at));
            model.host_file = HostFile::Parses;
            std::fs::write(&host_path, text(format, &model.host, 0)).expect("host");
        }
        Act::Break { host: true } => {
            model.host_file = HostFile::Broken;
            std::fs::write(&host_path, broken(format)).expect("host");
        }
        Act::Gone { host: true } => {
            model.host_file = HostFile::Gone;
            let _ = std::fs::remove_file(&host_path);
        }
        Act::Restore { host: true } => {
            model.host_file = HostFile::Parses;
            std::fs::write(&host_path, text(format, &model.host, 0)).expect("host");
        }
        Act::Relayout { host: true, layout } => {
            if model.host_file == HostFile::Parses {
                std::fs::write(&host_path, text(format, &model.host, layout)).expect("host");
            }
        }
        Act::Set { host: false, path: at, value: choice } => {
            let copy = model.copy.get_or_insert_with(|| Value::Object(Map::new()));
            force(copy, &path(at), value(format, choice));
            model.copy_broken = false;
            std::fs::write(&target, text(format, copy, 0)).expect("copy");
        }
        Act::Remove { host: false, path: at } => {
            let copy = model.copy.get_or_insert_with(|| Value::Object(Map::new()));
            remove(copy, &path(at));
            model.copy_broken = false;
            std::fs::write(&target, text(format, copy, 0)).expect("copy");
        }
        Act::Break { host: false } => {
            if model.copy.is_some() {
                model.copy_broken = true;
                std::fs::write(&target, broken(format)).expect("copy");
            }
        }
        Act::Gone { host: false } => {
            model.copy = None;
            model.copy_broken = false;
            let _ = std::fs::remove_file(&target);
        }
        Act::Restore { host: false } => {
            if model.copy_broken
                && let Some(copy) = &model.copy
            {
                std::fs::write(&target, text(format, copy, 0)).expect("copy");
            }
            model.copy_broken = false;
        }
        Act::Relayout { host: false, layout } => {
            if let (Some(copy), false) = (&model.copy, model.copy_broken) {
                std::fs::write(&target, text(format, copy, layout)).expect("copy");
            }
        }
        Act::Run(_) => unreachable!(),
    }
}

/// One run, real and modelled, and each check after it.
fn run(fixture: &Fixture, model: &mut Model, ws: Ws) -> Result<(), TestCaseError> {
    let format = fixture.format;
    let host_before = Fixture::read(&fixture.host_path());
    let copy_before = Fixture::read(&fixture.target());
    let record_before = fixture.record();
    let real = fixture.run(ws);
    let modelled = model.run(ws, &fixture.relative(), &fixture.source());
    prop_assert_eq!(
        Fixture::read(&fixture.host_path()),
        host_before,
        "a run never writes the host file"
    );
    match (&real, &modelled) {
        (Err(_), Expect::Fails) => {
            prop_assert_eq!(Fixture::read(&fixture.target()), copy_before, "a failed run");
            prop_assert_eq!(fixture.record(), record_before, "a failed run");
            return Ok(());
        }
        (Ok(copied), Expect::Lines(lines)) => {
            prop_assert_eq!(copied.synced.len(), lines.len(), "lines {:?}", copied.synced);
            for (said, want) in copied.synced.iter().zip(lines) {
                if want.ends_with("is not ") {
                    prop_assert!(said.starts_with(want.as_str()), "{said:?} vs {want:?}");
                } else {
                    prop_assert_eq!(said, want);
                }
            }
        }
        _ => prop_assert!(false, "the run gave {real:?}; the rule says {modelled:?}"),
    }
    let copy_now = Fixture::read(&fixture.target());
    match (&model.copy, model.copy_broken) {
        (None, _) => prop_assert!(copy_now.is_none(), "no copy: {copy_now:?}"),
        (Some(_), true) => prop_assert_eq!(&copy_now, &copy_before, "a broken copy stays"),
        (Some(copy), false) => {
            let text = copy_now.clone().expect("a copy");
            // toml_edit writes no table for a dotted table that a removal empties (`p.w2 = 1`
            // without `w2`), and keeps a `[p]` header, so TOML compares without empty tables.
            let (held, want) = match format {
                Format::Toml => (
                    without_empty_tables(parse(format, &text)),
                    without_empty_tables(copy.clone()),
                ),
                Format::Json => (parse(format, &text), copy.clone()),
            };
            prop_assert_eq!(&held, &want, "the copy holds\n{}", text);
        }
    }
    let changed = matches!(&modelled, Expect::Lines(lines) if lines.iter().any(|line| {
        line.starts_with("updated") || line.starts_with("replaced") || line.starts_with("removed")
    }));
    if !changed && copy_before.is_some() {
        prop_assert_eq!(&copy_now, &copy_before, "a run that changes no value leaves the text");
    }
    let want: BTreeMap<String, Option<String>> = model
        .record
        .iter()
        .map(|(path, held)| (path.clone(), held.as_ref().map(sha256)))
        .collect();
    prop_assert_eq!(fixture.record(), want, "copies.json values");
    Ok(())
}

fn case(format: Format, start: &Start, acts: &[Act]) -> Result<(), TestCaseError> {
    let (fixture, mut model) = begin(format, start);
    for act in acts {
        match act {
            Act::Run(ws) => run(&fixture, &mut model, *ws)?,
            other => edit(&fixture, &mut model, other),
        }
    }
    Ok(())
}

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(500)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: cases(), max_shrink_iters: 20_000, ..ProptestConfig::default() })]

    /// Each kept value of a JSON file follows the rule over any sequence.
    #[test]
    fn json_kept_values_follow_the_rule(
        begun in start(),
        acts in prop::collection::vec(act(), 1..40),
    ) {
        case(Format::Json, &begun, &acts)?;
    }

    /// Each kept value of a TOML file, as Codex's config.toml, follows the rule over any sequence.
    #[test]
    fn toml_kept_values_follow_the_rule(
        begun in start(),
        acts in prop::collection::vec(act(), 1..40),
    ) {
        case(Format::Toml, &begun, &acts)?;
    }

    /// Two runs at once, one in each project, end as one of the two orders.
    #[test]
    fn two_runs_at_once_end_as_one_after_the_other(
        begun in start(),
        json in any::<bool>(),
        first in prop::collection::vec(act(), 0..12),
    ) {
        let format = if json { Format::Json } else { Format::Toml };
        let (fixture, mut model) = begin(format, &begun);
        for act in first.iter().filter(|act| !matches!(act, Act::Run(_))) {
            edit(&fixture, &mut model, act);
        }
        let (relative, source) = (fixture.relative(), fixture.source());
        let mut orders = Vec::new();
        for (a, b) in [(Ws::One, Ws::Two), (Ws::Two, Ws::One)] {
            let mut serial = model.clone();
            serial.run(a, &relative, &source);
            serial.run(b, &relative, &source);
            orders.push(serial);
        }
        let fixture = Arc::new(fixture);
        let barrier = Arc::new(Barrier::new(2));
        let threads: Vec<_> = [Ws::One, Ws::Two]
            .into_iter()
            .map(|ws| {
                let (fixture, barrier) = (Arc::clone(&fixture), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    let row = fixture.row(fixture.name(), keep(ws), 0);
                    barrier.wait();
                    fixture.run_in(vec![row], &format!("{ws:?}")).map(|_| ())
                })
            })
            .collect();
        for thread in threads {
            let _ = thread.join().expect("a run");
        }
        let copy_now = Fixture::read(&fixture.target());
        let record_now = fixture.record();
        let matches = |serial: &Model| {
            let copy_ok = match (&serial.copy, serial.copy_broken) {
                (None, _) => copy_now.is_none(),
                (Some(_), true) => copy_now.as_deref() == Some(broken(format)),
                (Some(copy), false) => copy_now
                    .as_deref()
                    .is_some_and(|text| format.parse(text).ok().as_ref() == Some(copy)),
            };
            let want: BTreeMap<String, Option<String>> = serial
                .record
                .iter()
                .map(|(path, held)| (path.clone(), held.as_ref().map(sha256)))
                .collect();
            copy_ok && record_now == want
        };
        prop_assert!(
            orders.iter().any(matches),
            "copy {:?}, record {:?}; in order {:?} / {:?}",
            copy_now, record_now, orders[0], orders[1]
        );
    }
}

// --- probes: edges the rule's text leaves open; each asserts what the rule promises ---

fn json_of(path: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("a file")).expect("JSON")
}

/// Key paths from dotted names.
fn keys(paths: &[&str]) -> Vec<Vec<String>> {
    paths
        .iter()
        .map(|path| path.split('.').map(str::to_string).collect())
        .collect()
}

/// A JSON host file that parses but holds no table, such as `null`: the rule leaves the kept
/// values for a host file that does not parse.
#[test]
#[ignore = "probe"]
fn probe_a_json_host_file_that_is_not_a_table() {
    for host in ["null", "[]", "5"] {
        let fixture = Fixture::new(Format::Json);
        std::fs::write(fixture.host_path(), r#"{"a": 1, "p": {"w1": 1}}"#).expect("host");
        fixture.run(Ws::One).expect("a first copy");
        std::fs::write(fixture.target(), r#"{"a": 2, "p": {"w1": 1}}"#).expect("a box edit");
        std::fs::write(fixture.host_path(), host).expect("host");
        let lines = fixture.run(Ws::One).expect("a run").synced;
        let copy = json_of(&fixture.target());
        std::fs::write(fixture.host_path(), r#"{"a": 1, "p": {"w1": 1}}"#).expect("host");
        let back = fixture.run(Ws::One).expect("a run").synced;
        let after = json_of(&fixture.target());
        println!("host {host}: {lines:?} -> copy {copy}; host back: {back:?} -> copy {after}");
        assert_eq!(copy["a"], json!(2), "host {host}: the box's edit of a, which the host did not change");
    }
}

/// Two kept paths, one inside the other: the box changes `a.b`, the host changes `a.c`.
#[test]
#[ignore = "probe"]
fn probe_one_kept_path_inside_another() {
    let fixture = Fixture::new(Format::Json);
    let row = || fixture.row(fixture.name(), keys(&["a", "a.b"]), 0);
    std::fs::write(fixture.host_path(), r#"{"a": {"b": 1, "c": 1}}"#).expect("host");
    fixture.run_rows(vec![row()]).expect("a first copy");
    std::fs::write(fixture.target(), r#"{"a": {"b": 2, "c": 1}}"#).expect("a box edit");
    std::fs::write(fixture.host_path(), r#"{"a": {"b": 1, "c": 2}}"#).expect("a host edit");
    let lines = fixture.run_rows(vec![row()]).expect("a run").synced;
    let copy = json_of(&fixture.target());
    println!("{lines:?} -> copy {copy}");
    assert_eq!(copy["a"]["b"], json!(2), "a.b: only the box changed it");
}

/// A run that stops on a later row after it wrote this row's copy: copies.json stays behind.
#[test]
#[ignore = "probe"]
fn probe_a_later_row_that_fails_leaves_the_record_behind() {
    let fixture = Fixture::new(Format::Json);
    let rows = || {
        vec![
            fixture.row("s.json", keys(&["a"]), 0),
            fixture.row("t.json", keys(&["b"]), 1),
        ]
    };
    std::fs::write(fixture.home.join("s.json"), r#"{"a": 1}"#).expect("host");
    std::fs::write(fixture.home.join("t.json"), r#"{"b": 1}"#).expect("host");
    fixture.run_rows(rows()).expect("first copies");
    std::fs::write(fixture.home.join("s.json"), r#"{"a": 2}"#).expect("a host edit");
    let other = fixture.root.join("home/t.json");
    std::fs::write(&other, "{").expect("the box breaks its other file");
    let failed = fixture.run_rows(rows());
    let copied = json_of(&fixture.root.join("home/s.json"));
    std::fs::write(fixture.root.join("home/s.json"), r#"{"a": 3}"#).expect("a box edit");
    std::fs::write(&other, r#"{"b": 1}"#).expect("the user fixes the other file");
    let lines = fixture.run_rows(rows()).expect("a run").synced;
    let copy = json_of(&fixture.root.join("home/s.json"));
    println!("failed run: {failed:?}, copy then {copied}; next run {lines:?} -> copy {copy}");
    assert_eq!(copy["a"], json!(3), "a: the box changed it after the host's 2 came in");
}

/// An agent's own edit of the copy while a run syncs it: the agent reads the copy, sets `z`, and
/// renames its text over the copy, once, at a delay that each trial moves on.
#[test]
#[ignore = "probe"]
fn probe_an_agent_edit_while_a_run_syncs() {
    let trials = 600;
    let (mut lost_box, mut lost_host) = (0, 0);
    for trial in 0..trials {
        let fixture = Arc::new(Fixture::new(Format::Json));
        std::fs::write(fixture.host_path(), r#"{"a": 1}"#).expect("host");
        fixture.run(Ws::One).expect("a first copy");
        std::fs::write(fixture.host_path(), r#"{"a": 2}"#).expect("a host edit");
        let barrier = Arc::new(Barrier::new(2));
        let agent = {
            let (fixture, barrier) = (Arc::clone(&fixture), Arc::clone(&barrier));
            std::thread::spawn(move || {
                barrier.wait();
                let wait = std::time::Instant::now();
                while wait.elapsed() < std::time::Duration::from_micros(3 * trial) {}
                let staged = fixture.root.join("home/.s.json.agent");
                let mut copy = json_of(&fixture.target());
                copy["z"] = json!(1);
                std::fs::write(&staged, copy.to_string()).expect("agent write");
                std::fs::rename(&staged, fixture.target()).expect("agent rename");
            })
        };
        barrier.wait();
        fixture.run(Ws::One).expect("a run");
        agent.join().expect("the agent");
        if json_of(&fixture.target())["z"] != json!(1) {
            lost_box += 1;
        }
        fixture.run(Ws::One).expect("the next run");
        if json_of(&fixture.target())["a"] != json!(2) {
            lost_host += 1;
        }
    }
    println!(
        "{trials} trials: the agent's edit lost in {lost_box}; the host's change lost for good in {lost_host}"
    );
    assert_eq!((lost_box, lost_host), (0, 0));
}
