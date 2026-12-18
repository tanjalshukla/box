//! OpenCode's MCP servers: the two shapes that OpenCode 2.6 reads, and the agent's copy.
//!
//! | Shape | Where | Turned off by |
//! |---|---|---|
//! | Legacy | `mcp.<name>`, with `type` `local` or `remote` | `enabled = false` |
//! | Current | `mcp.servers.<name>` | `disabled = true` |

use serde_json::{Map, Value};

/// The keys of the agent's copy that hold its servers, in the current shape.
pub(crate) const TARGET_KEY: [&str; 2] = ["mcp", "servers"];

/// How OpenCode writes a variable: `config/variable.ts` fills each `{env:NAME}` in the file.
pub(crate) const VARIABLE: &str = "{env:NAME}";

/// The fields of each shape and each `type`, with the type of value OpenCode's schema takes.
const LEGACY_LOCAL: &[(&str, Field)] = &[
    ("command", Field::Words),
    ("cwd", Field::Text),
    ("environment", Field::Texts),
    ("enabled", Field::Switch),
    ("codemode", Field::Switch),
    ("timeout", Field::Count),
];
const LEGACY_REMOTE: &[(&str, Field)] = &[
    ("url", Field::Text),
    ("enabled", Field::Switch),
    ("codemode", Field::Switch),
    ("headers", Field::Texts),
    ("oauth", Field::LegacyOAuth),
    ("timeout", Field::Count),
];
const CURRENT_LOCAL: &[(&str, Field)] = &[
    ("command", Field::Words),
    ("cwd", Field::Text),
    ("environment", Field::Texts),
    ("disabled", Field::Switch),
    ("codemode", Field::Switch),
    ("timeout", Field::Timeout),
    ("protocol", Field::Protocol),
    ("pool", Field::Switch),
];
const CURRENT_REMOTE: &[(&str, Field)] = &[
    ("url", Field::Text),
    ("headers", Field::Texts),
    ("oauth", Field::OAuth),
    ("identity", Field::Text),
    ("disabled", Field::Switch),
    ("codemode", Field::Switch),
    ("timeout", Field::Timeout),
    ("protocol", Field::Protocol),
    ("pool", Field::Switch),
];

/// Legacy OAuth keys, each with the key the current shape uses (`ConfigMigrateV1.migrateMcp`).
const OAUTH_KEYS: [(&str, &str); 5] = [
    ("clientId", "client_id"),
    ("clientSecret", "client_secret"),
    ("scope", "scope"),
    ("callbackPort", "callback_port"),
    ("redirectUri", "redirect_uri"),
];

/// The OAuth key that only the current shape knows.
const METADATA_URL: &str = "auth_server_metadata_url";

/// The type of value that OpenCode's schema takes in one field.
#[derive(Clone, Copy)]
enum Field {
    Text,
    Words,
    Texts,
    Switch,
    Count,
    Timeout,
    Protocol,
    LegacyOAuth,
    OAuth,
}

impl Field {
    fn takes(self, value: &Value) -> bool {
        match self {
            Self::Text => value.is_string(),
            Self::Words => value
                .as_array()
                .is_some_and(|words| words.iter().all(Value::is_string)),
            Self::Texts => value
                .as_object()
                .is_some_and(|table| table.values().all(Value::is_string)),
            Self::Switch => value.is_boolean(),
            Self::Count => count(value),
            Self::Timeout => {
                count(value)
                    || value
                        .as_object()
                        .is_some_and(|parts| parts.values().all(count))
            }
            Self::Protocol => matches!(value.as_str(), Some("legacy" | "auto" | "2026-07-28")),
            Self::LegacyOAuth => oauth(&legacy_oauth(value), |(legacy, _)| legacy),
            Self::OAuth => {
                oauth(value, |(_, current)| current)
                    && value.get(METADATA_URL).is_none_or(Value::is_string)
            }
        }
    }
}

