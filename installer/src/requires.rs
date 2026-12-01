//! What a language built on Meadow says it needs of the `meadow` it runs.
//!
//! An Idyll archive carries a `requires` file of plain-text lines, any one of
//! which is enough:
//!
//! ```text
//! meadow 0.5.0                 a stable meadow, 0.5.0 or later
//! meadow nightly 2026-11-27    a nightly meadow, built that day or later
//! ```
//!
//! A stable line is met only by a stable build and a nightly line only by a
//! nightly one: a nightly of some version is not that release, and a release
//! has no day it was built that a nightly's could be compared with. A blank
//! line, or one starting with `#`, says nothing.
//!
//! The file is UTF-8, with or without a byte-order mark. One saved as
//! UTF-16 is refused rather than read as asking nothing, which is what its
//! lines would seem to be.

use crate::Channel;

/// One line of a `requires` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Requirement {
    /// A stable build of `lang`, `version` or later.
    Stable { lang: String, version: String },
    /// A nightly build of `lang`, built on `date` (`YYYY-MM-DD`) or later.
    Nightly { lang: String, date: String },
}

/// A `requires` file, read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requires {
    /// What it asks for, any one of which will do.
    pub any: Vec<Requirement>,
    /// The lines that were not understood, as they were written: a newer
    /// form than this `meadowup` knows, most likely, and said so rather than
    /// refused.
    pub ignored: Vec<String>,
}

/// A build that might meet a requirement: its language, its channel, and
/// its version or the day it was built, as far as they are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate<'a> {
    pub lang: &'a str,
    pub channel: Option<Channel>,
    pub version: Option<&'a str>,
    pub date: Option<&'a str>,
}

/// Why a `requires` file's bytes are not text this reads: an encoding with
/// a zero byte in every ASCII character, as a Windows editor may save a
/// file in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// UTF-16: a byte-order mark for it, or a zero byte in every other.
    Utf16,
    /// UTF-32: a byte-order mark for it, or three zero bytes in every four.
    Utf32,
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Unreadable::Utf16 => "UTF-16",
            Unreadable::Utf32 => "UTF-32",
        })
    }
}

/// A `requires` file's bytes as text: UTF-8, with or without a byte-order
/// mark. What it says is all ASCII, so a byte that is not UTF-8 -- Latin-1,
/// say -- is read as a character no line it is in can be understood with,
/// rather than refused; but a file in UTF-16 or UTF-32 is refused, as its
/// lines would otherwise all seem to say nothing.
pub fn decode(bytes: &[u8]) -> Result<String, Unreadable> {
    if bytes.starts_with(&[0xff, 0xfe, 0, 0]) || bytes.starts_with(&[0, 0, 0xfe, 0xff]) {
        return Err(Unreadable::Utf32);
    }
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return Err(Unreadable::Utf16);
    }
    if bytes.contains(&0) {
        // Three zero bytes in each four is UTF-32's ASCII; one in two,
        // UTF-16's.
        let zeros_in_fours = bytes
            .chunks(4)
            .filter(|c| c.len() == 4)
            .all(|c| c.iter().filter(|b| **b == 0).count() == 3);
        return Err(if bytes.len().is_multiple_of(4) && zeros_in_fours {
            Unreadable::Utf32
        } else {
            Unreadable::Utf16
        });
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// Read a `requires` file. A language's name and the word `nightly` are
/// read in any case -- `Meadow 0.5.0` is `meadow 0.5.0` -- a version may
/// start with `v` or `V`, and what follows a `#` on a line is a comment.
pub fn parse(text: &str) -> Requires {
    let mut out = Requires::default();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let line = line.trim().trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let req = match words.as_slice() {
            [lang, nightly, date] if nightly.eq_ignore_ascii_case("nightly") && is_date(date) => {
                Some(Requirement::Nightly {
                    lang: lang.to_ascii_lowercase(),
                    date: date.to_string(),
                })
            }
            [lang, version] if parse_version(version).is_some() => Some(Requirement::Stable {
                lang: lang.to_ascii_lowercase(),
                version: version.trim_start_matches(['v', 'V']).to_string(),
            }),
            _ => None,
        };
        match req {
            Some(r) => out.any.push(r),
            None => out.ignored.push(line.to_string()),
        }
    }
    out
}

