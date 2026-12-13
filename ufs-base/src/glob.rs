//! A small glob matcher shared by `bind_dir!` and runtime directory walks.
//!
//! Patterns match the whole relative path, with `/` separators. `?` is one
//! character other than `/`, `*` is a run of those, `**/` is any number of
//! directories, `**` anywhere else is anything including `/`. `[abc]`, `[a-z]`,
//! `[!abc]` and `{a,b}` (at most 64 alternatives) work. `\` escapes. Matching
//! is case-sensitive and linear in the pattern, not exponential.

/// Why a pattern was rejected. The string is the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobError(pub String);

impl std::fmt::Display for GlobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for GlobError {}

/// Longest pattern, in Unicode scalar values.
pub const MAX_PATTERN_LEN: usize = 1024;
/// Most alternatives one pattern may expand to.
pub const MAX_ALTERNATIVES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Literal(char),
    Any,
    Star,
    Dirs,
    Anything,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

/// One compiled glob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glob {
    alternatives: Vec<Vec<Token>>,
}

impl Glob {
    /// Compile `pattern`.
    pub fn new(pattern: &str) -> Result<Glob, GlobError> {
        if pattern.chars().count() > MAX_PATTERN_LEN {
            return Err(GlobError(format!(
                "glob pattern longer than {MAX_PATTERN_LEN} characters"
            )));
        }
        let mut alternatives = Vec::new();
        for expanded in expand_braces(pattern)? {
            alternatives.push(compile(&expanded)?);
        }
        Ok(Glob { alternatives })
    }

    /// `true` when `path` matches.
    pub fn is_match(&self, path: &str) -> bool {
        let chars: Vec<char> = path.chars().collect();
        self.alternatives
            .iter()
            .any(|tokens| matches_tokens(tokens, &chars))
    }
}

/// Compile `pattern` and test `path`. An invalid pattern does not match.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    Glob::new(pattern).is_ok_and(|glob| glob.is_match(path))
}

/// Include globs (an empty list means everything) and exclude globs. Exclude wins.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    include: Vec<Glob>,
    exclude: Vec<Glob>,
}

impl Filter {
    /// Compile every include and exclude pattern.
    pub fn new<I, E>(include: I, exclude: E) -> Result<Filter, GlobError>
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
        E: IntoIterator,
        E::Item: AsRef<str>,
    {
        let compile_all = |patterns: &mut dyn Iterator<Item = String>| {
            patterns
                .map(|p| Glob::new(&p))
                .collect::<Result<Vec<_>, _>>()
        };
        let include = compile_all(&mut include.into_iter().map(|p| p.as_ref().to_string()))?;
        let exclude = compile_all(&mut exclude.into_iter().map(|p| p.as_ref().to_string()))?;
        Ok(Filter { include, exclude })
    }

    /// `true` when both lists are empty.
    pub fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }

    /// `true` when `path` is included and not excluded.
    pub fn allows(&self, path: &str) -> bool {
        if self.exclude.iter().any(|glob| glob.is_match(path)) {
            return false;
        }
        self.include.is_empty() || self.include.iter().any(|glob| glob.is_match(path))
    }
}

fn expand_braces(pattern: &str) -> Result<Vec<String>, GlobError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut open = None;
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' => index += 1,
            '[' => {
                index += 1;
                if index < chars.len() && matches!(chars[index], '!' | '^') {
                    index += 1;
                }
                if index < chars.len() && chars[index] == ']' {
                    index += 1;
                }
                while index < chars.len() && chars[index] != ']' {
                    index += 1;
                }
            }
            '{' => {
                open = Some(index);
                break;
            }
            _ => {}
        }
        index += 1;
    }
    let Some(start) = open else {
        return Ok(vec![pattern.to_string()]);
    };
    let mut depth = 0usize;
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut part_start = start + 1;
    let mut end = None;
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    parts.push((part_start, i));
                    end = Some(i);
                    break;
                }
            }
            ',' if depth == 1 => {
                parts.push((part_start, i));
                part_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let Some(end) = end else {
        return Err(GlobError(format!(
            "unclosed `{{` in glob pattern {pattern:?}"
        )));
    };
    let prefix: String = chars[..start].iter().collect();
    let suffix: String = chars[end + 1..].iter().collect();
    let mut out = Vec::new();
    for (from, to) in parts {
        let middle: String = chars[from..to].iter().collect();
        for expanded in expand_braces(&format!("{prefix}{middle}{suffix}"))? {
            out.push(expanded);
            if out.len() > MAX_ALTERNATIVES {
                return Err(GlobError(format!(
                    "glob pattern {pattern:?} expands to more than {MAX_ALTERNATIVES} alternatives"
                )));
            }
        }
    }
    Ok(out)
}

fn compile(pattern: &str) -> Result<Vec<Token>, GlobError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i += 1;
                let Some(&next) = chars.get(i) else {
                    return Err(GlobError(format!(
                        "trailing `\\` in glob pattern {pattern:?}"
                    )));
                };
                tokens.push(Token::Literal(next));
            }
            '?' => tokens.push(Token::Any),
            '*' => {
                let mut run = 1;
                while chars.get(i + run) == Some(&'*') {
                    run += 1;
                }
                if run >= 2 {
                    let at_start = i == 0 || chars[i - 1] == '/';
                    let followed = chars.get(i + run);
                    if at_start && followed == Some(&'/') {
                        tokens.push(Token::Dirs);
                        i += run;
                    } else if (at_start || chars[i - 1] == '/') && followed.is_none() {
                        tokens.push(Token::Anything);
                        i += run - 1;
                    } else {
                        tokens.push(Token::Star);
                        i += run - 1;
                    }
                } else {
                    tokens.push(Token::Star);
                }
            }
            '[' => {
                let (token, next) = compile_class(&chars, i, pattern)?;
                tokens.push(token);
                i = next;
                continue;
            }
            other => tokens.push(Token::Literal(other)),
        }
        i += 1;
    }
    Ok(tokens)
}