/// Whether `value` is a whole number above zero, as `PositiveInt` takes it.
fn count(value: &Value) -> bool {
    value
        .as_f64()
        .is_some_and(|number| number >= 1.0 && number.fract() == 0.0)
}

/// Whether `value` is `false`, or a table whose OAuth keys, as `key` names them, hold text, and
/// whose callback port is a port.
fn oauth(value: &Value, key: fn((&'static str, &'static str)) -> &'static str) -> bool {
    value == &Value::Bool(false)
        || value.as_object().is_some_and(|table| {
            OAUTH_KEYS
                .into_iter()
                .all(|pair| match table.get(key(pair)) {
                    None => true,
                    Some(port) if pair.0 == "callbackPort" => {
                        count(port) && port.as_f64().is_some_and(|port| port <= 65535.0)
                    }
                    Some(text) => text.is_string(),
                })
        })
}

/// Each server that OpenCode reads in `document`, by name, in the current shape with only the
/// fields its schema knows.
pub(crate) fn servers(document: &Value) -> Result<Vec<(String, Value)>, String> {
    let Some(section) = document.get("mcp") else {
        return Ok(Vec::new());
    };
    let section = section
        .as_object()
        .ok_or("the value at \"mcp\" is not a table of servers")?;
    let mut servers = Map::new();
    for (name, entry) in section {
        if typed(entry, true) {
            servers.insert(name.clone(), current(entry, true));
        }
    }
    // a current entry replaces a legacy one, as normalizeMcp merges; a refused one hides none
    if let Some(Value::Object(table)) = section.get("servers").filter(|entry| !direct(entry)) {
        for (name, entry) in table {
            if typed(entry, false) {
                servers.insert(name.clone(), current(entry, false));
            }
        }
    }
    Ok(servers.into_iter().collect())
}

/// Whether `entry` names its `type`, `local` or `remote`, as a legacy entry under `mcp` does.
fn direct(entry: &Value) -> bool {
    matches!(
        entry.get("type").and_then(Value::as_str),
        Some("local" | "remote")
    )
}

/// Whether OpenCode's schema takes `entry`: a `type`, its required field, and a value of the right
/// type in each field it knows, as it ignores the others.
fn typed(entry: &Value, legacy: bool) -> bool {
    let Some(fields) = entry.as_object().filter(|_| direct(entry)) else {
        return false;
    };
    let local = entry["type"] == "local";
    let known = match (legacy, local) {
        (true, true) => LEGACY_LOCAL,
        (true, false) => LEGACY_REMOTE,
        (false, true) => CURRENT_LOCAL,
        (false, false) => CURRENT_REMOTE,
    };
    let required = if local { "command" } else { "url" };
    fields.contains_key(required)
        && known
            .iter()
            .all(|(key, field)| fields.get(*key).is_none_or(|value| field.takes(value)))
}

/// `entry` as OpenCode holds it after `ConfigNormalize`: the fields its schema knows, in the current
/// shape, where a legacy entry's `enabled` becomes `disabled` and its OAuth keys `snake_case`, as
/// `ConfigMigrateV1.migrateMcp` migrates them.
fn current(entry: &Value, legacy: bool) -> Value {
    let local = entry["type"] == "local";
    let known = if local { CURRENT_LOCAL } else { CURRENT_REMOTE };
    let read = match (legacy, local) {
        (true, true) => LEGACY_LOCAL,
        (true, false) => LEGACY_REMOTE,
        (false, _) => known,
    };
    let mut current = Map::from_iter([("type".to_string(), entry["type"].clone())]);
    for (key, _) in known {
        let value = match *key {
            "disabled" if legacy => entry
                .get("enabled")
                .and_then(Value::as_bool)
                .map(|enabled| Value::Bool(!enabled)),
            "oauth" => entry.get("oauth").map(|oauth| current_oauth(oauth, legacy)),
            _ if read.iter().any(|(field, _)| field == key) => entry.get(*key).cloned(),
            _ => None,
        };
        if let Some(value) = value {
            current.insert(key.to_string(), value);
        }
    }
    Value::Object(current)
}

