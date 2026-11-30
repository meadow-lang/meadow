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

/// Read a `requires` file.
pub fn parse(text: &str) -> Requires {
    let mut out = Requires::default();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let req = match words.as_slice() {
            [lang, "nightly", date] if is_date(date) => Some(Requirement::Nightly {
                lang: lang.to_string(),
                date: date.to_string(),
            }),
            [lang, version] if parse_version(version).is_some() => Some(Requirement::Stable {
                lang: lang.to_string(),
                version: version.trim_start_matches('v').to_string(),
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

/// `YYYY-MM-DD`, which compares as a string in the order of the days.
pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        })
}

/// A version's numbers and its pre-release part: `0.1.0-alpha` is
/// `([0, 1, 0], Some("alpha"))`. A leading `v` is allowed.
fn parse_version(s: &str) -> Option<(Vec<u64>, Option<&str>)> {
    let s = s.trim_start_matches('v');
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
}