fn compile_class(chars: &[char], open: usize, pattern: &str) -> Result<(Token, usize), GlobError> {
    let mut i = open + 1;
    let mut negated = false;
    if matches!(chars.get(i), Some('!') | Some('^')) {
        negated = true;
        i += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    loop {
        let Some(&c) = chars.get(i) else {
            return Err(GlobError(format!(
                "unclosed `[` in glob pattern {pattern:?}"
            )));
        };
        if c == ']' && !first {
            return Ok((Token::Class { negated, ranges }, i + 1));
        }
        first = false;
        let low = if c == '\\' {
            i += 1;
            *chars
                .get(i)
                .ok_or_else(|| GlobError(format!("trailing `\\` in glob pattern {pattern:?}")))?
        } else {
            c
        };
        if chars.get(i + 1) == Some(&'-') && chars.get(i + 2).is_some_and(|c| *c != ']') {
            let high = chars[i + 2];
            if high < low {
                return Err(GlobError(format!(
                    "reversed range {low}-{high} in glob pattern {pattern:?}"
                )));
            }
            ranges.push((low, high));
            i += 3;
        } else {
            ranges.push((low, low));
            i += 1;
        }
    }
}

fn matches_tokens(tokens: &[Token], path: &[char]) -> bool {
    let width = path.len() + 1;
    let mut seen = vec![false; (tokens.len() + 1) * width];
    let mut stack = vec![(0usize, 0usize)];
    while let Some((t, c)) = stack.pop() {
        let slot = t * width + c;
        if seen[slot] {
            continue;
        }
        seen[slot] = true;
        if t == tokens.len() {
            if c == path.len() {
                return true;
            }
            continue;
        }
        match &tokens[t] {
            Token::Literal(expected) => {
                if path.get(c) == Some(expected) {
                    stack.push((t + 1, c + 1));
                }
            }
            Token::Any => {
                if path.get(c).is_some_and(|ch| *ch != '/') {
                    stack.push((t + 1, c + 1));
                }
            }
            Token::Class { negated, ranges } => {
                if let Some(ch) = path.get(c).filter(|ch| **ch != '/') {
                    let inside = ranges.iter().any(|(low, high)| (*low..=*high).contains(ch));
                    if inside != *negated {
                        stack.push((t + 1, c + 1));
                    }
                }
            }
            Token::Star => {
                stack.push((t + 1, c));
                if path.get(c).is_some_and(|ch| *ch != '/') {
                    stack.push((t, c + 1));
                }
            }
            Token::Anything => {
                stack.push((t + 1, c));
                if c < path.len() {
                    stack.push((t, c + 1));
                }
            }
            Token::Dirs => {
                stack.push((t + 1, c));
                if (c == 0 || path[c - 1] == '/')
                    && let Some(offset) = path[c..].iter().position(|ch| *ch == '/')
                {
                    stack.push((t, c + offset + 1));
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_and_double_star() {
        assert!(glob_match("*.png", "logo.png") && !glob_match("*.png", "img/logo.png"));
        assert!(glob_match("a?c", "abc") && !glob_match("a?c", "a/c"));
        assert!(glob_match("**/*.png", "logo.png") && glob_match("**/*.png", "a/b/c/logo.png"));
        assert!(glob_match("assets/**", "assets/x/y.txt") && !glob_match("assets/**", "other/x"));
        assert!(glob_match("a/**/b", "a/b") && glob_match("a/**/b", "a/x/y/b"));
        assert!(!glob_match("**/b", "ab"));
        assert!(glob_match("a**b", "axxb") && !glob_match("a**b", "ax/xb"));
    }

    #[test]
    fn classes_braces_escapes() {
        assert!(
            glob_match("[a-c]x", "bx") && glob_match("[!a-c]x", "dx") && glob_match("[]]x", "]x")
        );
        assert!(glob_match("*.{png,jpg}", "a.jpg") && !glob_match("*.{png,jpg}", "a.gif"));
        assert!(glob_match("{a,b}/{x,y}", "b/x") && glob_match("x{a,{b,c}}y", "xcy"));
        assert!(glob_match("a\\*b", "a*b") && !glob_match("a\\*b", "axb"));
        assert!(glob_match("[{]x", "{x"));
    }

    #[test]
    fn invalid_patterns_and_limits() {
        for bad in ["[abc", "{a,b", "a\\", "[z-a]"] {
            assert!(Glob::new(bad).is_err(), "{bad:?}");
        }
        assert!(Glob::new(&"{a,b}".repeat(7)).is_err() && Glob::new(&"{a,b}".repeat(6)).is_ok());
        let start = std::time::Instant::now();
        assert!(!glob_match(&("*a".repeat(30) + "b"), &"a".repeat(200)));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn filter_exclude_wins() {
        let f = Filter::new(["assets/**"], ["assets/**/*.psd"]).unwrap();
        assert!(
            f.allows("assets/logo.png") && !f.allows("assets/src/logo.psd") && !f.allows("x/y")
        );
        assert!(
            Filter::new(Vec::<&str>::new(), Vec::<&str>::new())
                .unwrap()
                .allows("anything")
        );
    }
}
