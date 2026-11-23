//! Minimal readers for Valve's text and binary KeyValues formats.

use crate::error::{Error, Result};

const MAX_DEPTH: usize = 64;

/// A KeyValues node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Vdf {
    /// Leaf.
    Str(String),
    /// Integer leaf (binary only).
    Int(u64),
    /// Ordered children.
    Map(Vec<(String, Vdf)>),
}

impl Vdf {
    /// Child by case-insensitive key.
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        self.entries().iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }

    /// Leaf text.
    pub fn str(&self) -> Option<&str> {
        match self {
            Vdf::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Children; empty for leaves.
    pub fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Map(m) => m,
            _ => &[],
        }
    }
}

fn bad(msg: &str) -> Error {
    Error::parse("vdf", msg)
}

/// Parse text KeyValues.
pub fn parse_text(s: &str) -> Result<Vdf> {
    let mut t = Tokens { chars: s.trim_start_matches('\u{feff}').chars().peekable() };
    text_map(&mut t, 0)
}

enum Tok {
    Str(String),
    Open,
    Close,
    End,
}

struct Tokens<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
}

impl Tokens<'_> {
    fn next(&mut self) -> Result<Tok> {
        loop {
            match self.chars.next() {
                None => return Ok(Tok::End),
                Some(c) if c.is_whitespace() => {}
                Some('/') if self.chars.peek() == Some(&'/') => {
                    while self.chars.next().is_some_and(|c| c != '\n') {}
                }
                Some('{') => return Ok(Tok::Open),
                Some('}') => return Ok(Tok::Close),
                Some('"') => return self.quoted(),
                Some(c) => {
                    let mut s = String::from(c);
                    while let Some(c) =
                        self.chars.next_if(|c| !c.is_whitespace() && !"{}\"".contains(*c))
                    {
                        s.push(c);
                    }
                    return Ok(Tok::Str(s));
                }
            }
        }
    }

    fn quoted(&mut self) -> Result<Tok> {
        let mut s = String::new();
        loop {
            match self.chars.next().ok_or_else(|| bad("unterminated string"))? {
                '"' => return Ok(Tok::Str(s)),
                '\\' => match self.chars.next().ok_or_else(|| bad("unterminated escape"))? {
                    'n' => s.push('\n'),
                    't' => s.push('\t'),
                    c => s.push(c),
                },
                c => s.push(c),
            }
        }
    }
}

fn text_map(t: &mut Tokens<'_>, depth: usize) -> Result<Vdf> {
    if depth > MAX_DEPTH {
        return Err(bad("nested too deeply"));
    }
    let mut out = Vec::new();
    loop {
        match t.next()? {
            Tok::End if depth == 0 => return Ok(Vdf::Map(out)),
            Tok::Close if depth > 0 => return Ok(Vdf::Map(out)),
            Tok::Str(k) => match t.next()? {
                Tok::Str(v) => out.push((k, Vdf::Str(v))),
                Tok::Open => out.push((k, text_map(t, depth + 1)?)),
                _ => return Err(bad("key without value")),
            },
            _ => return Err(bad("unbalanced braces")),
        }
    }
}

/// Parse binary KeyValues (`shortcuts.vdf`).
pub fn parse_binary(b: &[u8]) -> Result<Vdf> {
    let mut rest = b;
    binary_map(&mut rest, 0)
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, tail) = b.split_at_checked(n).ok_or_else(|| bad("truncated"))?;
    *b = tail;
    Ok(head)
}

fn cstr(b: &mut &[u8]) -> Result<String> {
    let n = b.iter().position(|c| *c == 0).ok_or_else(|| bad("truncated string"))?;
    let s = String::from_utf8_lossy(take(b, n)?).into_owned();
    take(b, 1)?;
    Ok(s)
}

fn int(b: &mut &[u8], n: usize) -> Result<Vdf> {
    let mut buf = [0u8; 8];
    buf[..n].copy_from_slice(take(b, n)?);
    Ok(Vdf::Int(u64::from_le_bytes(buf)))
}

fn binary_map(b: &mut &[u8], depth: usize) -> Result<Vdf> {
    if depth > MAX_DEPTH {
        return Err(bad("nested too deeply"));
    }
    let mut out = Vec::new();
    loop {
        // Some writers omit the outermost end marker.
        if b.is_empty() && depth == 0 {
            return Ok(Vdf::Map(out));
        }
        let kind = take(b, 1)?[0];
        if kind == 0x08 {
            return Ok(Vdf::Map(out));
        }
        let key = cstr(b)?;
        let value = match kind {
            0x00 => binary_map(b, depth + 1)?,
            0x01 => Vdf::Str(cstr(b)?),
            0x02 | 0x03 | 0x04 | 0x06 => int(b, 4)?,
            0x07 | 0x0a => int(b, 8)?,
            _ => return Err(bad("unknown type")),
        };
        out.push((key, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text() {
        let v = parse_text("// c\n\"a\" { \"P\" \"C:\\\\x\" b { } unq val }").unwrap();
        assert_eq!(v.get("A").unwrap().get("p").unwrap().str(), Some("C:\\x"));
        assert_eq!(v.get("a").unwrap().get("unq").unwrap().str(), Some("val"));
        for bad in ["\"a\"", "\"a\" {", "}", "\"a", "{"] {
            assert!(parse_text(bad).is_err(), "{bad}");
        }
        assert!(parse_text(&"a {".repeat(5000)).is_err());
    }

    #[test]
    fn binary() {
        let b = b"\x00shortcuts\x00\x000\x00\x02appid\x00\x01\x00\x00\x80\x01AppName\x00Foo\x00\x08\x08\x08";
        let v = parse_binary(b).unwrap();
        let s = v.get("shortcuts").unwrap().get("0").unwrap();
        assert_eq!(s.get("appid"), Some(&Vdf::Int(0x8000_0001)));
        assert_eq!(s.get("appname").unwrap().str(), Some("Foo"));
        for n in 1..b.len() - 1 {
            let _ = parse_binary(&b[..n]); // must not panic
        }
        assert!(parse_binary(b"\x09x\x00").is_err());
    }
}
