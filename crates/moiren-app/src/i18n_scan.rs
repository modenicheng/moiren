//! Shared Rust lexing for the localization guards.
//!
//! Both `i18n_guards` (unit-test guards) and `tests/i18n_ledger.rs` include
//! this module via `#[path]`, so it stays free of crate-internal dependencies.
//! One comment/string/char/raw-string-aware scanner owns the `#[cfg(test)]`
//! strip, macro-call scan, literal-key extraction and placeholder reading;
//! the guards keep only their assertions and tables.

// Each consumer uses a different subset of this shared scanner.
#![allow(dead_code)]

use std::collections::BTreeSet;

/// The two macros the guards inspect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Macro {
    Format,
    T,
}

/// One `format!(..)` / `t!(..)` call and the groups enclosing it.
pub struct MacroCall {
    pub kind: Macro,
    /// Index of the macro name's first char (for prefix-shape checks).
    pub tok_start: usize,
    pub open: usize,
    pub close: usize,
    /// Enclosing groups, innermost first: (head ident, open index). The
    /// macro's own paren is not among them.
    pub heads: Vec<(String, usize)>,
}

/// Strip `#[cfg(test)]` items, normalize whitespace and scan macros: the one
/// pipeline both guards use. Returned indices point into the normalized text.
pub fn scan_source(source: &str) -> (String, Vec<MacroCall>) {
    let text = normalize(&strip_cfg_test_items(source));
    let calls = scan_macro_calls(&text);
    (text, calls)
}

// ---------------------------------------------------------------------------
// comment/string/char-aware lexical helpers
// ---------------------------------------------------------------------------

/// Removes `#[cfg(test)]`-attributed items so tests never enter the ledger.
/// Handles brace-delimited items (`mod tests { .. }`, test fns) and
/// declaration-only items (`mod tests;`). Attribute-shaped text inside
/// comments (test_harness.rs docs) or braces inside strings never derail
/// the removal: one forward lex marks every non-lexical index first.
pub fn strip_cfg_test_items(src: &str) -> String {
    const ATTR: [char; 12] = ['#', '[', 'c', 'f', 'g', '(', 't', 'e', 's', 't', ')', ']'];
    let chars: Vec<char> = src.chars().collect();
    let lexical = lexical_indices(&chars);
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    while let Some(at) =
        (pos..chars.len()).find(|&i| lexical[i] && chars[i] == '#' && chars[i..].starts_with(&ATTR))
    {
        out.extend(&chars[pos..at]);
        // Lex forward to the item's first `{` or `;`.
        let mut i = skip_trivia(&chars, at + ATTR.len());
        while i < chars.len() {
            if !lexical[i] {
                i += 1;
            } else if chars[i] == '{' || chars[i] == ';' {
                break;
            } else {
                i += 1;
            }
        }
        if i < chars.len() && chars[i] == '{' {
            i = matching_delimiter(&chars, i, '{', '}') + 1;
        } else {
            i += 1; // consume the `;`
        }
        pos = i;
    }
    out.extend(&chars[pos.min(chars.len())..]);
    out
}

/// Whether a `//` or `/*` comment starts at `i`; the index just past it.
/// The guard on `chars[i]` matters: a `\n` before a `//` line must not be
/// mistaken for a comment start (its newline search would return `i`).
fn skip_comment(chars: &[char], i: usize) -> Option<usize> {
    if chars.get(i) != Some(&'/') {
        return None;
    }
    match chars.get(i + 1) {
        Some('/') => Some(
            (i..chars.len())
                .find(|&j| chars[j] == '\n')
                .unwrap_or(chars.len()),
        ),
        Some('*') => {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j < chars.len() {
                if chars[j] == '/' && chars.get(j + 1) == Some(&'*') {
                    depth += 1;
                    j += 2;
                } else if chars[j] == '*' && chars.get(j + 1) == Some(&'/') {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        return Some(j);
                    }
                } else {
                    j += 1;
                }
            }
            Some(chars.len())
        }
        _ => None,
    }
}

/// One forward lex: `true` at every index that is ordinary code, `false`
/// inside comments, string literals and char literals.
fn lexical_indices(chars: &[char]) -> Vec<bool> {
    let mut lexical = vec![true; chars.len()];
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = skip_comment(chars, i) {
            for mark in &mut lexical[i..end.min(chars.len())] {
                *mark = false;
            }
            i = end;
        } else if let Some(end) = string_literal_end(chars, i) {
            for mark in &mut lexical[i..end.min(chars.len())] {
                *mark = false;
            }
            i = end;
        } else if chars[i] == '\'' && is_char_literal(chars, i) {
            let end = skip_char(chars, i);
            for mark in &mut lexical[i..end.min(chars.len())] {
                *mark = false;
            }
            i = end;
        } else {
            i += 1;
        }
    }
    lexical
}

