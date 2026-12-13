#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok<S> {
    Ident(String),
    /// A literal exactly as written: `"text"`, `r#"raw"#`, `64`, `16MiB`.
    Literal(String),
    Punct(char),
    /// `(`, `[` or `{` and its contents.
    Group(char, Vec<Spanned<S>>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Spanned<S> {
    pub tok: Tok<S>,
    pub span: S,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SyntaxError<S> {
    pub message: String,
    pub span: Option<S>,
}

fn error<S: Copy, T>(message: impl Into<String>, span: S) -> Result<T, SyntaxError<S>> {
    Err(SyntaxError {
        message: message.into(),
        span: Some(span),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawOption<S> {
    pub key: String,
    pub key_span: S,
    pub value: Vec<Spanned<S>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedArgs<S> {
    pub path: String,
    pub path_span: S,
    pub options: Vec<RawOption<S>>,
}

fn is_punct<S>(tok: &Tok<S>, wanted: char) -> bool {
    matches!(tok, Tok::Punct(c) if *c == wanted)
}

pub(crate) fn split_args<S: Copy>(
    tokens: &[Spanned<S>],
    fallback: S,
) -> Result<ParsedArgs<S>, SyntaxError<S>> {
    let Some(first) = tokens.first() else {
        return error("expected a path string", fallback);
    };
    let Tok::Literal(text) = &first.tok else {
        return error(
            "expected a string literal path as the first argument",
            first.span,
        );
    };
    if !is_string_literal(text) {
        return error(
            "expected a string literal path as the first argument",
            first.span,
        );
    }
    let path = unquote(text).map_err(|message| SyntaxError {
        message,
        span: Some(first.span),
    })?;
    let mut options = Vec::new();
    let mut rest = &tokens[1..];
    while let Some(comma) = rest.first() {
        if !is_punct(&comma.tok, ',') {
            return error("expected `,` between arguments", comma.span);
        }
        rest = &rest[1..];
        let Some(key_token) = rest.first() else {
            break; // trailing comma
        };
        let Tok::Ident(key) = &key_token.tok else {
            return error("expected an option name", key_token.span);
        };
        let Some(equals) = rest.get(1) else {
            return error(format!("expected `=` after `{key}`"), key_token.span);
        };
        if !is_punct(&equals.tok, '=') {
            return error(format!("expected `=` after `{key}`"), equals.span);
        }
        let value_len = rest[2..]
            .iter()
            .position(|t| is_punct(&t.tok, ','))
            .unwrap_or(rest.len() - 2);
        if value_len == 0 {
            return error(format!("missing value after `{key} =`"), equals.span);
        }
        options.push(RawOption {
            key: key.clone(),
            key_span: key_token.span,
            value: rest[2..2 + value_len].to_vec(),
        });
        rest = &rest[2 + value_len..];
    }
    Ok(ParsedArgs {
        path,
        path_span: first.span,
        options,
    })
}

/// A value as text: `(text, quoted)`. Identifiers and literals give their text (strings
/// unquoted); an expression of literals and `*` is joined with spaces (`64 * 1024`).
pub(crate) fn value_text<S: Copy>(value: &[Spanned<S>]) -> Result<(String, bool), SyntaxError<S>> {
    let first = &value[0];
    if value.len() == 1 {
        return match &first.tok {
            Tok::Ident(text) => Ok((text.clone(), false)),
            Tok::Literal(text) if is_string_literal(text) => unquote(text)
                .map(|s| (s, true))
                .map_err(|message| SyntaxError {
                    message,
                    span: Some(first.span),
                }),
            Tok::Literal(text) => Ok((text.clone(), false)),
            Tok::Punct(c) => error(format!("unexpected `{c}`"), first.span),
            Tok::Group(..) => error(
                "expected a single value, found a bracketed group",
                first.span,
            ),
        };
    }
    let mut parts = Vec::new();
    for token in value {
        match &token.tok {
            Tok::Literal(text) if !is_string_literal(text) => parts.push(text.clone()),
            Tok::Punct('*') => parts.push("*".to_string()),
            _ => return error("expected a number or a product of numbers", token.span),
        }
    }
    Ok((parts.join(" "), false))
}

/// `["a", "b"]` or a single `"a"`.
pub(crate) fn string_list<S: Copy>(
    value: &[Spanned<S>],
) -> Result<Vec<(String, S)>, SyntaxError<S>> {
    let single = |token: &Spanned<S>| -> Result<(String, S), SyntaxError<S>> {
        match &token.tok {
            Tok::Literal(text) if is_string_literal(text) => unquote(text)
                .map(|s| (s, token.span))
                .map_err(|message| SyntaxError {
                    message,
                    span: Some(token.span),
                }),
            _ => error("expected a string literal", token.span),
        }
    };
    if value.len() == 1 {
        if let Tok::Group('[', items) = &value[0].tok {
            let mut out = Vec::new();
            let mut rest = items.as_slice();
            while let Some(item) = rest.first() {
                out.push(single(item)?);
                rest = &rest[1..];
                match rest.first() {
                    None => break,
                    Some(comma) if is_punct(&comma.tok, ',') => rest = &rest[1..],
                    Some(other) => return error("expected `,` between list items", other.span),
                }
            }
            return Ok(out);
        }
        return Ok(vec![single(&value[0])?]);
    }
    error(
        "expected a string or a list of strings in `[...]`",
        value[0].span,
    )
}

pub(crate) fn is_string_literal(text: &str) -> bool {
    text.starts_with('"') || (text.starts_with('r') && text[1..].starts_with(['"', '#']))
}

/// The value of a string literal as written in source (escapes, raw strings, line continuation).
pub(crate) fn unquote(text: &str) -> Result<String, String> {
    if let Some(raw) = text.strip_prefix('r') {
        let hashes = raw.chars().take_while(|c| *c == '#').count();
        let body = &raw[hashes..];
        let close = format!("\"{}", "#".repeat(hashes));
        let inner = body
            .strip_prefix('"')
            .and_then(|b| b.strip_suffix(close.as_str()))
            .ok_or_else(|| format!("malformed raw string literal {text}"))?;
        return Ok(inner.to_string());
    }
    let inner = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .ok_or_else(|| format!("expected a string literal, found {text}"))?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                let value = u8::from_str_radix(&hex, 16)
                    .ok()
                    .filter(|v| *v < 0x80)
                    .ok_or_else(|| format!("invalid \\x escape in {text}"))?;
                out.push(char::from(value));
            }
            Some('u') => {
                if chars.next() != Some('{') {
                    return Err(format!("invalid \\u escape in {text}"));
                }
                let hex: String = chars.by_ref().take_while(|c| *c != '}').collect();
                let code = u32::from_str_radix(&hex.replace('_', ""), 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| format!("invalid \\u escape in {text}"))?;
                out.push(code);
            }
            Some('\n') => {
                while chars.clone().next().is_some_and(char::is_whitespace) {
                    chars.next();
                }
            }
            _ => return Err(format!("unknown escape in {text}")),
        }
    }
    Ok(out)
}

/// Test-only lexer, so the parser can be tested without `proc_macro` tokens.
#[cfg(test)]
pub(crate) fn lex_text(text: &str) -> Vec<Spanned<()>> {
    let chars: Vec<char> = text.chars().collect();
    lex_until(&chars, 0, None).0
}

#[cfg(test)]
fn lex_until(chars: &[char], mut i: usize, close: Option<char>) -> (Vec<Spanned<()>>, usize) {
    let mut out = Vec::new();
    let push = |out: &mut Vec<Spanned<()>>, tok| out.push(Spanned { tok, span: () });
    while i < chars.len() {
        let c = chars[i];
        if Some(c) == close {
            return (out, i + 1);
        }
        if c.is_whitespace() {
            i += 1;
        } else if c == '"' || (c == 'r' && matches!(chars.get(i + 1), Some('"') | Some('#'))) {
            let start = i;
            if c == 'r' {
                let hashes = chars[i + 1..].iter().take_while(|h| **h == '#').count();
                let closing: Vec<char> = std::iter::once('"')
                    .chain(std::iter::repeat_n('#', hashes))
                    .collect();
                i += 2 + hashes;
                while i < chars.len() && !chars[i..].starts_with(&closing) {
                    i += 1;
                }
                i += closing.len();
            } else {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            push(&mut out, Tok::Literal(chars[start..i].iter().collect()));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            push(&mut out, Tok::Literal(chars[start..i].iter().collect()));
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            push(&mut out, Tok::Ident(chars[start..i].iter().collect()));
        } else if matches!(c, '(' | '[' | '{') {
            let closer = match c {
                '(' => ')',
                '[' => ']',
                _ => '}',
            };
            let (inner, next) = lex_until(chars, i + 1, Some(closer));
            push(&mut out, Tok::Group(c, inner));
            i = next;
        } else {
            push(&mut out, Tok::Punct(c));
            i += 1;
        }
    }
    (out, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Result<ParsedArgs<()>, SyntaxError<()>> {
        split_args(&lex_text(text), ())
    }

    #[test]
    fn splits_path_and_options() {
        let p =
            split(r#""assets", read = true, max_total = 64 * 1024, algorithm = "lz4","#).unwrap();
        assert_eq!(p.path, "assets");
        let keys: Vec<_> = p.options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["read", "max_total", "algorithm"]);
        assert_eq!(
            value_text(&p.options[1].value).unwrap(),
            ("64 * 1024".to_string(), false)
        );
        assert_eq!(
            value_text(&p.options[2].value).unwrap(),
            ("lz4".to_string(), true)
        );
        let lists = split(r#""a", include = ["x", "y"], read = true"#).unwrap();
        assert_eq!(
            lists.options.len(),
            2,
            "commas inside [] do not split options"
        );
        assert_eq!(string_list(&lists.options[0].value).unwrap().len(), 2);
    }

    #[test]
    fn syntax_errors_are_precise() {
        let msg = |t: &str| split(t).unwrap_err().message;
        assert!(msg("").contains("path") && msg("5").contains("string literal path"));
        assert!(msg(r#""a" read"#).contains("expected `,`"));
        assert!(msg(r#""a", 5 = 1"#).contains("option name"));
        assert!(msg(r#""a", read"#).contains("expected `=` after `read`"));
        assert!(msg(r#""a", read ="#).contains("missing value after `read =`"));
    }

    #[test]
    fn strings_unescape_like_rust() {
        assert_eq!(unquote(r#""tab\there\n""#).unwrap(), "tab\there\n");
        assert_eq!(unquote(r#""\x41\u{e9}""#).unwrap(), "Aé");
        assert_eq!(unquote(r##"r#"raw "q" \n"#"##).unwrap(), "raw \"q\" \\n");
        assert!(unquote(r#""\q""#).is_err() && unquote(r#""\xFF""#).is_err());
    }
}
