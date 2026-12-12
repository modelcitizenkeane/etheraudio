// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Natural sort (SPEC 7.4): used for every ordered list the API returns,
//! so "CL5 : 2" sorts before "CL5 : 10" and "Band" before "band 2".

use std::cmp::Ordering;

/// One run of a string: ASCII digits or other characters.
#[derive(Debug)]
enum Run<'a> {
    Digits(&'a str),
    Other(&'a str),
}

fn runs(s: &str) -> Vec<Run<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut digit: Option<bool> = None;
    for (i, c) in s.char_indices() {
        let d = c.is_ascii_digit();
        match digit {
            Some(prev) if prev != d => {
                out.push(if prev {
                    Run::Digits(&s[start..i])
                } else {
                    Run::Other(&s[start..i])
                });
                start = i;
            }
            _ => {}
        }
        digit = Some(d);
    }
    if let Some(d) = digit {
        out.push(if d {
            Run::Digits(&s[start..])
        } else {
            Run::Other(&s[start..])
        });
    }
    out
}

fn cmp_digits(a: &str, b: &str) -> Ordering {
    let ta = a.trim_start_matches('0');
    let tb = b.trim_start_matches('0');
    // Numeric value: more significant digits is larger, then lexical.
    ta.len()
        .cmp(&tb.len())
        .then_with(|| ta.cmp(tb))
        // Equal value: the shorter run (fewer leading zeros) first.
        .then_with(|| a.len().cmp(&b.len()))
}

/// Natural comparison (SPEC 7.4): runs of ASCII digits compare by numeric
/// value (leading zeros ignored, then the shorter run first), other runs
/// by their Unicode lowercase form, a digit run sorts before an other run;
/// if all runs are equal the shorter list first, then the byte order of
/// the original strings.
pub fn cmp(a: &str, b: &str) -> Ordering {
    let ra = runs(a);
    let rb = runs(b);
    for (x, y) in ra.iter().zip(&rb) {
        let o = match (x, y) {
            (Run::Digits(x), Run::Digits(y)) => cmp_digits(x, y),
            (Run::Other(x), Run::Other(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
            (Run::Digits(_), Run::Other(_)) => Ordering::Less,
            (Run::Other(_), Run::Digits(_)) => Ordering::Greater,
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    ra.len().cmp(&rb.len()).then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(v: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        v.sort_by(|a, b| cmp(a, b));
        v
    }

    #[test]
    fn digits_by_value() {
        assert_eq!(cmp("CL5 : 2", "CL5 : 10"), Ordering::Less);
        assert_eq!(
            sorted(&["CL5 : 10", "CL5 : 2", "CL5 : 1"]),
            ["CL5 : 1", "CL5 : 2", "CL5 : 10"]
        );
        assert_eq!(cmp("a9", "a10"), Ordering::Less);
        assert_eq!(cmp("a100", "a99"), Ordering::Greater);
    }

    #[test]
    fn leading_zeros_and_ties() {
        assert_eq!(cmp("a01", "a1"), Ordering::Greater, "shorter run first");
        assert_eq!(cmp("a1", "a01"), Ordering::Less);
        assert_eq!(cmp("a007", "a8"), Ordering::Less);
        assert_eq!(cmp("x", "x"), Ordering::Equal);
    }

    #[test]
    fn case_insensitive_then_bytes() {
        assert_eq!(cmp("Band", "band 2"), Ordering::Less);
        assert_eq!(
            cmp("band", "Band"),
            Ordering::Greater,
            "byte order tie-break"
        );
        assert_eq!(cmp("Band", "band"), Ordering::Less);
        assert_eq!(cmp("alpha", "Beta"), Ordering::Less);
        assert_eq!(cmp("Ärger", "ärger"), Ordering::Less);
    }

    #[test]
    fn digit_before_other_and_shorter_first() {
        assert_eq!(cmp("1abc", "abc"), Ordering::Less);
        assert_eq!(cmp("abc", "abc 1"), Ordering::Less);
        assert_eq!(cmp("", "a"), Ordering::Less);
        assert_eq!(cmp("Stage 1", "Stage 1x"), Ordering::Less);
    }
}