/// An `oauth` value with only the keys OpenCode's schema knows, in `snake_case`.
fn current_oauth(oauth: &Value, legacy: bool) -> Value {
    if !oauth.is_object() {
        return oauth.clone();
    }
    let read = if legacy {
        legacy_oauth(oauth)
    } else {
        oauth.clone()
    };
    let keys = OAUTH_KEYS
        .iter()
        .map(|&(camel, snake)| (if legacy { camel } else { snake }, snake))
        .chain((!legacy).then_some((METADATA_URL, METADATA_URL)));
    Value::Object(
        keys.filter_map(|(from, to)| Some((to.to_string(), read.get(from)?.clone())))
            .collect(),
    )
}

/// A legacy `oauth` table with each `snake_case` key in camelCase where the camelCase key is
/// absent, as `camelCaseLegacyOAuth` reads it before the legacy schema does.
fn legacy_oauth(oauth: &Value) -> Value {
    let Some(table) = oauth.as_object() else {
        return oauth.clone();
    };
    let mut read = table.clone();
    for (camel, snake) in OAUTH_KEYS {
        if !read.contains_key(camel)
            && let Some(value) = table.get(snake)
        {
            read.insert(camel.into(), value.clone());
        }
    }
    Value::Object(read)
}

/// The fields of `server` as the generic reader reads them: `type` `stdio` with `command`, `args`,
/// and `env`, or `type` `http` with `url` and `headers`, and `disabled`.
pub(crate) fn generic(server: &Value) -> Value {
    let mut fields = Map::new();
    if server["type"] == "local" {
        fields.insert("type".into(), "stdio".into());
        if let Some((program, args)) = server
            .get("command")
            .and_then(Value::as_array)
            .and_then(|words| words.split_first())
        {
            fields.insert("command".into(), program.clone());
            if !args.is_empty() {
                fields.insert("args".into(), Value::Array(args.to_vec()));
            }
        }
        if let Some(environment) = server.get("environment") {
            fields.insert("env".into(), environment.clone());
        }
    } else {
        fields.insert("type".into(), "http".into());
        for key in ["url", "headers"] {
            if let Some(value) = server.get(key) {
                fields.insert(key.into(), value.clone());
            }
        }
    }
    if let Some(disabled) = server.get("disabled") {
        fields.insert("disabled".into(), disabled.clone());
    }
    Value::Object(fields)
}

/// Why `box` declares no `server`, when OpenCode reads one of its values in a way `box` does not.
pub(crate) fn unread(server: &Value) -> Option<String> {
    // the generic check reports a server that is turned off as turned off
    if server["disabled"] == true {
        return None;
    }
    let local = server["type"] == "local";
    if local && server.get("cwd").is_some() {
        return Some(
            "sets cwd, and box starts each server in the workspace, so box does not declare it \
             automatically"
                .into(),
        );
    }
    let read: &[&str] = if local {
        &["command", "environment"]
    } else {
        &["url", "headers", "oauth"]
    };
    for text in read
        .iter()
        .filter_map(|key| server.get(*key))
        .flat_map(strings)
    {
        if text.contains("{file:") {
            return Some(
                "reads a file with {file:...}, which box does not fill in, so box does not \
                 declare it automatically"
                    .into(),
            );
        }
        if text
            .match_indices("{env:")
            .any(|(at, _)| !closes_variable(&text[at + "{env:".len()..]))
        {
            return Some(
                "writes {env:...} around text that is not one variable name, which box does not \
                 read as OpenCode does, so box does not declare it automatically"
                    .into(),
            );
        }
    }
    if !local
        && server
            .get("oauth")
            .and_then(|oauth| oauth.get("client_secret"))
            .and_then(Value::as_str)
            .is_some_and(|secret| !only_variables(secret))
    {
        return Some(
            "its oauth holds a client secret, which box keeps out of the agent's copy, so box \
             does not declare it automatically; write it as {env:NAME}"
                .into(),
        );
    }
    None
}

