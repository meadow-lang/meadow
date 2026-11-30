//! The languages `meadowup` installs, and what each one's release holds.
//!
//! Meadow came first, and everything about its install -- `~/.meadow/bin`,
//! the `channel` and `toolchain` records beside it -- is as it was before
//! there was a second language. Idyll is built on Meadow: one standalone
//! executable, which runs a `meadow` to do its work, and so says which
//! `meadow` will do in a `requires` file in its archive (see
//! [`crate::requires`]).
//!
//! A language is a row of [`LANGUAGES`]: where its releases are, what the
//! archive for a target is called, what is in it, and which targets it is
//! built for. Everything else in `meadowup` works from that row.

/// A language `meadowup` knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lang {
    Meadow,
    Idyll,
}

/// Whether a language is built for a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// Every release has a build for it.
    Built,
    /// A release may have one: the build is experimental, and its job may
    /// fail without holding the release back.
    Experimental,
    /// There is no build for it at all, and this says what the target is
    /// called to a person: `ARM Windows`.
    Missing(&'static str),
}

/// One language's row.
#[derive(Debug)]
pub struct Language {
    pub lang: Lang,
    /// As it is written on the command line: `meadow`, `idyll`.
    pub name: &'static str,
    /// The GitHub repository its releases are published in.
    pub repo: &'static str,
    /// The archive for a target is `<stem>-<target>.tar.gz`, `.zip` on
    /// Windows.
    pub stem: &'static str,
    /// The executable that goes on the `PATH`, without `.exe`.
    pub exe: &'static str,
    /// The executables the archive holds, without `.exe`.
    pub binaries: &'static [&'static str],
    /// The file in the archive that says which `meadow` the language needs,
    /// if it needs one.
    pub requires: Option<&'static str>,
    /// The targets it is built for, experimental ones included.
    pub targets: &'static [(&'static str, Support)],
}

/// Every language, Meadow first.
pub const LANGUAGES: &[Language] = &[
    Language {
        lang: Lang::Meadow,
        name: "meadow",
        repo: crate::REPO,
        stem: "meadow",
        exe: "meadow",
        // MeadowBoot, with what it finds beside it, on the targets it is
        // built for; the Rust `meadow` alone on the others. See
        // `crate::toolchain`.
        binaries: &["MeadowBoot", "meadow", "meadowup"],
        requires: None,
        targets: &[
            ("x86_64-unknown-linux-gnu", Support::Built),
            ("aarch64-unknown-linux-gnu", Support::Built),
            ("x86_64-apple-darwin", Support::Built),
            ("aarch64-apple-darwin", Support::Built),
            ("x86_64-pc-windows-msvc", Support::Built),
            ("aarch64-pc-windows-msvc", Support::Built),
            ("aarch64-linux-android", Support::Built),
        ],
    },
    Language {
        lang: Lang::Idyll,
        name: "idyll",
        repo: "meadow-lang/idyll",
        stem: "idyll",
        exe: "idyll",
        binaries: &["idyll"],
        requires: Some("requires"),
        targets: &[
            ("x86_64-unknown-linux-gnu", Support::Built),
            ("x86_64-pc-windows-msvc", Support::Built),
            ("aarch64-apple-darwin", Support::Built),
            ("x86_64-apple-darwin", Support::Experimental),
            ("aarch64-unknown-linux-gnu", Support::Experimental),
            ("aarch64-pc-windows-msvc", Support::Missing("ARM Windows")),
            ("aarch64-linux-android", Support::Missing("Android")),
        ],
    },
];

impl Lang {
    /// Every language, in the order they are listed.
    pub fn all() -> impl Iterator<Item = Lang> {
        LANGUAGES.iter().map(|l| l.lang)
    }

    /// The language called `name` on the command line.
    pub fn named(name: &str) -> Option<Lang> {
        LANGUAGES.iter().find(|l| l.name == name).map(|l| l.lang)
    }

    /// Its row.
    pub fn info(self) -> &'static Language {
        LANGUAGES
            .iter()
            .find(|l| l.lang == self)
            .expect("every language has a row")
    }

    pub fn name(self) -> &'static str {
        self.info().name
    }

    pub fn repo(self) -> &'static str {
        self.info().repo
    }

    /// What its archive for `target` is called.
    pub fn asset(self, target: &str) -> String {
        format!("{}-{target}.{}", self.info().stem, crate::archive_ext())
    }

    /// The file name of the executable that goes on the `PATH`.
    pub fn exe(self) -> String {
        exe(self.info().exe)
    }

    /// Whether it is built for `target`.
    pub fn support(self, target: &str) -> Support {
        self.info()
            .targets
            .iter()
            .find(|(t, _)| *t == target)
            .map(|(_, s)| *s)
            .unwrap_or(Support::Missing("this machine"))
    }

    /// The error for a target it has no build for at all, or `None`.
    pub fn unsupported(self, target: &str) -> Option<String> {
        let Support::Missing(what) = self.support(target) else {
            return None;
        };
        let built: Vec<&str> = self
            .info()
            .targets
            .iter()
            .filter(|(_, s)| !matches!(s, Support::Missing(_)))
            .map(|(t, _)| *t)
            .collect();
        Some(format!(
            "{} is not built for {what} ({target}), so there is nothing to install. \
             It is built for {}",
            self.name(),
            built.join(", ")
        ))
    }
}

/// An executable's file name on this system.
pub fn exe(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_is_found_by_its_name() {
        for lang in Lang::all() {
            assert_eq!(Lang::named(lang.name()), Some(lang));
        }
        assert_eq!(Lang::named("nightly"), None);
        assert_eq!(Lang::named("stable"), None);
    }

    #[test]
    fn meadow_is_as_it_was() {
        assert_eq!(Lang::Meadow.repo(), crate::REPO);
        assert_eq!(Lang::Meadow.exe(), crate::exe_name());
        assert_eq!(
            Lang::Meadow.asset("x86_64-unknown-linux-gnu"),
            format!("meadow-x86_64-unknown-linux-gnu.{}", crate::archive_ext())
        );
        assert_eq!(Lang::Meadow.info().requires, None);
    }

    #[test]
    fn idyll_has_no_build_for_arm_windows_or_android_and_says_so() {
        assert_eq!(Lang::Idyll.repo(), "meadow-lang/idyll");
        assert_eq!(
            Lang::Idyll.asset("aarch64-apple-darwin"),
            format!("idyll-aarch64-apple-darwin.{}", crate::archive_ext())
        );
        assert_eq!(
            Lang::Idyll.support("x86_64-pc-windows-msvc"),
            Support::Built
        );
        assert_eq!(
            Lang::Idyll.support("x86_64-apple-darwin"),
            Support::Experimental
        );
        let said = Lang::Idyll.unsupported("aarch64-pc-windows-msvc").unwrap();
        assert!(said.contains("ARM Windows"), "{said}");
        let said = Lang::Idyll.unsupported("aarch64-linux-android").unwrap();
        assert!(said.contains("Android"), "{said}");
        assert_eq!(Lang::Idyll.unsupported("x86_64-unknown-linux-gnu"), None);
        assert_eq!(Lang::Meadow.unsupported("aarch64-linux-android"), None);
    }
}