/// Skips whitespace and `//`/`/* */` comments from `at`.
fn skip_trivia(chars: &[char], at: usize) -> usize {
    let mut i = at;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
        } else if let Some(end) = skip_comment(chars, i) {
            i = end;
        } else {
            break;
        }
    }
    i
}

/// Index of the delimiter matching the one at `open` (literal/comment aware).
fn matching_delimiter(chars: &[char], open: usize, open_ch: char, close_ch: char) -> usize {
    let mut depth = 0usize;
    let mut i = open;
    while i < chars.len() {
        if let Some(end) = skip_comment(chars, i) {
            i = end;
            continue;
        }
        if let Some(end) = string_literal_end(chars, i) {
            i = end;
            continue;
        }
        let c = chars[i];
        if c == '\'' && is_char_literal(chars, i) {
            i = skip_char(chars, i);
            continue;
        }
        if c == open_ch {
            depth += 1;
        } else if c == close_ch {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
        i += 1;
    }
    chars.len().saturating_sub(1)
}

/// Whether a raw string literal starts at `i` — `r"..."`, `r#"..."#`, and the
/// raw byte/C forms once a `b`/`c` prefix is reached — and the index just past
/// its closing delimiter.
fn raw_string_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start;
    match chars.get(i) {
        Some('r') => {}
        Some('b') | Some('c') if chars.get(i + 1) == Some(&'r') => i += 1,
        _ => return None,
    }
    let mut hashes = 0usize;
    i += 1;
    while chars.get(i) == Some(&'#') {
        hashes += 1;
        i += 1;
    }
    if chars.get(i) != Some(&'"') {
        return None;
    }
    i += 1;
    while i < chars.len() {
        if chars[i] == '"' {
            let mut j = i + 1;
            let mut seen = 0usize;
            while seen < hashes && chars.get(j) == Some(&'#') {
                seen += 1;
                j += 1;
            }
            if seen == hashes {
                return Some(j);
            }
        }
        i += 1;
    }
    Some(chars.len())
}

/// Index just past the string literal starting at `i`, normal or raw.
fn string_literal_end(chars: &[char], i: usize) -> Option<usize> {
    if chars.get(i) == Some(&'"') {
        Some(skip_string(chars, i))
    } else {
        raw_string_end(chars, i)
    }
}

/// Index just past the double-quoted string opening at `open`.
fn skip_string(chars: &[char], open: usize) -> usize {
    let mut i = open + 1;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
        } else if chars[i] == '"' {
            return i + 1;
        } else {
            i += 1;
        }
    }
    chars.len()
}

/// Index just past the string literal opening at `i`, normal or raw.
pub fn skip_string_literal(chars: &[char], i: usize) -> Option<usize> {
    string_literal_end(chars, i)
}

/// Index just past the char literal opening at `open`.
fn skip_char(chars: &[char], open: usize) -> usize {
    let mut i = open + 1;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
        } else if chars[i] == '\'' {
            return i + 1;
        } else {
            i += 1;
        }
    }
    chars.len()
}

fn is_char_literal(chars: &[char], open: usize) -> bool {
    chars.get(open + 1) == Some(&'\\')
        || (chars.get(open + 2) == Some(&'\'') && chars.get(open + 1).is_some())
}

