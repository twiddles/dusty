use std::ffi::OsStr;
use std::iter::Peekable;
use std::str::Chars;

use regex::{RegexSet, RegexSetBuilder, escape};

// Match the whole entry name using Dusty's original filepath.Match syntax.
// Braces are literal, '?' consumes one Unicode character, and '^' negates a class.
pub struct Excludes(RegexSet);

impl Excludes {
    pub fn new(patterns: &[String]) -> Result<Self, String> {
        let expressions = patterns
            .iter()
            .map(|pattern| {
                expression(pattern)
                    .map_err(|error| format!("invalid --exclude pattern {pattern:?}: {error}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        RegexSetBuilder::new(expressions)
            .dot_matches_new_line(true)
            .build()
            .map(Self)
            .map_err(|error| error.to_string())
    }

    pub fn matches(&self, name: &OsStr) -> bool {
        !self.0.is_empty() && self.0.is_match(&name.to_string_lossy())
    }
}

fn expression(pattern: &str) -> Result<String, &'static str> {
    let mut chars = pattern.chars().peekable();
    let mut out = String::from(r"\A");
    while let Some(ch) = chars.next() {
        match ch {
            '*' => {
                while chars.next_if_eq(&'*').is_some() {}
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => out.push_str(&class(&mut chars)?),
            '\\' if cfg!(unix) => {
                out.push_str(&escape(&chars.next().ok_or("trailing escape")?.to_string()))
            }
            _ => out.push_str(&escape(&ch.to_string())),
        }
    }
    out.push_str(r"\z");
    Ok(out)
}

fn class(chars: &mut Peekable<Chars<'_>>) -> Result<String, &'static str> {
    let negated = chars.next_if_eq(&'^').is_some();
    let mut ranges = String::new();
    loop {
        let lo = class_character(chars)?;
        let hi = if chars.next_if_eq(&'-').is_some() {
            class_character(chars)?
        } else {
            lo
        };
        if lo <= hi {
            // Scalar escapes also disambiguate regex set operators like &&.
            use std::fmt::Write;
            write!(ranges, r"\x{{{:x}}}-\x{{{:x}}}", lo as u32, hi as u32).unwrap();
        }
        if chars.next_if_eq(&']').is_some() {
            break;
        }
    }
    if ranges.is_empty() {
        return Ok(if negated { "." } else { r"[^\s\S]" }.into());
    }
    Ok(format!("[{}{ranges}]", if negated { "^" } else { "" }))
}

fn class_character(chars: &mut Peekable<Chars<'_>>) -> Result<char, &'static str> {
    match chars.next() {
        None => Err("unclosed character class"),
        Some('-' | ']') => Err("expected a character in class"),
        Some('\\') if cfg!(unix) => chars.next().ok_or("trailing escape"),
        Some(ch) => Ok(ch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn glob_compatibility() {
        for (pattern, matched, kept) in [
            ("?.txt", "猫.txt", "ab.txt"),
            ("[é-ê]?", "êt", "et"),
            ("[!a]", "!", "b"),
            ("[^a]", "b", "a"),
            ("{a,b}", "{a,b}", "a"),
            ("**/a", "dir/a", "a"),
        ] {
            let filter = Excludes::new(&[pattern.into()]).unwrap();
            assert!(filter.matches(OsStr::new(matched)));
            assert!(!filter.matches(OsStr::new(kept)));
        }
        for bad in ["[", "[-]", "[a-]"] {
            assert!(Excludes::new(&[bad.into()]).is_err());
        }
    }
}