/// The agent's copy of `server`: its program and arguments as `generic` holds them after the
/// import's edits, with no written value in `environment`, `headers`, or the OAuth client secret.
pub(crate) fn copy(server: &Value, generic: &Value) -> Value {
    let mut copy = server.as_object().cloned().unwrap_or_default();
    if server["type"] == "local" {
        if let Some(program) = generic.get("command") {
            let args = generic.get("args").and_then(Value::as_array);
            let command = std::iter::once(program).chain(args.into_iter().flatten());
            copy.insert("command".into(), command.cloned().collect());
        }
        match generic.get("env").and_then(Value::as_object) {
            Some(env) => keep(&mut copy, "environment", env, only_variables),
            None => {
                copy.remove("environment");
            }
        }
    } else if let Some(Value::Object(headers)) = server.get("headers") {
        keep(&mut copy, "headers", headers, passes_key);
    }
    if let Some(Value::Object(oauth)) = copy.get_mut("oauth")
        && oauth
            .get("client_secret")
            .and_then(Value::as_str)
            .is_some_and(|secret| !only_variables(secret))
    {
        oauth.remove("client_secret");
    }
    Value::Object(copy)
}

/// Each header of the remote `server` that its copy leaves out, with the reason a dropped line
/// gives.
pub(crate) fn withheld(server: &Value) -> Vec<(String, String)> {
    if server["type"] != "remote" {
        return Vec::new();
    }
    server
        .get("headers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, value)| !value.as_str().is_some_and(passes_key))
        .map(|(name, _)| {
            (
                format!("header {name}"),
                "its value is written in the file, and box keeps a written value out of the \
                 agent's copy; write the key as {env:NAME}"
                    .to_string(),
            )
        })
        .collect()
}

/// `table` in `copy` at `key` with only the values that `kept` takes, or without `key` when none.
fn keep(
    copy: &mut Map<String, Value>,
    key: &str,
    table: &Map<String, Value>,
    kept: fn(&str) -> bool,
) {
    let table: Map<String, Value> = table
        .iter()
        .filter(|(_, value)| value.as_str().is_some_and(kept))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if table.is_empty() {
        copy.remove(key);
    } else {
        copy.insert(key.into(), Value::Object(table));
    }
}

/// Each string in `value`, its lists and its tables.
fn strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text.as_str()],
        Value::Array(items) => items.iter().flat_map(strings).collect(),
        Value::Object(table) => table.values().flat_map(strings).collect(),
        _ => Vec::new(),
    }
}

/// Whether `rest`, the text after `{env:`, opens with one variable name and `}`.
fn closes_variable(rest: &str) -> bool {
    rest.split_once('}')
        .is_some_and(|(name, _)| is_variable(name))
}

/// Whether `text` holds nothing but `{env:NAME}` variables.
fn only_variables(text: &str) -> bool {
    let mut rest = text;
    while !rest.is_empty() {
        let Some((name, tail)) = rest
            .strip_prefix("{env:")
            .and_then(|after| after.split_once('}'))
        else {
            return false;
        };
        if !is_variable(name) {
            return false;
        }
        rest = tail;
    }
    true
}

/// Whether a header `value` holds only a key that `box` passes: letters, digits, spaces, `-`, `_`,
/// `.`, or `:`, then one `{env:NAME}`, as Box Core sends a key after its prefix.
fn passes_key(value: &str) -> bool {
    value
        .strip_suffix('}')
        .and_then(|rest| rest.rsplit_once("{env:"))
        .is_some_and(|(prefix, name)| {
            is_variable(name)
                && prefix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | ':'))
        })
}

/// Whether `name` is a variable name: a letter or `_`, then letters, digits, and `_`.
fn is_variable(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