impl Requires {
    /// What it asks of `lang`.
    pub fn of<'a>(&'a self, lang: &'a str) -> impl Iterator<Item = &'a Requirement> + 'a {
        self.any.iter().filter(move |r| r.lang() == lang)
    }

    /// Whether it asks anything of `lang`.
    pub fn asks_of(&self, lang: &str) -> bool {
        self.of(lang).next().is_some()
    }

    /// Whether `c` meets one of its lines. A file that asks nothing of `c`'s
    /// language is met by anything.
    pub fn met_by(&self, c: &Candidate) -> bool {
        !self.asks_of(c.lang) || self.of(c.lang).any(|r| r.met_by(c))
    }

    /// The lines for `lang`, as a person reads them: `meadow 0.5.0 or meadow
    /// nightly 2026-11-27`.
    pub fn describe(&self, lang: &str) -> String {
        let lines: Vec<String> = self.of(lang).map(Requirement::to_string).collect();
        lines.join(" or ")
    }
}

impl Requirement {
    pub fn lang(&self) -> &str {
        match self {
            Requirement::Stable { lang, .. } | Requirement::Nightly { lang, .. } => lang,
        }
    }

    /// Whether `c` meets this line.
    pub fn met_by(&self, c: &Candidate) -> bool {
        if c.lang != self.lang() {
            return false;
        }
        match self {
            Requirement::Stable { version, .. } => {
                c.channel == Some(Channel::Stable)
                    && c.version.is_some_and(|have| at_least(have, version))
            }
            Requirement::Nightly { date, .. } => {
                c.channel == Some(Channel::Nightly)
                    && c.date
                        .is_some_and(|have| is_date(have) && have >= date.as_str())
            }
        }
    }
}

impl std::fmt::Display for Requirement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Requirement::Stable { lang, version } => write!(f, "{lang} {version}"),
            Requirement::Nightly { lang, date } => write!(f, "{lang} nightly {date}"),
        }
    }
}

/// `YYYY-MM-DD`, a day there is, which compares as a string in the order of
/// the days.
pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    let shaped = b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        });
    if !shaped {
        return false;
    }
    let num = |r: std::ops::Range<usize>| s[r].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (num(0..4), num(5..7), num(8..10));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

/// A version's numbers and its pre-release part: `0.1.0-alpha` is
/// `([0, 1, 0], Some("alpha"))`. A leading `v` is allowed.
fn parse_version(s: &str) -> Option<(Vec<u64>, Option<&str>)> {
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let nums: Option<Vec<u64>> = core.split('.').map(|n| n.parse().ok()).collect();
    let nums = nums.filter(|n| !n.is_empty() && n.len() <= 4)?;
    Some((nums, pre.filter(|p| !p.is_empty())))
}

/// Whether the version `have` is `min` or later, as semantic versioning
/// orders them: the numbers first, and a pre-release before its release.
pub fn at_least(have: &str, min: &str) -> bool {
    let (Some((h, hp)), Some((m, mp))) = (parse_version(have), parse_version(min)) else {
        return false;
    };
    let width = h.len().max(m.len());
    let pad = |v: &[u64]| {
        let mut v = v.to_vec();
        v.resize(width, 0);
        v
    };
    match pad(&h).cmp(&pad(&m)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (hp, mp) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(a), Some(b)) => pre_at_least(a, b),
        },
    }
}

