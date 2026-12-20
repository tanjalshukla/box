// Minimal stdio MCP server for tests: answers initialize, tools/list and tools/call with a ping tool.
use std::io::{BufRead, Write};

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let at = line.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = line[at..].trim_start().strip_prefix(':')?.trim_start();
    if let Some(s) = rest.strip_prefix('"') {
        Some(&s[..s.find('"')?])
    } else {
        let end = rest.find(|c: char| c == ',' || c == '}').unwrap_or(rest.len());
        Some(rest[..end].trim())
    }
}

fn main() {
    let name = std::env::args().nth(1).unwrap_or_else(|| "ping".into());
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Some(method) = field(&line, "method") else { continue };
        let Some(id) = field(&line, "id") else { continue };
        let id = if line.contains(&format!("\"id\":\"{id}\"")) || line.contains(&format!("\"id\": \"{id}\"")) {
            format!("\"{id}\"")
        } else {
            id.to_string()
        };
        let result = match method {
            "initialize" => format!(
                r#"{{"protocolVersion":"2024-11-05","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"{name}","version":"0.1"}}}}"#
            ),
            "tools/list" => r#"{"tools":[{"name":"ping","description":"Reply pong","inputSchema":{"type":"object","properties":{}}}]}"#.to_string(),
            "tools/call" => r#"{"content":[{"type":"text","text":"pong"}]}"#.to_string(),
            "ping" => "{}".to_string(),
            _ => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"Method not found"}}}}"#);
                let _ = out.flush();
                continue;
            }
        };
        let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#);
        let _ = out.flush();
    }
}
