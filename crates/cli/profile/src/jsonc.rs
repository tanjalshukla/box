//! JSON with comments and trailing commas, read as `jsonc-parser` reads it for OpenCode.

/// `text` as plain JSON, with each comment and each comma before a closing `}` or `]` removed
/// outside strings, or why `jsonc-parser` would refuse it.
pub(crate) fn to_json(text: &str) -> Result<String, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut json = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // last comma outside a string, while only white space and comments follow it
    let mut comma: Option<usize> = None;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                json.push(c);
                loop {
                    let next = chars.next().ok_or("a string has no closing quote")?;
                    json.push(next);
                    if next == '\\' {
                        json.push(chars.next().ok_or("a string has no closing quote")?);
                    } else if next == '"' {
                        break;
                    }
                }
                comma = None;
            }
            '/' if chars.peek() == Some(&'/') => {
                // ends at LF or CR, as in jsonc-parser
                while chars.next_if(|next| !matches!(next, '\n' | '\r')).is_some() {}
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut star = false;
                loop {
                    let next = chars.next().ok_or("a comment has no closing */")?;
                    if star && next == '/' {
                        break;
                    }
                    star = next == '*';
                }
                // parts two tokens, as white space does
                json.push(' ');
            }
            ',' => {
                comma = trails(&json).then_some(json.len());
                json.push(c);
            }
            '}' | ']' => {
                if let Some(at) = comma.take() {
                    json.replace_range(at..=at, " ");
                }
                json.push(c);
            }
            ' ' | '\t' | '\n' | '\r' => json.push(c),
            _ => {
                comma = None;
                json.push(c);
            }
        }
    }
    Ok(json)
}

/// Whether a comma after `json` may trail: it follows a value, not `[`, `{`, `,`, or `:`.
fn trails(json: &str) -> bool {
    json.trim_end_matches([' ', '\t', '\n', '\r'])
        .chars()
        .next_back()
        .is_some_and(|last| !matches!(last, '[' | '{' | ',' | ':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Result<serde_json::Value, String> {
        to_json(text)
            .and_then(|json| serde_json::from_str(&json).map_err(|error| error.to_string()))
    }

    #[test]
    fn comments_and_trailing_commas_go_and_strings_stay() {
        let text = "\u{feff}{\n  // a comment with \"quotes\" and /* a block */\n  \"url\": \"https://a.example/x//y\", /* a\n block */\n  \"note\": \"/* not a comment */ // nor this\",\n  \"escaped\": \"a\\\"//b\\\\\",\n  \"list\": [1, 2, /* last */ ],\r\n  \"tail\": {\"a\": 1,} // end\r}";
        assert_eq!(
            parsed(text),
            Ok(serde_json::json!({
                "url": "https://a.example/x//y",
                "note": "/* not a comment */ // nor this",
                "escaped": "a\"//b\\",
                "list": [1, 2],
                "tail": {"a": 1}
            }))
        );
    }

    #[test]
    fn what_jsonc_parser_refuses_stays_refused() {
        for text in [
            "{\"a\": 1} /* no end",
            "{\"a\": \"no end}",
            "[,]",
            "{,}",
            "[1,,]",
            "{\"a\":,}",
            "{\"a\": 1 / 2}",
        ] {
            assert!(parsed(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_comment_marker_in_a_key_or_after_an_escape_is_text() {
        assert_eq!(
            parsed("{\"//k\": \"\\\\\", \"/*k*/\": \"\\\"/*\"}"),
            Ok(serde_json::json!({"//k": "\\", "/*k*/": "\"/*"}))
        );
    }
}