/// Pre-release parts, compared by their dot-separated identifiers: numbers
/// as numbers, and below words.
fn pre_at_least(have: &str, min: &str) -> bool {
    let mut h = have.split('.');
    let mut m = min.split('.');
    loop {
        match (h.next(), m.next()) {
            (_, None) => return true,
            (None, Some(_)) => return false,
            (Some(a), Some(b)) => {
                let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => a.cmp(b),
                };
                match ord {
                    std::cmp::Ordering::Equal => continue,
                    o => return o == std::cmp::Ordering::Greater,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stable(version: &str) -> Candidate<'_> {
        Candidate {
            lang: "meadow",
            channel: Some(Channel::Stable),
            version: Some(version),
            date: None,
        }
    }

    fn nightly(date: &str) -> Candidate<'_> {
        Candidate {
            lang: "meadow",
            channel: Some(Channel::Nightly),
            version: Some("0.5.0"),
            date: Some(date),
        }
    }

    #[test]
    fn both_forms_are_read_and_comments_and_blanks_skipped() {
        let r = parse("# what idyll needs\n\nmeadow 0.5.0\r\nmeadow nightly 2026-11-27\n");
        assert_eq!(
            r.any,
            vec![
                Requirement::Stable {
                    lang: "meadow".into(),
                    version: "0.5.0".into()
                },
                Requirement::Nightly {
                    lang: "meadow".into(),
                    date: "2026-11-27".into()
                },
            ]
        );
        assert!(r.ignored.is_empty());
        assert_eq!(
            r.describe("meadow"),
            "meadow 0.5.0 or meadow nightly 2026-11-27"
        );
    }

    #[test]
    fn a_line_not_understood_is_kept_aside_rather_than_refused() {
        let r = parse("meadow nightly yesterday\nmeadow >= 0.5\nmeadow 0.5.0\n");
        assert_eq!(r.any.len(), 1);
        assert_eq!(r.ignored, ["meadow nightly yesterday", "meadow >= 0.5"]);
    }

    #[test]
    fn a_stable_line_is_met_by_that_release_or_a_later_one_only() {
        let r = parse("meadow 0.5.0");
        assert!(r.met_by(&stable("0.5.0")));
        assert!(r.met_by(&stable("0.6.1")));
        assert!(r.met_by(&stable("1.0.0")));
        assert!(!r.met_by(&stable("0.4.0")));
        assert!(!r.met_by(&stable("0.5.0-alpha")));
        // A nightly of 0.5.0 is not the 0.5.0 release.
        assert!(!r.met_by(&nightly("2030-01-01")));
    }

    #[test]
    fn a_nightly_line_is_met_by_a_nightly_of_that_day_or_later_only() {
        let r = parse("meadow nightly 2026-11-27");
        assert!(r.met_by(&nightly("2026-11-27")));
        assert!(r.met_by(&nightly("2026-12-01")));
        assert!(!r.met_by(&nightly("2026-11-26")));
        assert!(!r.met_by(&stable("9.0.0")));
        // A nightly whose day is not known meets no day.
        assert!(!r.met_by(&Candidate {
            date: None,
            ..nightly("2026-11-27")
        }));
    }

    #[test]
    fn any_one_line_is_enough() {
        let r = parse("meadow 0.5.0\nmeadow nightly 2026-11-27");
        assert!(r.met_by(&stable("0.5.0")));
        assert!(r.met_by(&nightly("2026-11-28")));
        assert!(!r.met_by(&stable("0.4.0")));
        assert!(!r.met_by(&nightly("2026-11-01")));
    }

    #[test]
    fn a_local_build_meets_neither_kind_of_line() {
        let local = Candidate {
            lang: "meadow",
            channel: None,
            version: Some("0.5.0"),
            date: None,
        };
        assert!(!parse("meadow 0.5.0").met_by(&local));
        assert!(!parse("meadow nightly 2026-11-27").met_by(&local));
        // But nothing asked is met by anything.
        assert!(parse("").met_by(&local));
    }

    #[test]
    fn versions_order_as_semver_does() {
        assert!(at_least("0.10.0", "0.9.0"));
        assert!(at_least("v0.5.0", "0.5"));
        assert!(at_least("0.1.0-alpha", "0.1.0-alpha"));
        assert!(at_least("0.1.0-beta", "0.1.0-alpha"));
        assert!(at_least("0.1.0-alpha.10", "0.1.0-alpha.9"));
        assert!(at_least("0.1.0", "0.1.0-alpha"));
        assert!(!at_least("0.1.0-alpha", "0.1.0"));
        assert!(!at_least("nonsense", "0.1.0"));
    }

    #[test]
    fn dates_are_checked_for_shape() {
        assert!(is_date("2026-11-27"));
        assert!(!is_date("2026-1-27"));
        assert!(!is_date("2026/11/27"));
        assert!(!is_date("today"));
    }

    #[test]
    fn a_date_is_a_day_there_is() {
        for good in [
            "2026-01-31",
            "2026-04-30",
            "2028-02-29",
            "2000-02-29",
            "2026-12-01",
        ] {
            assert!(is_date(good), "{good}");
        }
        for bad in [
            "2026-00-10",
            "2026-13-01",
            "2026-11-00",
            "2026-11-31",
            "2026-02-29",
            "1900-02-29",
            "2026-99-99",
        ] {
            assert!(!is_date(bad), "{bad}");
        }
        // And a line with one is not understood, rather than met by any
        // nightly at all.
        let r = parse("meadow nightly 2026-19-45\n");
        assert!(r.any.is_empty());
        assert_eq!(r.ignored, ["meadow nightly 2026-19-45"]);
    }

    #[test]
    fn a_language_and_nightly_are_read_in_any_case() {
        let r = parse("Meadow 0.5.0\nMEADOW Nightly 2026-11-27\n");
        assert!(r.ignored.is_empty(), "{:?}", r.ignored);
        assert!(r.asks_of("meadow"));
        assert!(r.met_by(&stable("0.5.0")));
        assert!(r.met_by(&nightly("2026-11-28")));
        assert!(!r.met_by(&stable("0.4.0")));
    }

    #[test]
    fn a_file_is_read_as_utf8_with_or_without_a_mark_and_utf16_or_32_is_refused() {
        assert_eq!(decode(b"meadow 0.5.0\n").unwrap(), "meadow 0.5.0\n");
        assert_eq!(
            decode(b"\xef\xbb\xbfmeadow 0.5.0\n").unwrap(),
            "meadow 0.5.0\n"
        );
        let utf16 = |be: bool, mark: bool| -> Vec<u8> {
            let text = if mark {
                "\u{feff}meadow 0.5.0\n"
            } else {
                "meadow 0.5.0\n"
            };
            text.encode_utf16()
                .flat_map(|u| if be { u.to_be_bytes() } else { u.to_le_bytes() })
                .collect()
        };
        let utf32 = |be: bool, mark: bool| -> Vec<u8> {
            let text = if mark {
                "\u{feff}meadow 0.5.0\n"
            } else {
                "meadow 0.5.0\n"
            };
            text.chars()
                .flat_map(|c| {
                    let u = c as u32;
                    if be { u.to_be_bytes() } else { u.to_le_bytes() }
                })
                .collect()
        };
        for be in [false, true] {
            for mark in [false, true] {
                assert_eq!(
                    decode(&utf16(be, mark)),
                    Err(Unreadable::Utf16),
                    "{be} {mark}"
                );
                assert_eq!(
                    decode(&utf32(be, mark)),
                    Err(Unreadable::Utf32),
                    "{be} {mark}"
                );
            }
        }
        assert_eq!(Unreadable::Utf32.to_string(), "UTF-32");
        // Latin-1 is read, its ASCII as ASCII: a line with what is not
        // ASCII in it is not understood, and the others are.
        let text = decode(b"# caf\xe9\nmeadow 0.5.0\nmeadow \xe90.6\n").unwrap();
        let r = parse(&text);
        assert_eq!(r.any.len(), 1);
        assert_eq!(r.ignored.len(), 1);
    }

    #[test]
    fn a_version_may_start_with_a_capital_v_and_a_comment_may_follow() {
        let r =
            parse("meadow V99.0.0\nmeadow 0.5.0 # what idyll needs\nmeadow nightly 2026-11-27#x\n");
        assert!(r.ignored.is_empty(), "{:?}", r.ignored);
        assert_eq!(
            r.describe("meadow"),
            "meadow 99.0.0 or meadow 0.5.0 or meadow nightly 2026-11-27"
        );
    }
}