/// Collapses whitespace runs within a line to one space but keeps line
/// breaks, so rustfmt reflow never changes what the scanners see while
/// `//` comments still end where they end.
pub fn normalize(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_run = false;
    for c in src.chars() {
        if c == '\n' {
            out.push('\n');
            in_run = false;
        } else if c.is_whitespace() {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// comment/string-aware macro scanner
// ---------------------------------------------------------------------------

/// Finds every `format!(..)` / `t!(..)` call, skipping string literals,
/// char literals and comments so parens inside them never confuse the
/// paren stack.
pub fn scan_macro_calls(text: &str) -> Vec<MacroCall> {
    let chars: Vec<char> = text.chars().collect();
    let mut calls = Vec::new();
    let mut heads: Vec<(String, usize)> = Vec::new();
    // Macros awaiting their close paren: (kind, tok_start, depth at token).
    let mut pending: Vec<(Macro, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(end) = skip_comment(&chars, i) {
            i = end;
        } else if let Some(end) = string_literal_end(&chars, i) {
            i = end;
        } else if c == '\'' && is_char_literal(&chars, i) {
            i = skip_char(&chars, i);
        } else if c == '(' {
            heads.push((head_before(&chars, i), i));
            i += 1;
        } else if c == ')' {
            let own_open = heads.pop().map(|(_, open)| open);
            if let Some(&(kind, tok_start, depth)) = pending.last()
                && depth == heads.len()
            {
                pending.pop();
                calls.push(MacroCall {
                    kind,
                    tok_start,
                    open: own_open.unwrap_or(tok_start),
                    close: i,
                    heads: heads.clone(),
                });
            }
            i += 1;
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            let kind = if ident == "format" && chars.get(i) == Some(&'!') {
                Some(Macro::Format)
            } else if ident == "t" && chars.get(i) == Some(&'!') {
                Some(Macro::T)
            } else {
                None
            };
            if let Some(kind) = kind
                && chars.get(i + 1) == Some(&'(')
            {
                pending.push((kind, start, heads.len()));
            }
        } else {
            i += 1;
        }
    }
    calls
}

/// The identifier immediately before the `(` at `open`, including a `!`
/// (e.g. `t!`); empty when the paren is not a call (tuple, closure).
fn head_before(chars: &[char], open: usize) -> String {
    let mut i = open;
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    let mut end = i;
    if i > 0 && chars[i - 1] == '!' {
        i -= 1;
        end = i + 1; // keep the `!` in the head so `t!` stays distinct from `t`
    }
    let mut start = i;
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    if start == end {
        String::new()
    } else {
        chars[start..end].iter().collect()
    }
}

// ---------------------------------------------------------------------------
// string literal values and macro arguments
// ---------------------------------------------------------------------------

/// A decoded string literal value and the char index just past it.
struct Literal {
    value: String,
    end: usize,
}

/// Skips whitespace and comments inside a macro call from `at`.
fn skip_ws_and_comments(chars: &[char], mut i: usize) -> usize {
    loop {
        let next = skip_trivia(chars, i);
        if next == i {
            return i;
        }
        i = next;
    }
}

/// The string literal starting at `index`, if any (normal or raw, with any
/// number of `#`s). `end` points just past the closing quote.
fn literal_at(chars: &[char], index: usize) -> Option<Literal> {
    match chars.get(index)? {
        '"' => {
            let mut value = String::new();
            let mut i = index + 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => {
                        let escaped = *chars.get(i + 1)?;
                        value.push(match escaped {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        });
                        i += 2;
                    }
                    '"' => {
                        return Some(Literal { value, end: i + 1 });
                    }
                    other => {
                        value.push(other);
                        i += 1;
                    }
                }
            }
            None
        }
        'r' => {
            let mut i = index + 1;
            let mut hashes = 0usize;
            while chars.get(i) == Some(&'#') {
                hashes += 1;
                i += 1;
            }
            if chars.get(i) != Some(&'"') {
                return None;
            }
            i += 1;
            let start = i;
            while i < chars.len() {
                if chars[i] == '"' {
                    let mut j = i + 1;
                    let mut seen = 0usize;
                    while seen < hashes && chars.get(j) == Some(&'#') {
                        seen += 1;
                        j += 1;
                    }
                    if seen == hashes {
                        return Some(Literal {
                            value: chars[start..i].iter().collect(),
                            end: j,
                        });
                    }
                }
                i += 1;
            }
            None
        }
        _ => None,
    }
}

/// The first argument of a macro call when it is one or more adjacent string
/// literals (normal or raw); escaped quotes are unescaped.
pub fn first_arg_literal(text: &str, call: &MacroCall) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = skip_ws_and_comments(&chars, call.open + 1);
    let mut value = String::new();
    let mut any = false;
    while let Some(literal) = literal_at(&chars, i) {
        value.push_str(&literal.value);
        any = true;
        i = skip_ws_and_comments(&chars, literal.end);
    }
    any.then_some(value)
}

/// Keys of every `t!(` call whose first argument is a string literal
/// (tolerating whitespace, comments, newlines, raw strings and adjacent
/// literal continuation). Non-literal arguments are skipped here and covered
/// by the guards' runtime tables.
pub fn literal_keys(source: &str) -> Vec<String> {
    let (text, calls) = scan_source(source);
    calls
        .iter()
        .filter(|call| call.kind == Macro::T)
        .filter_map(|call| first_arg_literal(&text, call))
        .filter(|key| !key.is_empty())
        .collect()
}

/// Every string literal value in `source`, skipping comments, char literals
/// and lifetimes. Used by the service fault-key check.
pub fn string_literals(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let mut values = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = skip_comment(&chars, i) {
            i = end;
        } else if let Some(literal) = literal_at(&chars, i) {
            values.push(literal.value);
            i = literal.end;
        } else if chars[i] == '\'' && is_char_literal(&chars, i) {
            i = skip_char(&chars, i);
        } else {
            i += 1;
        }
    }
    values
}

/// The `%{placeholder}` names a string interpolates, as a set.
pub fn placeholders(text: &str) -> BTreeSet<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut names = BTreeSet::new();
    let mut i = 0;
    while i + 1 < chars.len() {
        if chars[i] == '%'
            && chars[i + 1] == '{'
            && let Some(close) = (i + 2..chars.len()).find(|&j| chars[j] == '}')
        {
            let name: String = chars[i + 2..close].iter().collect();
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                names.insert(name);
            }
            i = close + 1;
            continue;
        }
        i += 1;
    }
    names
}
