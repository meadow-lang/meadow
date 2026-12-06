//! Toolchains side by side: more than one of each language installed, one
//! of them the default.
//!
//! ```text
//! ~/.meadow/
//!   bin/                              on the PATH: each language's default
//!     meadow  meadow-rust  lib/ ...   exactly as before there were others
//!     idyll   idyll.meadow
//!     meadowup
//!   channel   toolchain               meadow's channel and record, as before
//!   toolchains/
//!     meadow/
//!       default                       the name of the default meadow
//!       stable-0.4.0/                 laid out as bin is, with its record
//!       nightly-2026-11-28-84c9bd8/
//!     idyll/
//!       default  channel
//!       nightly-2026-11-30-0adc4ed/   idyll, requires, idyll.meadow, record
//! ```
//!
//! **Names.** A toolchain is named for what it was built from, so that two
//! builds never share a directory: `stable-0.4.0` for a release whose tag
//! does not move, and, for one published under a tag that does -- every
//! nightly, and Idyll's stable `v0.1.0-alpha` -- the words of its release's
//! name joined with `-`: `nightly-2026-11-28-84c9bd8`,
//! `stable-0.1.0-alpha-2026-11-30-0adc4ed`. Binaries installed with `--from`
//! are `local`, one of them, replaced by the next. A moving tag's older
//! builds are gone from GitHub once it moves, so the only copy of one is the
//! one installed here.
//!
//! **The default is copied into `bin`**, never linked or shimmed: MeadowBoot
//! finds its library beside its own executable, and macOS reports a link's
//! own path as the program's (see [`crate::toolchain`]). So `bin` holds the
//! default meadow exactly as an install before toolchains side by side left
//! it, and an install of that time keeps working as it is.
//!
//! **An install from before**, with a meadow in `bin` and nothing under
//! `toolchains/`, is the default meadow, named from its record. It is copied
//! under `toolchains/` only when another meadow is about to take its place
//! in `bin` and it is to be kept -- by `install` or `default`, not `update`
//! -- so that it stays to go back to. Doing that copy at once would double
//! the space every existing install takes, for a toolchain `update` would
//! replace in any case.
//!
//! **`install` keeps, `update` replaces.** Installing a toolchain leaves the
//! default it replaces installed beside it. Updating a language replaces its
//! default with the newest of its channel and takes the one it replaced
//! away, as an update always has -- unless an Idyll still needs it.
//!
//! **Idyll's `meadow`.** Beside every `idyll` this places is `idyll.meadow`:
//! the path of the `meadow` it is to run, the default one in `bin` when that
//! meets what the Idyll requires (see [`crate::requires`]), and otherwise an
//! installed meadow that does. It is written again whenever the meadows
//! installed, or the default, change.

use crate::lang::{Lang, Support, exe};
use crate::release::{Download, LookupError, Release, Releases, find};
use crate::requires::{self, Candidate, Requires};
use crate::toolchain::{self, Archive, Placed};
use crate::{Channel, NIGHTLY_TAG, Provenance, Record, read_record, write_record};
use std::path::{Path, PathBuf};

/// The directory of every language's toolchains, in `home`.
pub fn toolchains_dir(home: &Path) -> PathBuf {
    home.join("toolchains")
}

/// The directory of `lang`'s toolchains.
pub fn lang_dir(home: &Path, lang: Lang) -> PathBuf {
    toolchains_dir(home).join(lang.name())
}

/// The directory of `lang`'s toolchain `name`.
pub fn toolchain_dir(home: &Path, lang: Lang, name: &str) -> PathBuf {
    lang_dir(home, lang).join(name)
}

/// The file naming `lang`'s default toolchain.
fn default_file(home: &Path, lang: Lang) -> PathBuf {
    lang_dir(home, lang).join("default")
}

/// The file naming the channel `lang` follows. Meadow's is where it always
/// was, `~/.meadow/channel`.
fn channel_file(home: &Path, lang: Lang) -> PathBuf {
    match lang {
        Lang::Meadow => home.join("channel"),
        _ => lang_dir(home, lang).join("channel"),
    }
}

/// The file beside a language's executable naming the `meadow` it runs:
/// `idyll.meadow`. `None` for a language that runs none.
pub fn link_file(lang: Lang) -> Option<String> {
    lang.info()
        .requires
        .map(|_| format!("{}.meadow", lang.name()))
}

/// Name `name` `lang`'s default in its default file.
fn write_default(home: &Path, lang: Lang, name: &str) -> Result<(), String> {
    let file = default_file(home, lang);
    std::fs::write(
        &file,
        format!("{name}\n# Written by meadowup: the toolchain in bin.\n"),
    )
    .map_err(|e| format!("could not write {}: {e}", file.display()))
}

/// The channel `lang` follows: `stable` until `meadowup default` says
/// otherwise.
pub fn channel(home: &Path, lang: Lang) -> Channel {
    std::fs::read_to_string(channel_file(home, lang))
        .ok()
        .and_then(|text| text.lines().next().and_then(|l| Channel::named(l.trim())))
        .unwrap_or(Channel::Stable)
}

/// Have `lang` follow `channel` from now on.
pub fn set_channel(home: &Path, lang: Lang, channel: Channel) -> Result<(), String> {
    let file = channel_file(home, lang);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    }
    std::fs::write(
        &file,
        format!(
            "{}\n# Written by meadowup: the channel `meadowup update` follows.\n",
            channel.name()
        ),
    )
    .map_err(|e| format!("could not record the channel: {e}"))
}

/// A release's name, when it says the day and commit it was built from:
/// `nightly 2026-11-28 84c9bd8`, `stable 0.1.0-alpha 2026-11-30 0adc4ed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dated<'a> {
    /// Its first word: `nightly`, `stable`.
    pub channel: &'a str,
    pub version: Option<&'a str>,
    pub date: &'a str,
    /// Its last word, the commit: what tells one build of a moving tag from
    /// the next.
    pub commit: &'a str,
}

/// `name` read as a [`Dated`] one, if it is one.
pub fn dated(name: &str) -> Option<Dated<'_>> {
    let words: Vec<&str> = name.split_whitespace().collect();
    let (channel, version, date, commit) = match words.as_slice() {
        [c, d, k] => (*c, None, *d, *k),
        [c, v, d, k] => (*c, Some(*v), *d, *k),
        _ => return None,
    };
    let hex = commit.len() >= 7 && commit.chars().all(|c| c.is_ascii_hexdigit());
    (Channel::named(channel).is_some() && requires::is_date(date) && hex).then_some(Dated {
        channel,
        version,
        date,
        commit,
    })
}

/// Whether `name` will do as a toolchain's directory name: what a tag may
/// be, and so nothing that reaches elsewhere; and nothing a file system
/// takes for something else.
///
/// Not hidden (`.`), which is how a directory being laid out or taken away
/// is named; not ending in `.old`, which a meadowup before named one being
/// taken away; not a name Windows keeps for a device (`CON`, `NUL`, `COM0`
/// to `COM9`, `LPT0` to `LPT9`, with or without an extension), nor ending in a `.`, which Windows drops;
/// and not, in any case, since a file system may not tell cases apart, the
/// name of a file kept beside the toolchains or a channel's name.
pub fn valid_name(name: &str) -> bool {
    if !crate::valid_tag(name) || name.starts_with('.') || name.ends_with(['.', ' ']) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".old")
        || ["default", "channel", crate::RECORD, "stable", "nightly"].contains(&lower.as_str())
    {
        return false;
    }
    !crate::windows_device(&lower)
}

/// What the toolchain of the release `tag`, called `release_name`, is
/// named: see the module's documentation.
pub fn toolchain_name(tag: &str, release_name: Option<&str>) -> String {
    if let Some(name) = release_name.filter(|n| dated(n).is_some()) {
        let joined = name.split_whitespace().collect::<Vec<_>>().join("-");
        if valid_name(&joined) {
            return joined;
        }
    }
    match fixed_version(tag) {
        Some(v) => format!("stable-{v}"),
        None => tag.to_string(),
    }
}

/// The version a tag that names one is: `0.4.0` of `v0.4.0`.
fn fixed_version(tag: &str) -> Option<&str> {
    tag.strip_prefix('v')
        .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
}

/// Something said while working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Info(String),
    Warn(String),
    /// How a download is going.
    Download(Download),
}

/// One installed toolchain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub lang: Lang,
    pub name: String,
    /// Where it came from, where that was recorded.
    pub record: Option<Record>,
    /// Its directory under `toolchains/`, or `None` for one that is only in
    /// `bin`: the default meadow of an install from before toolchains side
    /// by side.
    pub dir: Option<PathBuf>,
    /// Whether it is the one in `bin`.
    pub default: bool,
}

impl Build {
    fn dated(&self) -> Option<Dated<'_>> {
        self.record.as_ref()?.name.as_deref().and_then(dated)
    }

    /// Its channel: `None` for a local build.
    pub fn channel(&self) -> Option<Channel> {
        if let Some(d) = self.dated() {
            return Channel::named(d.channel);
        }
        match &self.record.as_ref()?.provenance {
            Provenance::Release(tag) if tag == NIGHTLY_TAG => Some(Channel::Nightly),
            Provenance::Release(tag) if fixed_version(tag).is_some() => Some(Channel::Stable),
            _ => None,
        }
    }

    pub fn version(&self) -> Option<String> {
        if let Some(d) = self.dated() {
            return d.version.map(str::to_string);
        }
        match &self.record.as_ref()?.provenance {
            Provenance::Release(tag) => fixed_version(tag).map(str::to_string),
            Provenance::Local => None,
        }
    }

    /// The day it was built, for one whose release's name says so.
    pub fn date(&self) -> Option<String> {
        self.dated().map(|d| d.date.to_string())
    }

    /// The commit it was built from, for one whose release's name says so.
    pub fn commit(&self) -> Option<String> {
        self.dated().map(|d| d.commit.to_string())
    }

    /// Whether it is only in `bin`.
    pub fn legacy(&self) -> bool {
        self.dir.is_none()
    }

    /// Its executable: in its directory, or for one only in `bin`, there.
    pub fn exe(&self, home: &Path) -> PathBuf {
        match &self.dir {
            Some(dir) => dir.join(self.lang.exe()),
            None => crate::bin_dir(home).join(self.lang.exe()),
        }
    }

    /// Whether it meets `req`.
    pub fn meets(&self, req: &Requires) -> bool {
        let (version, date) = (self.version(), self.date());
        req.met_by(&Candidate {
            lang: self.lang.name(),
            channel: self.channel(),
            version: version.as_deref(),
            date: date.as_deref(),
        })
    }

    /// What it is, as a person reads it: `0.4.0`, `nightly 2026-11-28
    /// 84c9bd8`, `a local build`.
    pub fn describe(&self) -> String {
        match &self.record {
            None => "unrecorded".to_string(),
            Some(r) => match (&r.provenance, &r.name) {
                (Provenance::Local, _) => "a local build".to_string(),
                (Provenance::Release(_), Some(name)) if dated(name).is_some() => name.clone(),
                (Provenance::Release(tag), _) => tag.trim_start_matches('v').to_string(),
            },
        }
    }

    /// Whether it is the build `release` is.
    ///
    /// For a moving tag, by the commit in the release's name rather than
    /// the version, which does not change from one nightly to the next; for
    /// a tag that does not move, by the tag.
    fn is(&self, release: &Release) -> bool {
        let Some(r) = &self.record else {
            return false;
        };
        if r.provenance != Provenance::Release(release.tag.clone()) {
            return false;
        }
        // An older meadowup installed only the file called `meadow`, and
        // recorded the release all the same.
        if self.lang == Lang::Meadow && !r.whole {
            return false;
        }
        match release.name.as_deref().and_then(dated) {
            Some(d) => self.commit().is_some_and(|c| c == d.commit),
            // A release whose name does not say its commit is the same build
            // only for a tag that does not move. One that does -- a nightly,
            // or what was installed by its commit -- is not known to be.
            None => release.tag != NIGHTLY_TAG && self.dated().is_none(),
        }
    }

    /// Whether it is known to be a build of a tag that does not move:
    /// GitHub named its release, and the name says no commit; or, recorded
    /// without a name, it is one of Meadow's version tags, which never move.
    /// A build recorded without its release's name when GitHub would not
    /// say it is otherwise not known to be either.
    fn known_fixed(&self) -> bool {
        let Some(r) = &self.record else {
            return false;
        };
        let Provenance::Release(tag) = &r.provenance else {
            return false;
        };
        if tag == NIGHTLY_TAG {
            return false;
        }
        match &r.name {
            Some(name) => dated(name).is_none(),
            // The tools published in Meadow's releases share its tags.
            None => self.lang.repo() == crate::REPO && fixed_version(tag).is_some(),
        }
    }

    /// The build `release` would be, before it is downloaded: enough to ask
    /// whether it would meet a requirement.
    fn of_release(lang: Lang, release: &Release) -> Build {
        Build {
            lang,
            name: toolchain_name(&release.tag, release.name.as_deref()),
            record: Some(Record {
                provenance: Provenance::Release(release.tag.clone()),
                name: release.name.clone(),
                whole: true,
            }),
            dir: None,
            default: false,
        }
    }
}

/// The default meadow of an install from before toolchains side by side,
/// as a [`Build`]: named from its record, and for a nightly recorded without
/// its release's name, from what `meadow --version` says of its day and
/// commit.
fn legacy(home: &Path, lang: Lang) -> Option<Build> {
    let exe_path = crate::bin_dir(home).join(lang.exe());
    if !exe_path.is_file() {
        return None;
    }
    let mut record = match lang {
        Lang::Meadow => read_record(&crate::provenance_file(home)),
        _ => None,
    };
    if let Some(r) = &mut record
        && r.name.is_none()
        && r.provenance == Provenance::Release(NIGHTLY_TAG.to_string())
    {
        r.name = crate::version_of(&exe_path)
            .as_deref()
            .and_then(nightly_of_version)
            .map(|(date, commit)| format!("nightly {date} {commit}"));
    }
    let name = match &record {
        Some(Record {
            provenance: Provenance::Release(tag),
            name,
            ..
        }) => toolchain_name(tag, name.as_deref()),
        Some(Record {
            provenance: Provenance::Local,
            ..
        }) => "local".to_string(),
        None => "legacy".to_string(),
    };
    // A nightly whose day and commit are not known would be called
    // `nightly`, a channel's name, which no toolchain is.
    let name = if valid_name(&name) {
        name
    } else {
        Some(format!("legacy-{name}"))
            .filter(|n| valid_name(n))
            .unwrap_or_else(|| "legacy".to_string())
    };
    Some(Build {
        lang,
        name,
        record,
        dir: None,
        default: true,
    })
}

/// The day and commit in what a nightly `meadow --version` says: `meadow
/// 0.5.0-nightly (2026-11-28 84c9bd8)`.
fn nightly_of_version(said: &str) -> Option<(String, String)> {
    let inside = said.split_once('(')?.1.split_once(')')?.0;
    let (date, commit) = inside.trim().split_once(' ')?;
    requires::is_date(date).then(|| (date.to_string(), commit.trim().to_string()))
}

/// The name in `lang`'s default file, if it names a toolchain that is there
/// and is the one in `bin`.
///
/// For meadow, the record in `home` must be the toolchain's own: a meadowup
/// from before toolchains side by side, run again, replaces `bin` and
/// writes that record without knowing of the default file, and then what is
/// in `bin` is that install's, not the toolchain the file names.
fn verified_default(home: &Path, lang: Lang) -> Option<String> {
    let text = std::fs::read_to_string(default_file(home, lang)).ok()?;
    let name = text.lines().next()?.trim().to_string();
    if !valid_name(&name) {
        return None;
    }
    let dir = toolchain_dir(home, lang, &name);
    if !dir.join(lang.exe()).is_file() || !crate::bin_dir(home).join(lang.exe()).is_file() {
        return None;
    }
    if lang == Lang::Meadow {
        let here = std::fs::read(crate::provenance_file(home)).ok()?;
        let there = std::fs::read(dir.join(crate::RECORD)).ok()?;
        if here != there {
            return None;
        }
    }
    Some(name)
}

/// Every toolchain of `lang` installed in `home`, by name, the default
/// among them -- one only in `bin` too.
pub fn installed(home: &Path, lang: Lang) -> Vec<Build> {
    // meadowup is the program in `bin`, and has no toolchains.
    if !lang.has_toolchains() {
        return Vec::new();
    }
    let default = verified_default(home, lang);
    let mut builds: Vec<Build> = std::fs::read_dir(lang_dir(home, lang))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let dir = e.path();
            (valid_name(&name) && dir.join(lang.exe()).is_file()).then(|| Build {
                lang,
                default: default.as_deref() == Some(name.as_str()),
                record: read_record(&dir.join(crate::RECORD)),
                name,
                dir: Some(dir),
            })
        })
        .collect();
    if default.is_none()
        && let Some(b) = legacy(home, lang)
    {
        builds.push(b);
    }
    builds.sort_by(|a, b| a.name.cmp(&b.name));
    builds
}

/// `lang`'s default toolchain, if it has one.
pub fn default_build(home: &Path, lang: Lang) -> Option<Build> {
    installed(home, lang).into_iter().find(|b| b.default)
}

/// Every toolchain of every language.
pub fn list(home: &Path) -> Vec<Build> {
    Lang::all().flat_map(|l| installed(home, l)).collect()
}

/// The newest of `builds`: the latest day, then the highest version, and of
/// builds alike in both, the last by name -- whatever order they come in.
fn newest<'a>(builds: impl Iterator<Item = &'a Build>) -> Option<&'a Build> {
    builds.max_by(|a, b| {
        a.date()
            .cmp(&b.date())
            .then_with(|| match (a.version(), b.version()) {
                (Some(x), Some(y)) if x == y => std::cmp::Ordering::Equal,
                (Some(x), Some(y)) if requires::at_least(&x, &y) => std::cmp::Ordering::Greater,
                (Some(_), Some(_)) => std::cmp::Ordering::Less,
                (x, y) => x.cmp(&y),
            })
            .then_with(|| a.name.cmp(&b.name))
    })
}

/// Why a `requires` file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unread {
    said: String,
}

/// What `requires` in `dir` asks: nothing, if there is no such file.
fn requires_in(dir: &Path, lang: Lang) -> Result<Requires, Unread> {
    let Some(name) = lang.info().requires else {
        return Ok(Requires::default());
    };
    let file = dir.join(name);
    let bytes = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Requires::default()),
        Err(e) => {
            return Err(Unread {
                said: format!("could not read {}: {e}", file.display()),
            });
        }
    };
    match requires::decode(&bytes) {
        Ok(text) => Ok(requires::parse(&text)),
        Err(encoding) => Err(Unread {
            said: format!(
                "{} is {encoding} text, and a `{name}` file is to be UTF-8",
                file.display()
            ),
        }),
    }
}

/// What `requires` in `dir` asks, taken as nothing where it cannot be read.
fn requires_or_nothing(dir: &Path, lang: Lang) -> Requires {
    requires_in(dir, lang).unwrap_or_default()
}

/// The `meadow` a toolchain that asks `req` is to run, and whether it meets
/// `req`: the default when it does, and otherwise the newest installed meadow
/// that does, other than `without`.
fn meadow_for(home: &Path, req: &Requires, without: Option<&str>) -> (PathBuf, bool) {
    let in_bin = absolute(&crate::bin_dir(home).join(Lang::Meadow.exe()));
    if !req.asks_of(Lang::Meadow.name()) {
        return (in_bin, true);
    }
    let meadows: Vec<Build> = installed(home, Lang::Meadow)
        .into_iter()
        .filter(|b| Some(b.name.as_str()) != without)
        .collect();
    if meadows.iter().any(|b| b.default && b.meets(req)) {
        return (in_bin, true);
    }
    match newest(
        meadows
            .iter()
            .filter(|b| !b.default && !b.legacy() && b.meets(req)),
    ) {
        Some(b) => (absolute(&b.exe(home)), true),
        None => (in_bin, false),
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// What a link file says: the `meadow`'s path, then a comment.
fn link_text(meadow: &Path) -> String {
    format!(
        "{}\n# Written by meadowup: the meadow this runs. \
         IDYLL_MEADOW, where it is set, comes first.\n",
        meadow.display()
    )
}

/// The `meadow` the link file in `dir` names.
pub fn linked_meadow(dir: &Path, lang: Lang) -> Option<PathBuf> {
    let file = dir.join(link_file(lang)?);
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().next().map(|l| PathBuf::from(l.trim()))
}

/// What a language's toolchain is to be installed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Become {
    /// The default: what the person asked for.
    Default,
    /// The default only if there is none: a meadow installed for an Idyll,
    /// which must not take the place of the one a person chose.
    DefaultIfNone,
}

/// What to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub lang: Lang,
    /// A channel, `stable` or `nightly`, or a version or tag. `None` is the
    /// channel the language follows.
    pub wanted: Option<String>,
    /// Take the binaries from this directory instead of fetching a release.
    pub from: Option<PathBuf>,
    /// Install again even when it is already here.
    pub force: bool,
    /// Replace the default rather than keep it beside the new one.
    pub updating: bool,
}

impl Request {
    pub fn new(lang: Lang) -> Request {
        Request {
            lang,
            wanted: None,
            from: None,
            force: false,
            updating: false,
        }
    }
}

/// A release to install, and why GitHub would not say what it is, where it
/// would not: then it is known by its tag alone.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Resolved {
    release: Release,
    doubt: Option<String>,
}

impl From<Release> for Resolved {
    fn from(release: Release) -> Resolved {
        Resolved {
            release,
            doubt: None,
        }
    }
}

/// What an install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The toolchain asked for, as it is now.
    pub build: Build,
    /// Whether anything was downloaded or put in place; `false` when it was
    /// all here already.
    pub changed: bool,
    /// Whether a release's meadowup was put in `bin`: this one's, or that of
    /// a meadow installed with it (in `also`).
    pub meadowup: bool,
    /// Other toolchains installed for it: the meadow an Idyll needs.
    pub also: Vec<Build>,
    /// Toolchains taken away: what an update replaced.
    pub removed: Vec<String>,
    /// What is to be said after the summary.
    pub notes: Vec<String>,
    /// Whether all that changed is that the default, which `bin` did not
    /// hold, was put there: what a remove that stopped part way left.
    pub repaired: bool,
}

/// The first meadowup that keeps toolchains side by side. One older than
/// this, put in `bin`, would not know of anything installed now.
pub const FIRST_WITH_TOOLCHAINS: &str = "0.5.0";

/// What the meadowup `file` says of its version, `meadowup <version>`, run
/// as it would be from `bin` -- copied under that name, for on Windows a
/// program runs by the name it has -- or why it would not say so.
fn meadowup_said(home: &Path, file: &Path) -> Result<String, String> {
    // In the home's scratch, where downloads go, not the system's temporary
    // directory, which may forbid running what is in it: a `/tmp` mounted
    // `noexec`, `%TEMP%` under AppLocker.
    let dir = crate::scratch_in(home, "meadowup-check")?;
    let copy = dir.join(crate::up_name());
    std::fs::copy(file, &copy).map_err(|e| format!("could not copy it to run it: {e}"))?;
    toolchain::make_runnable(&copy);
    match crate::version_of(&copy) {
        Some(said) if said.starts_with("meadowup ") && said.lines().count() == 1 => Ok(said),
        Some(said) => Err(format!(
            "it says `{}` of its version",
            crate::ui::printable(&said)
                .chars()
                .take(60)
                .collect::<String>()
        )),
        None => Err("it would not run, or say its version".to_string()),
    }
}

/// Whether `a` and `b` are the same, byte for byte.
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) if x.len() == y.len() => {
            matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
        }
        _ => false,
    }
}

/// What became of one tool of a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Installed, or found installed already.
    Installed(Outcome),
    /// In its language's archive -- meadowup -- and what became of it.
    WithLanguage(Came),
    /// Passed over, and why: not published yet, or not built here.
    Skipped(String),
    /// It failed, and why.
    Failed(String),
}

/// What became of a tool that comes in its language's archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Came {
    /// Put in `bin` with the language.
    Placed,
    /// The language was installed already, and nothing was put in place.
    Unchanged,
    /// The language was put in place, but not the archive's copy of this:
    /// it was older than the one running, or there was none.
    NotPlaced,
}

/// What [`Manager::install_bundle`] did, tool by tool, in the bundle's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundled {
    pub steps: Vec<(Lang, Step)>,
}

impl Bundled {
    /// The tools that failed.
    pub fn failed(&self) -> Vec<Lang> {
        self.steps
            .iter()
            .filter(|(_, s)| matches!(s, Step::Failed(_)))
            .map(|(l, _)| *l)
            .collect()
    }
}

/// What [`Manager::install_meadowup`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdate {
    /// What the meadowup in `bin` said of its version before, and after.
    pub before: Option<String>,
    pub after: Option<String>,
    /// The release it came from.
    pub tag: String,
    /// Whether one was put in place.
    pub changed: bool,
}

impl SelfUpdate {
    /// What it did, in a line: `meadowup updated - meadowup 0.5.0 (from
    /// 0.4.0)`.
    pub fn said(&self) -> String {
        let now = self
            .after
            .clone()
            .unwrap_or_else(|| format!("meadowup of {}", self.tag));
        match (&self.before, self.changed) {
            (_, false) => format!("meadowup unchanged - {now}"),
            (Some(b), true) if Some(b) != self.after.as_ref() => {
                format!("meadowup updated - {now} (from {})", number(b))
            }
            (Some(_), true) => format!("meadowup reinstalled - {now}"),
            (None, true) => format!("meadowup installed - {now}"),
        }
    }
}

/// The operations on a `home`'s toolchains: what the command line runs, and
/// what anything else that manages them would.
pub struct Manager<'a> {
    pub home: PathBuf,
    /// The target whose builds are installed.
    pub target: String,
    pub releases: &'a dyn Releases,
    say: &'a mut dyn FnMut(Note),
}

impl<'a> Manager<'a> {
    pub fn new(
        home: PathBuf,
        target: &str,
        releases: &'a dyn Releases,
        say: &'a mut dyn FnMut(Note),
    ) -> Manager<'a> {
        Manager {
            home,
            target: target.to_string(),
            releases,
            say,
        }
    }

    fn info(&mut self, msg: impl Into<String>) {
        (self.say)(Note::Info(msg.into()));
    }

    fn warn(&mut self, msg: impl Into<String>) {
        (self.say)(Note::Warn(msg.into()));
    }

    fn bin(&self) -> PathBuf {
        crate::bin_dir(&self.home)
    }

    /// Install what `req` asks for.
    pub fn install(&mut self, req: &Request) -> Result<Outcome, String> {
        if !req.lang.has_toolchains() {
            return Err(format!(
                "{} has no toolchains: `meadowup install {}` replaces the one in bin",
                req.lang.name(),
                req.lang.name()
            ));
        }
        if let Some(dir) = &req.from {
            return self.install_local(req, dir);
        }
        if let Some(e) = req.lang.unsupported(&self.target) {
            return Err(e);
        }
        self.tidy();
        // What an interrupted download left; this run holds the lock.
        crate::sweep_scratch(&self.home);
        let asked = req.wanted.as_deref();
        let asked_channel = asked.and_then(Channel::named);
        let channel = asked_channel.unwrap_or_else(|| channel(&self.home, req.lang));
        let resolved = self.resolve(req.lang, asked, channel)?;
        self.install_release(
            req.lang,
            &resolved,
            req.force,
            Become::Default,
            req.updating,
            asked_channel,
        )
    }

    /// Install the bundle, [`crate::lang::bundle`]: each language at
    /// `wanted` -- a channel, or for Meadow a version too -- and after it
    /// the tools of its release, from that same release, so that a tool is
    /// always of the build its language is. A language's `requires` is
    /// what keeps the languages agreed: an Idyll that the meadow installed
    /// will not do for brings one that will, beside it.
    ///
    /// A tool its release does not hold -- one no release publishes yet --
    /// is passed over and said to be, and so is a language not built for
    /// this machine, with its tools. A language that fails is said, and the
    /// rest still installed; only Meadow failing stops the bundle.
    pub fn install_bundle(&mut self, wanted: Option<&str>, force: bool) -> Result<Bundled, String> {
        self.tidy();
        crate::sweep_scratch(&self.home);
        let asked_channel = wanted.and_then(Channel::named);
        let mut steps = Vec::new();
        let bundle = crate::lang::bundle();
        for lang in bundle.iter().copied().filter(|l| l.info().with.is_none()) {
            let tools: Vec<Lang> = bundle
                .iter()
                .copied()
                .filter(|t| t.info().with == Some(lang))
                .collect();
            if let Some(why) = lang.unsupported(&self.target) {
                self.info(format!("passing over {}: {why}", lang.name()));
                for t in std::iter::once(lang).chain(tools.iter().copied()) {
                    steps.push((t, Step::Skipped(why.clone())));
                }
                continue;
            }
            // A version is Meadow's: the other languages number theirs apart,
            // and take the channel it is of.
            let own = match asked_channel {
                Some(c) => Some(c.name()),
                None if lang == Lang::Meadow => wanted,
                None => None,
            };
            let ch = asked_channel.unwrap_or_else(|| channel(&self.home, lang));
            let installed = self.resolve(lang, own, ch).and_then(|resolved| {
                self.install_release(
                    lang,
                    &resolved,
                    force,
                    Become::Default,
                    false,
                    asked_channel,
                )
                .map(|out| (resolved, out))
            });
            let (resolved, out) = match installed {
                Ok(done) => done,
                Err(e) if lang == Lang::Meadow => return Err(e),
                Err(e) => {
                    self.warn(format!("could not install {}: {e}", lang.name()));
                    let why = format!("{} was not installed", lang.name());
                    steps.push((lang, Step::Failed(e)));
                    for t in &tools {
                        steps.push((*t, Step::Skipped(why.clone())));
                    }
                    continue;
                }
            };
            let came = match (out.changed, out.meadowup) {
                (false, _) => Came::Unchanged,
                (true, true) => Came::Placed,
                (true, false) => Came::NotPlaced,
            };
            steps.push((lang, Step::Installed(out)));
            for tool in tools {
                if !tool.has_toolchains() {
                    // meadowup is in the language's archive, and was put in
                    // `bin` with it where it is not older than this one.
                    steps.push((tool, Step::WithLanguage(came)));
                    continue;
                }
                let asset = tool.asset(&self.target);
                if tool.unsupported(&self.target).is_some() || !resolved.release.may_have(&asset) {
                    let why = self.no_build(tool, &resolved.release, &asset);
                    self.info(format!("passing over {}: {why}", tool.name()));
                    steps.push((tool, Step::Skipped(why)));
                    continue;
                }
                match self.install_release(
                    tool,
                    &resolved,
                    force,
                    Become::Default,
                    false,
                    asked_channel,
                ) {
                    Ok(out) => steps.push((tool, Step::Installed(out))),
                    // GitHub would not say what the release holds, and a
                    // tool no release publishes yet was not in it: not
                    // published, rather than failed.
                    Err(e)
                        if resolved.release.assets.is_none()
                            && let Some(not_yet) = tool.not_yet() =>
                    {
                        let why = format!("{not_yet} (asked for, it was not there: {e})");
                        self.info(format!("passing over {}: {why}", tool.name()));
                        steps.push((tool, Step::Skipped(why)));
                    }
                    Err(e) => {
                        self.warn(format!("could not install {}: {e}", tool.name()));
                        steps.push((tool, Step::Failed(e)));
                    }
                }
            }
        }
        Ok(Bundled { steps })
    }

    /// Put the meadowup of the release `wanted` -- a channel, a version or a
    /// tag; with nothing, the newest of the channel Meadow follows -- in
    /// `bin`, in place of the one there.
    ///
    /// What is downloaded is put in place only if it runs and says it is a
    /// meadowup: a download cut short, built for another machine, or an
    /// error page in its place would leave no meadowup to put it right with.
    /// It is the one there already when it is the same, byte for byte --
    /// every nightly of a version says the same version.
    ///
    /// The newest of a channel that is older than this meadowup is kept
    /// out, as an install of Meadow keeps it out, for it would not know of
    /// what this one installed. One asked for by its version is put in place
    /// with a warning -- that is how meadowup is pinned -- unless it is from
    /// before toolchains side by side ([`FIRST_WITH_TOOLCHAINS`]), which
    /// would not know of anything installed now: that only with `force`.
    pub fn install_meadowup(
        &mut self,
        wanted: Option<&str>,
        force: bool,
    ) -> Result<SelfUpdate, String> {
        let me = Lang::Meadowup;
        if let Some(e) = me.unsupported(&self.target) {
            return Err(e);
        }
        crate::sweep_scratch(&self.home);
        let asked_channel = wanted.and_then(Channel::named);
        let ch = asked_channel.unwrap_or_else(|| channel(&self.home, Lang::Meadow));
        let resolved = self.resolve(me, wanted, ch)?;
        let release = &resolved.release;
        let asset = me.asset(&self.target);
        if !release.may_have(&asset) {
            return Err(self.no_build(me, release, &asset));
        }
        let dest = self.bin().join(crate::up_name());
        let before = crate::version_of(&dest);
        self.info(format!(
            "downloading meadowup for {}",
            crate::ui::bold(&self.target)
        ));
        let say = &mut self.say;
        let (_scratch, file) =
            self.releases
                .download(me.repo(), &release.tag, &asset, &mut |d| {
                    say(Note::Download(d))
                })?;
        let said = meadowup_said(&self.home, &file).map_err(|why| {
            format!(
                "{asset} of the {} release is not a meadowup that runs here ({why}), so it \
                 was not put in place, and the meadowup in bin is as it was",
                release.tag
            )
        })?;
        let theirs = Some(said.clone());
        let ours = env!("CARGO_PKG_VERSION");
        let unchanged = |b: &Option<String>| SelfUpdate {
            before: b.clone(),
            after: b.clone(),
            tag: release.tag.clone(),
            changed: false,
        };
        if !force && same_file(&file, &dest) {
            return Ok(unchanged(&before));
        }
        let number = number(&said);
        if !requires::at_least(number, ours) {
            if wanted.is_none() || asked_channel.is_some() {
                self.info(format!(
                    "kept meadowup {ours}: the release's, {number}, is older"
                ));
                return Ok(unchanged(&before));
            }
            if !requires::at_least(number, FIRST_WITH_TOOLCHAINS) {
                if !force {
                    return Err(format!(
                        "meadowup {number} is from before toolchains side by side \
                         ({FIRST_WITH_TOOLCHAINS}), and would not know of what is installed \
                         now; `--force` puts it in bin all the same"
                    ));
                }
                self.warn(format!(
                    "meadowup {number} is from before toolchains side by side, and will not \
                     know of what is installed now"
                ));
            } else {
                self.warn(format!(
                    "meadowup {number} is older than this one, {ours}, and may not know of \
                     everything this one installed"
                ));
            }
        }
        let bin = self.bin();
        std::fs::create_dir_all(&bin)
            .map_err(|e| format!("could not make {}: {e}", bin.display()))?;
        let len = toolchain::place(&file, &dest)?;
        self.info(format!(
            "installed component '{}' ({})",
            crate::ui::bold("meadowup"),
            crate::ui::size(len)
        ));
        if let Err(e) = crate::uninstall::mark(&self.home) {
            self.warn(format!(
                "could not mark {} as meadow's ({e}): `meadowup uninstall` may not take it away",
                self.home.display()
            ));
        }
        Ok(SelfUpdate {
            before,
            after: theirs,
            tag: release.tag.clone(),
            changed: true,
        })
    }

    /// Remove what was moved aside to be removed, and could not be then,
    /// where it can be now (see [`toolchain::sweep`]); and give a toolchain
    /// an earlier meadowup named as no toolchain is now named a name it can
    /// have.
    fn tidy(&mut self) {
        // `bin/lib.old` only when it is a toolchain's library: in a home
        // shared with other programs, one of theirs may be called that.
        let bin = self.bin();
        toolchain::sweep(&bin, |n| {
            n == "lib.old" && crate::uninstall::is_toolchain_lib(&bin.join(n))
        });
        for lang in Lang::all() {
            toolchain::sweep(&lang_dir(&self.home, lang), |n| {
                n.strip_suffix(".old").is_some_and(valid_name)
            });
            self.rename_unnamed(lang);
        }
    }

    /// A meadowup before this one named a nightly whose release's name did
    /// not say its day and commit `nightly`, a channel's name, which
    /// [`valid_name`] now refuses: such a toolchain would be neither listed
    /// nor removed. It is renamed for what its record says it is, or
    /// `legacy-nightly`, and the default file with it.
    fn rename_unnamed(&mut self, lang: Lang) {
        let dir = lang_dir(&self.home, lang);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for e in entries.flatten() {
            let Some(old) = e.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let real_dir = e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink());
            if !real_dir
                || !["nightly", "stable"]
                    .iter()
                    .any(|c| old.eq_ignore_ascii_case(c))
                || !e.path().join(lang.exe()).is_file()
            {
                continue;
            }
            let named = match read_record(&e.path().join(crate::RECORD)) {
                Some(Record {
                    provenance: Provenance::Release(tag),
                    name,
                    ..
                }) => toolchain_name(&tag, name.as_deref()),
                _ => String::new(),
            };
            let new = if valid_name(&named) {
                named
            } else {
                format!("legacy-{}", old.to_ascii_lowercase())
            };
            let dest = dir.join(&new);
            if dest.exists() {
                self.warn(format!(
                    "{} toolchain `{old}` cannot be renamed {new}, as there is one of that \
                     name already: remove one of them with `meadowup remove {} <name>`",
                    lang.name(),
                    lang.name()
                ));
                continue;
            }
            if let Err(e) = std::fs::rename(e.path(), &dest) {
                self.warn(format!(
                    "could not rename {} toolchain `{old}` {new}: {e}",
                    lang.name()
                ));
                continue;
            }
            let file = default_file(&self.home, lang);
            let was_default = std::fs::read_to_string(&file)
                .is_ok_and(|t| t.lines().next().map(str::trim) == Some(old.as_str()));
            if was_default {
                let _ = std::fs::write(
                    &file,
                    format!("{new}\n# Written by meadowup: the toolchain in bin.\n"),
                );
            }
            self.info(format!(
                "renamed {} toolchain `{old}` {new}, as a channel's name is no toolchain's",
                lang.name()
            ));
        }
    }

    /// The release `asked` names, or the newest of `channel`.
    fn resolve(
        &mut self,
        lang: Lang,
        asked: Option<&str>,
        channel: Channel,
    ) -> Result<Resolved, String> {
        let repo = lang.repo();
        match asked {
            Some(t) if Channel::named(t).is_none() => {
                let tag = crate::tag_for(t);
                if !crate::valid_tag(&tag) {
                    return Err(format!("`{t}` is not a release tag"));
                }
                // The tag is all a fixed release needs, and its files can be
                // downloaded when GitHub's API will not answer -- its rate
                // limit is the API's. But its name, where GitHub says it, is
                // what a moving one is told apart by, so why it would not
                // answer is kept.
                match self.releases.lookup(repo, Some(&tag)) {
                    Ok(release) => Ok(Resolved {
                        release,
                        doubt: None,
                    }),
                    Err(LookupError::Missing(e)) => Err(e),
                    // Stopped by the person who asked: not a reason to go on
                    // without what GitHub would have said.
                    Err(e @ LookupError::Stopped) => Err(e.to_string()),
                    Err(LookupError::Failed(e)) => Ok(Resolved {
                        release: Release::tagged(&tag),
                        doubt: Some(e),
                    }),
                }
            }
            _ if channel == Channel::Nightly => {
                self.info("checking for the latest nightly");
                let r = self.releases.lookup(repo, Some(NIGHTLY_TAG))?;
                let Some(name) = r.name.clone() else {
                    return Err(format!("GitHub named no nightly release of {repo}"));
                };
                if dated(&name).is_none() {
                    return Err(format!(
                        "{repo}'s nightly release is called `{name}`, which does not say the \
                         day and commit it was built from, so it cannot be told from the next"
                    ));
                }
                self.info(format!("latest nightly is {}", crate::ui::bold(&name)));
                Ok(r.into())
            }
            _ => {
                self.info("checking for the latest release");
                let r = self.releases.lookup(repo, None)?;
                let said = match r.name.as_deref() {
                    Some(n) if dated(n).is_some() => n.to_string(),
                    _ => r.tag.clone(),
                };
                self.info(format!("latest release is {}", crate::ui::bold(said)));
                Ok(r.into())
            }
        }
    }

    /// Install the release `resolved` of `lang`, unless it is here already.
    fn install_release(
        &mut self,
        lang: Lang,
        resolved: &Resolved,
        force: bool,
        role: Become,
        updating: bool,
        follow: Option<Channel>,
    ) -> Result<Outcome, String> {
        let release = &resolved.release;
        let builds = installed(&self.home, lang);
        let had_default = builds.iter().any(|b| b.default);
        let wanted = Build::of_release(lang, release).describe();

        // A build of this tag that may be of a tag that moves, when GitHub
        // would not say which commit the tag is at now: whether it has moved
        // is not known, and neither "unchanged" nor installing it over again
        // is right.
        if !force
            && let Some(doubt) = &resolved.doubt
            && let Some(have) = builds.iter().find(|b| {
                !b.known_fixed()
                    && b.record
                        .as_ref()
                        .is_some_and(|r| r.provenance == Provenance::Release(release.tag.clone()))
            })
        {
            return Err(format!(
                "could not tell whether the {} release of {} has moved since {} {} was \
                 installed: {doubt}",
                release.tag,
                lang.name(),
                lang.name(),
                have.name
            ));
        }

        if !force && let Some(have) = builds.iter().find(|b| b.is(release)).cloned() {
            let mut outcome = Outcome {
                build: have.clone(),
                changed: false,
                meadowup: false,
                also: Vec::new(),
                removed: Vec::new(),
                notes: Vec::new(),
                repaired: false,
            };
            // The default named, whose copy is not the one in `bin`: a remove
            // that stopped part way left it so, and it is put there now.
            let stale = have.default && !in_bin(&self.home, &have);
            if stale {
                self.make_default(lang, &have.name, false)
                    .map_err(|e| not_put_in_bin(lang, None, &have.name, &e))?;
                self.info(put_in_bin(lang, &have.name));
                outcome.changed = true;
                outcome.repaired = true;
            } else if !have.default && (role == Become::Default || !had_default) {
                self.make_default(lang, &have.name, !updating)?;
                if let Some(c) = follow.or(have.channel()) {
                    set_channel(&self.home, lang, c)?;
                }
                self.info(format!(
                    "{} {} is installed already, and is the default now",
                    lang.name(),
                    have.name
                ));
                outcome.build.default = true;
                outcome.changed = true;
            }
            if let Some(c) = follow
                && have.default
            {
                set_channel(&self.home, lang, c)?;
            }
            return Ok(outcome);
        }

        // A build from source shares its version with the release it
        // followed, so "unchanged" alone would hide which is here.
        if !force
            && lang == Lang::Meadow
            && role == Become::Default
            && release.name.as_deref().and_then(dated).is_none()
            && let Some(local) = builds.iter().find(|b| {
                b.default
                    && b.record
                        .as_ref()
                        .is_some_and(|r| r.provenance == Provenance::Local)
            })
            && crate::recorded_whole(&self.home)
            && crate::version_of(&local.exe(&self.home))
                .is_some_and(|v| number(&v) == release.tag.trim_start_matches('v'))
        {
            return Ok(Outcome {
                build: local.clone(),
                changed: false,
                meadowup: false,
                also: Vec::new(),
                removed: Vec::new(),
                notes: vec![format!(
                    "this is a local build, not the {} release; \
                     `meadowup update --force` replaces it with the release",
                    release.tag
                )],
                repaired: false,
            });
        }

        let asset = lang.asset(&self.target);
        if !release.may_have(&asset) {
            return Err(self.no_build(lang, release, &asset));
        }
        let to_default = role == Become::Default || !had_default;
        let before = crate::version_of(&self.bin().join(lang.exe()));
        match (&before, to_default) {
            (Some(have), true) => self.info(format!(
                "{} {} {} -> {}",
                if updating { "updating" } else { "replacing" },
                lang.name(),
                number(have),
                crate::ui::bold(&wanted)
            )),
            (_, true) => self.info(format!(
                "installing {} {}",
                lang.name(),
                crate::ui::bold(&wanted)
            )),
            (_, false) => self.info(format!(
                "installing {} {} beside the default one",
                lang.name(),
                crate::ui::bold(&wanted)
            )),
        }
        self.info(format!(
            "downloading {} for {}",
            if lang == Lang::Meadow {
                "toolchain".to_string()
            } else {
                lang.name().to_string()
            },
            crate::ui::bold(&self.target)
        ));
        let say = &mut self.say;
        let unpacked = self
            .releases
            .fetch(lang.repo(), &release.tag, &asset, &mut |d| {
                say(Note::Download(d))
            })
            .map_err(|e| match &resolved.doubt {
                Some(doubt) => format!(
                    "{e}\nGitHub would not say what the {} release is, either: {doubt}",
                    release.tag
                ),
                None => e,
            })?;
        let record = Record {
            provenance: Provenance::Release(release.tag.clone()),
            name: release.name.clone(),
            whole: lang == Lang::Meadow,
        };
        let name = toolchain_name(&release.tag, release.name.as_deref());
        let follow = follow.or_else(|| {
            (!had_default)
                .then(|| Build::of_release(lang, release).channel())
                .flatten()
        });
        self.put(lang, &unpacked, &name, record, to_default, updating, follow)
    }

    /// The error for a release with no build for this target.
    fn no_build(&self, lang: Lang, release: &Release, asset: &str) -> String {
        let which = match release.name.as_deref() {
            Some(n) => format!("{} ({n})", release.tag),
            None => release.tag.clone(),
        };
        // A tool no release publishes yet is said to be that, rather than
        // missing from this one release.
        if let Some(not_yet) = lang.not_yet() {
            return format!("{not_yet} (the {which} release holds no {asset})");
        }
        let mut said = format!(
            "the {} release {which} has no build for {}: it holds no {asset}",
            lang.name(),
            self.target
        );
        if lang.support(&self.target) == Support::Experimental {
            said.push_str(&format!(
                ". {}'s builds for {} are experimental, and a release may be \
                 published without one; a later one may have it",
                lang.name(),
                self.target
            ));
        }
        said
    }

    /// Install binaries handed over in `dir`: built from source, or unpacked
    /// by hand. Always installed, and always the default: what was just
    /// built is not any release, and was built to be used.
    fn install_local(&mut self, req: &Request, dir: &Path) -> Result<Outcome, String> {
        if !dir.is_dir() {
            return Err(format!("{} is not a directory", dir.display()));
        }
        self.info(format!("installing from {}", dir.display()));
        let record = Record {
            provenance: Provenance::Local,
            name: None,
            whole: req.lang == Lang::Meadow,
        };
        self.put(req.lang, dir, "local", record, true, req.updating, None)
    }

    /// Lay out what is unpacked in `unpacked` as the toolchain `name`, with
    /// the meadow it needs; then make it the default if `to_default`, and
    /// following `follow` if that is given.
    #[allow(clippy::too_many_arguments)]
    fn put(
        &mut self,
        lang: Lang,
        unpacked: &Path,
        name: &str,
        record: Record,
        to_default: bool,
        updating: bool,
        follow: Option<Channel>,
    ) -> Result<Outcome, String> {
        if !valid_name(name) {
            return Err(format!("`{name}` will not do as a toolchain's name"));
        }
        let previous = default_build(&self.home, lang);
        let dir = lang_dir(&self.home, lang);
        // Laid out beside where it goes, then moved there whole: a failed
        // install leaves no half a toolchain under its name.
        let staging = dir.join(format!(".{name}.new"));
        toolchain::remove_dir(&staging)?;
        let staged = self.stage(lang, unpacked, &staging, &record);
        let also = match staged {
            Ok(req) => self.ensure_meadow(lang, name, &req),
            Err(e) => Err(e),
        };
        let (also, also_meadowup) = match also {
            Ok(also) => also,
            Err(e) => {
                let _ = toolchain::remove_dir(&staging);
                return Err(e);
            }
        };
        let dest = toolchain_dir(&self.home, lang, name);
        let moved = toolchain::remove_dir(&dest).and_then(|_| {
            std::fs::rename(&staging, &dest)
                .map_err(|e| format!("could not move {} into place: {e}", dest.display()))
        });
        if let Err(e) = moved {
            let _ = toolchain::remove_dir(&staging);
            return Err(e);
        }
        // From now on the home is meadow's: `uninstall` takes away only
        // what is in a home so marked (see `crate::uninstall`).
        if let Err(e) = crate::uninstall::mark(&self.home) {
            self.warn(format!(
                "could not mark {} as meadow's ({e}): `meadowup uninstall` may not take it away",
                self.home.display()
            ));
        }

        let mut outcome = Outcome {
            build: Build {
                lang,
                name: name.to_string(),
                record: Some(record),
                dir: Some(dest.clone()),
                default: false,
            },
            changed: true,
            meadowup: also_meadowup,
            also,
            removed: Vec::new(),
            notes: Vec::new(),
            repaired: false,
        };
        // An update takes the default it replaces away -- but not a meadow
        // an installed toolchain still needs. One that is only in `bin` is
        // kept by copying it under `toolchains/` before `bin` is replaced;
        // one already there, by leaving it.
        let replaced = previous.filter(|p| updating && to_default && p.name != name);
        let needed = replaced
            .as_ref()
            .map(|p| self.needed_by(p))
            .unwrap_or_default();
        if let Some(prev) = &replaced
            && !needed.is_empty()
        {
            self.info(format!(
                "kept {} {}: {} still needs it",
                lang.name(),
                prev.name,
                needed.join(" and ")
            ));
        }
        if to_default {
            self.make_default(lang, name, !updating || !needed.is_empty())?;
            outcome.build.default = true;
            if let Some(c) = follow {
                set_channel(&self.home, lang, c)?;
            }
            if lang == Lang::Meadow {
                outcome.meadowup |= self.place_meadowup(unpacked)?;
            }
        } else {
            self.relink();
        }
        if let Some(prev) = replaced
            && let Some(prev_dir) = &prev.dir
            && needed.is_empty()
        {
            // The new default is in place by now, so a replaced one that
            // cannot be taken away is said, not an error.
            match toolchain::remove_dir(prev_dir) {
                Ok(left) => {
                    if let Some(left) = left {
                        self.warn(busy(lang, &prev.name, &left));
                    }
                    outcome.removed.push(prev.name.clone());
                    // The links were written with it still there.
                    self.write_links(false);
                }
                Err(e) => self.warn(format!(
                    "{} {} is replaced, but could not be removed: {e}",
                    lang.name(),
                    prev.name
                )),
            }
        }
        Ok(outcome)
    }

    /// Lay out `lang`'s toolchain from `unpacked` in `staging`, with its
    /// record, answering what it requires.
    fn stage(
        &mut self,
        lang: Lang,
        unpacked: &Path,
        staging: &Path,
        record: &Record,
    ) -> Result<Requires, String> {
        let placed = lay_out(lang, unpacked, staging)?;
        for (component, len) in placed {
            self.info(format!(
                "installed component '{}' ({})",
                crate::ui::bold(component),
                crate::ui::size(len)
            ));
        }
        write_record(&staging.join(crate::RECORD), record)
            .map_err(|e| format!("could not record what was installed: {e}"))?;
        let Some(file) = lang.info().requires else {
            return Ok(Requires::default());
        };
        if !staging.join(file).is_file() {
            self.warn(format!(
                "this {} has no `{file}` file, so it is taken to need nothing of meadow",
                lang.name()
            ));
        }
        // What it needs of meadow is read, or it is not installed: taken to
        // need nothing, it would be run with whatever meadow is the default.
        let req = requires_in(staging, lang).map_err(|Unread { said }| {
            format!(
                "{said}: this {} is not installed, as what it needs of meadow cannot be read",
                lang.name()
            )
        })?;
        if req.any.is_empty() && !req.ignored.is_empty() {
            return Err(format!(
                "not one line of this {}'s `{file}` is understood by this meadowup ({}), so \
                 what it needs of meadow is not known, and it is not installed: a newer \
                 meadowup (`meadowup update`) may read it",
                lang.name(),
                req.ignored
                    .iter()
                    .map(|l| format!("`{l}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        for line in &req.ignored {
            self.warn(format!(
                "`{line}` in its `{file}` is not understood by this meadowup, and is passed over"
            ));
        }
        Ok(req)
    }

    /// Have a meadow that meets `req` installed, for `lang`'s toolchain
    /// `name`: one that is already, or the newest of meadow's channel if
    /// that meets it, or else the newest nightly. Answers what was
    /// installed, and whether a release's meadowup was put in `bin` with it.
    fn ensure_meadow(
        &mut self,
        lang: Lang,
        name: &str,
        req: &Requires,
    ) -> Result<(Vec<Build>, bool), String> {
        let meadow = Lang::Meadow.name();
        if !req.asks_of(meadow)
            || installed(&self.home, Lang::Meadow)
                .iter()
                .any(|b| b.meets(req))
        {
            return Ok((Vec::new(), false));
        }
        let wanted = req.describe(meadow);
        self.info(format!(
            "{} {name} needs {wanted}, and no meadow installed is one",
            lang.name()
        ));
        let first = channel(&self.home, Lang::Meadow);
        let mut looked = Vec::new();
        for ch in [first, Channel::Nightly] {
            if looked.iter().any(|(c, _)| *c == ch) {
                continue;
            }
            // A channel that cannot be looked up is passed over for the
            // next, and said in the error if none will do.
            let release = match self.resolve(Lang::Meadow, Some(ch.name()), ch) {
                Ok(r) => r,
                Err(e) => {
                    looked.push((ch, format!("not known ({e})")));
                    continue;
                }
            };
            let would = Build::of_release(Lang::Meadow, &release.release);
            if would.meets(req) {
                let had_default = default_build(&self.home, Lang::Meadow);
                let out = self.install_release(
                    Lang::Meadow,
                    &release,
                    false,
                    Become::DefaultIfNone,
                    false,
                    Some(ch),
                )?;
                match &had_default {
                    Some(d) => self.info(format!(
                        "meadow {} is installed for {} beside your default meadow, {}, \
                         which stays the default",
                        out.build.name,
                        lang.name(),
                        d.name
                    )),
                    None => self.info(format!(
                        "meadow {} is installed for {}, and as there was no meadow, \
                         it is the default",
                        out.build.name,
                        lang.name()
                    )),
                }
                return Ok((vec![out.build], out.meadowup));
            }
            looked.push((ch, would.describe()));
        }
        let saw: Vec<String> = looked
            .iter()
            .map(|(c, d)| format!("the newest {} meadow is {d}", c.name()))
            .collect();
        Err(format!(
            "{} {name} needs {wanted}, and no meadow release is one ({}), \
             so nothing was installed",
            lang.name(),
            saw.join("; ")
        ))
    }

    /// Make `lang`'s toolchain `name` the default: copied into `bin`. With
    /// `keep`, a default only in `bin` is first copied under `toolchains/`,
    /// so that it is still there to go back to. The link files are written
    /// again, as the meadow in `bin` is what they name where it will do.
    fn make_default(&mut self, lang: Lang, name: &str, keep: bool) -> Result<(), String> {
        let dir = toolchain_dir(&self.home, lang, name);
        if keep
            && let Some(old) = default_build(&self.home, lang)
            && old.legacy()
            && old.name != name
        {
            self.adopt(&old)?;
        }
        to_bin(lang, &dir, &self.bin())?;
        write_default(&self.home, lang, name)?;
        if lang == Lang::Meadow {
            std::fs::copy(dir.join(crate::RECORD), crate::provenance_file(&self.home))
                .map_err(|e| format!("could not record what was installed: {e}"))?;
        }
        self.relink();
        Ok(())
    }

    /// Copy a default that is only in `bin` under `toolchains/`.
    fn adopt(&mut self, old: &Build) -> Result<(), String> {
        let dest = toolchain_dir(&self.home, old.lang, &old.name);
        if dest.exists() || !valid_name(&old.name) {
            return Ok(());
        }
        let staging = lang_dir(&self.home, old.lang).join(format!(".{}.new", old.name));
        toolchain::remove_dir(&staging)?;
        let bin = self.bin();
        let done = match old.lang {
            Lang::Meadow => Archive::installed(&bin)
                .ok_or_else(|| "bin holds no meadow".to_string())
                .and_then(|a| toolchain::install(&a, &staging)),
            lang => lay_out(lang, &bin, &staging),
        };
        let done = done.and_then(|_| match &old.record {
            Some(r) => write_record(&staging.join(crate::RECORD), r)
                .map_err(|e| format!("could not record what was installed: {e}")),
            None => Ok(()),
        });
        if let Err(e) = done {
            let _ = toolchain::remove_dir(&staging);
            return Err(format!(
                "could not keep the {} that was in bin: {e}",
                old.lang.name()
            ));
        }
        std::fs::rename(&staging, &dest)
            .map_err(|e| format!("could not move {} into place: {e}", dest.display()))?;
        self.info(format!(
            "kept the {} that was in bin as {}",
            old.lang.name(),
            old.name
        ));
        Ok(())
    }

    /// A release's meadowup, put in `bin`: it is the one being installed, and
    /// on an update the newer -- unless it is older than this one, which
    /// would not know of toolchains side by side. `false` if none was.
    fn place_meadowup(&mut self, unpacked: &Path) -> Result<bool, String> {
        let Some(found) = find(unpacked, crate::up_name()) else {
            return Ok(false);
        };
        if let Some(said) = crate::version_of(&found) {
            let theirs = number(&said);
            let ours = env!("CARGO_PKG_VERSION");
            if !requires::at_least(theirs, ours) {
                self.info(format!(
                    "kept meadowup {ours}: the release's, {theirs}, is older"
                ));
                return Ok(false);
            }
        }
        // The one in `bin` already, byte for byte, as `install meadowup`
        // tells it: every nightly of a version says the same version.
        let dest = self.bin().join(crate::up_name());
        if same_file(&found, &dest) {
            return Ok(true);
        }
        let len = toolchain::place(&found, &dest)?;
        self.info(format!(
            "installed component '{}' ({})",
            crate::ui::bold("meadowup"),
            crate::ui::size(len)
        ));
        Ok(true)
    }

    /// Write every link file again, for the meadows installed now.
    fn relink(&mut self) {
        self.write_links(true);
    }

    /// Write every link file again; with `say`, warning of a toolchain no
    /// installed meadow will do for, or whose `requires` cannot be read.
    fn write_links(&mut self, say: bool) {
        let bin = self.bin();
        for lang in Lang::all() {
            let Some(file) = link_file(lang) else {
                continue;
            };
            for b in installed(&self.home, lang) {
                let Some(dir) = &b.dir else {
                    continue;
                };
                let req = match requires_in(dir, lang) {
                    Ok(req) => req,
                    Err(Unread { said, .. }) => {
                        if say {
                            self.warn(format!(
                                "{said}, so {} {} is taken to need nothing of meadow",
                                lang.name(),
                                b.name
                            ));
                        }
                        Requires::default()
                    }
                };
                let (meadow, met) = meadow_for(&self.home, &req, None);
                if !met && say {
                    self.warn(format!(
                        "{} {} needs {}, which no installed meadow is: \
                         `meadowup install {}` installs one",
                        lang.name(),
                        b.name,
                        req.describe(Lang::Meadow.name()),
                        lang.name()
                    ));
                }
                let text = link_text(&meadow);
                let mut dests = vec![dir.join(&file)];
                if b.default {
                    dests.push(bin.join(&file));
                }
                for dest in dests {
                    if let Err(e) = std::fs::write(&dest, &text) {
                        self.warn(format!("could not write {}: {e}", dest.display()));
                    }
                }
            }
        }
    }

    /// The toolchains that would be left without a meadow they need, were
    /// the meadow `b` taken away.
    fn needed_by(&self, b: &Build) -> Vec<String> {
        if b.lang != Lang::Meadow {
            return Vec::new();
        }
        let mut users = Vec::new();
        for lang in Lang::all().filter(|l| link_file(*l).is_some()) {
            for user in installed(&self.home, lang) {
                let Some(dir) = &user.dir else {
                    continue;
                };
                let req = requires_or_nothing(dir, lang);
                if !req.asks_of(Lang::Meadow.name()) {
                    continue;
                }
                let now = meadow_for(&self.home, &req, None).1;
                let after = meadow_for(&self.home, &req, Some(&b.name)).1;
                if now && !after {
                    users.push(format!("{} {}", lang.name(), user.name));
                }
            }
        }
        users
    }

    /// Make `which` -- a toolchain's name, or a channel -- `lang`'s default.
    /// A channel is followed from now on; the newest toolchain of it that is
    /// installed becomes the default, and with none, `update` installs one.
    /// Answers the default it made, if it made one.
    pub fn set_default(&mut self, lang: Lang, which: &str) -> Result<Option<Build>, String> {
        if !lang.has_toolchains() {
            return Err(format!(
                "{0} has no toolchains to choose from: `meadowup install {0} <version>` \
                 puts that version in bin",
                lang.name()
            ));
        }
        self.tidy();
        let builds = installed(&self.home, lang);
        if let Some(ch) = Channel::named(which) {
            set_channel(&self.home, lang, ch)?;
            self.info(format!(
                "following the {} channel",
                crate::ui::bold(ch.name())
            ));
            let pick = newest(
                builds
                    .iter()
                    .filter(|b| b.channel() == Some(ch) && !b.legacy()),
            )
            .cloned();
            return match pick {
                Some(b) if b.default && in_bin(&self.home, &b) => Ok(Some(b)),
                // The default named, but not what `bin` holds: put there.
                Some(b) if b.default => {
                    self.make_default(lang, &b.name, false)
                        .map_err(|e| not_put_in_bin(lang, None, &b.name, &e))?;
                    self.info(put_in_bin(lang, &b.name));
                    Ok(Some(b))
                }
                Some(b) => {
                    self.make_default(lang, &b.name, true)?;
                    self.info(format!("the default {} is {} now", lang.name(), b.name));
                    Ok(Some(Build { default: true, ..b }))
                }
                None => {
                    self.info(format!(
                        "`meadowup update{}` installs its newest build",
                        if lang == Lang::Meadow {
                            String::new()
                        } else {
                            format!(" {}", lang.name())
                        }
                    ));
                    Ok(None)
                }
            };
        }
        let Some(b) = builds.iter().find(|b| b.name == which).cloned() else {
            return Err(self.not_installed(lang, which, &builds));
        };
        // The default named, whose copy is not the one in `bin`: a remove
        // that stopped part way left it so.
        if !b.default || !in_bin(&self.home, &b) {
            self.make_default(lang, &b.name, true)?;
        }
        if let Some(ch) = b.channel() {
            set_channel(&self.home, lang, ch)?;
        }
        self.info(format!("the default {} is {} now", lang.name(), b.name));
        Ok(Some(Build { default: true, ..b }))
    }

    fn not_installed(&self, lang: Lang, which: &str, builds: &[Build]) -> String {
        let names: Vec<&str> = builds.iter().map(|b| b.name.as_str()).collect();
        format!(
            "no {} toolchain called `{which}` is installed{}",
            lang.name(),
            if names.is_empty() {
                String::new()
            } else {
                format!(": there are {}", names.join(", "))
            }
        )
    }

    /// Undo what a remove that could not go on wrote of the toolchain it
    /// named to take `name`'s place (`named`): name `name` the default again,
    /// and follow `follows` again. Each is tried on its own, and only what
    /// was written; what cannot be undone is said. Answers whether all of it
    /// was, so that nothing has changed.
    fn name_back(&mut self, lang: Lang, name: &str, follows: Channel, named: Named) -> bool {
        let mut undone = true;
        if named.default
            && let Err(e) = write_default(&self.home, lang, name)
        {
            undone = false;
            self.warn(format!(
                "{e}: another is named the default {l}, though {l} {name} is still \
                 installed and in bin; run `meadowup default {l} {name}` to name it again",
                l = lang.name()
            ));
        }
        if named.channel
            && let Err(e) = set_channel(&self.home, lang, follows)
        {
            undone = false;
            self.warn(format!(
                "{e}: {l} no longer follows the {} channel; run `meadowup default {l} {name}` \
                 to follow {name}'s again",
                follows.name(),
                l = lang.name()
            ));
        }
        undone
    }

    /// Take `lang`'s toolchain `name` away. Not the default meadow, which is
    /// what `meadow` on the `PATH` is; and not a meadow an Idyll needs,
    /// unless `force`. Taking away the default of another language makes
    /// another of its toolchains the default ([`successor`]), or, where it
    /// was the last, takes it out of `bin`.
    pub fn remove(&mut self, lang: Lang, name: &str, force: bool) -> Result<(), String> {
        if !lang.has_toolchains() {
            return Err(format!(
                "{} is taken away with everything else, by `meadowup uninstall`",
                lang.name()
            ));
        }
        self.tidy();
        let builds = installed(&self.home, lang);
        let Some(b) = builds.iter().find(|b| b.name == name).cloned() else {
            return Err(self.not_installed(lang, name, &builds));
        };
        if b.default && lang == Lang::Meadow {
            return Err(format!(
                "meadow {name} is the default, the meadow on your PATH: make another \
                 the default first (`meadowup default meadow <toolchain>`), or remove \
                 everything with `meadowup uninstall`"
            ));
        }
        let users = self.needed_by(&b);
        if !users.is_empty() && !force {
            return Err(format!(
                "{} needs meadow {name}, as no other meadow installed meets what it \
                 requires: remove that first, or `--force` to remove this anyway",
                users.join(" and ")
            ));
        }
        // The default of another language is what is on the `PATH` under its
        // name: while any other toolchain of it is installed, one of those
        // takes its place, and only with the last one gone does it leave
        // `bin`.
        let follows = channel(&self.home, lang);
        let next = if b.default {
            successor(&builds, &b, follows)
        } else {
            None
        };
        // The one to take its place is named the default first: should what
        // follows stop part way -- `bin` cannot be written, or the run is
        // ended -- the toolchain removed is not then taken for one only in
        // `bin`, and `meadowup default` puts the one named there (see
        // `set_default`). Its directory is moved aside next: where that
        // cannot be done -- a program of it is running, on Windows -- the
        // name goes back, and nothing has changed. The default in `bin` is a
        // copy, which runs still meanwhile.
        // The default named, and the channel it is of, are written together,
        // before the move: stopped between them, a later `update` would
        // follow the channel of what was removed, and fetch it again.
        // A channel that is the one followed already is not written: a
        // channel file that cannot be written does not then refuse a remove
        // that changes no channel.
        let next_channel = next.as_ref().and_then(Build::channel);
        let mut named = Named::default();
        if let Some(next) = &next {
            let mut written = write_default(&self.home, lang, &next.name);
            if written.is_ok() {
                named.default = true;
                if let Some(ch) = next_channel.filter(|ch| *ch != follows) {
                    written = set_channel(&self.home, lang, ch);
                    named.channel = written.is_ok();
                }
            }
            if let Err(e) = written {
                let undone = self.name_back(lang, &b.name, follows, named);
                return Err(refused(lang, name, &e, undone));
            }
        }
        let mut left = None;
        if let Some(dir) = &b.dir {
            left = match toolchain::remove_dir(dir) {
                Ok(left) => left,
                Err(e) => {
                    let undone = self.name_back(lang, &b.name, follows, named);
                    return Err(refused(
                        lang,
                        name,
                        &format!("{e}; if a program from it is running, close it and remove again"),
                        undone,
                    ));
                }
            };
        }
        match &left {
            None => self.info(format!("removed {} {name}", lang.name())),
            Some(left) => self.warn(busy(lang, name, left)),
        }
        if let Some(next) = &next {
            self.make_default(lang, &next.name, false)
                .map_err(|e| not_put_in_bin(lang, Some(name), &next.name, &e))?;
            self.info(format!("the default {} is {} now", lang.name(), next.name));
            if let Some(ch) = next_channel
                && ch != follows
            {
                self.info(format!(
                    "following the {} channel now",
                    crate::ui::bold(ch.name())
                ));
            }
        } else if b.default {
            let bin = self.bin();
            for stem in lang.info().binaries {
                if let Err(e) = toolchain::remove(&bin.join(exe(stem))) {
                    self.warn(stuck_in_bin(lang, &bin, &e, cfg!(windows)));
                }
            }
            if let Some(file) = link_file(lang) {
                let _ = std::fs::remove_file(bin.join(file));
            }
            let _ = std::fs::remove_file(default_file(&self.home, lang));
        } else if let Some(default) = default_build(&self.home, lang)
            && !in_bin(&self.home, &default)
        {
            // Another than the default was taken away, and `bin` does not
            // hold the default: a remove ended after it named the default,
            // before it put it there. It is put there now.
            self.make_default(lang, &default.name, false)
                .map_err(|e| not_put_in_bin(lang, Some(name), &default.name, &e))?;
            self.info(put_in_bin(lang, &default.name));
        }
        self.relink();
        Ok(())
    }
}

/// What a remove wrote to name the toolchain to take the removed one's
/// place, before it moved the removed one aside.
#[derive(Debug, Default, Clone, Copy)]
struct Named {
    /// The default file names it.
    default: bool,
    /// The channel file names its channel.
    channel: bool,
}

/// The error for a remove of `lang`'s `name` that could not go on (`e`):
/// saying, where it is so, that nothing was changed.
fn refused(lang: Lang, name: &str, e: &str, nothing_changed: bool) -> String {
    format!(
        "could not remove {} {name}: {e}{}",
        lang.name(),
        if nothing_changed {
            "; nothing was changed"
        } else {
            ""
        }
    )
}

/// What is said of a default that was named, but that `bin` did not hold,
/// once it is put there. Not "back": after a promotion that failed, it was
/// never there.
fn put_in_bin(lang: Lang, name: &str) -> String {
    format!(
        "{} {name} is the default, and is put in bin, which held another build",
        lang.name()
    )
}

/// The error for a default named that could not be put in `bin` (`e`):
/// after `removed` was taken away, or when found so.
fn not_put_in_bin(lang: Lang, removed: Option<&str>, name: &str, e: &str) -> String {
    let lang = lang.name();
    let what = match removed {
        Some(removed) => format!("{lang} {removed} is removed, but {name}"),
        None => format!("{lang} {name} is the default, but"),
    };
    format!(
        "{what} could not be put in bin ({e}): once that is put right, run \
         `meadowup default {lang} {name}`"
    )
}

/// The warning for the last toolchain's copy in `bin`, which could not be
/// taken away (`e`): on Windows because a program of it is running, and
/// elsewhere because `bin` cannot be written.
fn stuck_in_bin(lang: Lang, bin: &Path, e: &str, windows: bool) -> String {
    let lang = lang.name();
    let first = if windows {
        format!("close the {lang} that is running")
    } else {
        format!("make {} writable", bin.display())
    };
    format!(
        "{e}: it is still on your PATH, though no {lang} is installed. First {first}, \
         then run `meadowup remove {lang} legacy`"
    )
}

/// What becomes `b`'s language's default when `b`, the default, is taken
/// away: the newest other toolchain of the channel followed, or of any, if
/// none is of that one. Never for meadow, whose default is not removed.
fn successor(builds: &[Build], b: &Build, follows: Channel) -> Option<Build> {
    if b.lang == Lang::Meadow {
        return None;
    }
    let others: Vec<&Build> = builds
        .iter()
        .filter(|o| o.name != b.name && !o.legacy())
        .collect();
    newest(
        others
            .iter()
            .copied()
            .filter(|o| o.channel() == Some(follows)),
    )
    .or_else(|| newest(others.iter().copied()))
    .cloned()
}

/// What is said of a toolchain taken away whose files could not all be
/// deleted, as a program of it is running: on Windows its executable cannot
/// be until it stops.
fn busy(lang: Lang, name: &str, left: &Path) -> String {
    format!(
        "{} {name} is no longer installed, but a program of it is still running, so \
         some of its files are left in {} until a later meadowup removes them",
        lang.name(),
        left.display()
    )
}

/// Lay out `lang`'s toolchain from `unpacked` in `dest`.
fn lay_out(lang: Lang, unpacked: &Path, dest: &Path) -> Result<Vec<Placed>, String> {
    if lang == Lang::Meadow {
        let archive = Archive::read(unpacked).ok_or_else(|| {
            format!(
                "{} holds no {}, so there is nothing to install",
                unpacked.display(),
                crate::exe_name()
            )
        })?;
        return toolchain::install(&archive, dest);
    }
    std::fs::create_dir_all(dest).map_err(|e| format!("could not make {}: {e}", dest.display()))?;
    let mut placed = Vec::new();
    for stem in lang.info().binaries {
        let file = exe(stem);
        let found = find(unpacked, &file).ok_or_else(|| {
            format!(
                "{} holds no {file}, so there is nothing to install",
                unpacked.display()
            )
        })?;
        placed.push((
            stem.to_string(),
            toolchain::place(&found, &dest.join(&file))?,
        ));
    }
    if let Some(req) = lang.info().requires
        && let Some(found) = find(unpacked, req)
    {
        std::fs::copy(&found, dest.join(req))
            .map_err(|e| format!("could not write {}: {e}", dest.join(req).display()))?;
    }
    Ok(placed)
}

/// Whether what is in `bin` is `b`'s: for another language than meadow,
/// whether each of its executables there is the same, byte for byte, as in
/// its directory. A meadow, whose default is known by its record, and one
/// only in `bin`, are taken to be.
fn in_bin(home: &Path, b: &Build) -> bool {
    let Some(dir) = &b.dir else {
        return true;
    };
    if b.lang == Lang::Meadow {
        return true;
    }
    let bin = crate::bin_dir(home);
    b.lang.info().binaries.iter().all(|stem| {
        let (theirs, ours) = (dir.join(exe(stem)), bin.join(exe(stem)));
        let same_len = match (std::fs::metadata(&theirs), std::fs::metadata(&ours)) {
            (Ok(a), Ok(b)) => a.len() == b.len(),
            _ => false,
        };
        same_len
            && matches!(
                (std::fs::read(&theirs), std::fs::read(&ours)),
                (Ok(a), Ok(b)) if a == b
            )
    })
}

/// Copy `lang`'s toolchain in `dir` into `bin`.
fn to_bin(lang: Lang, dir: &Path, bin: &Path) -> Result<(), String> {
    if lang == Lang::Meadow {
        let archive = Archive::installed(dir)
            .ok_or_else(|| format!("{} holds no {}", dir.display(), crate::exe_name()))?;
        return toolchain::install(&archive, bin).map(|_| ());
    }
    std::fs::create_dir_all(bin).map_err(|e| format!("could not make {}: {e}", bin.display()))?;
    for stem in lang.info().binaries {
        let file = exe(stem);
        toolchain::place(&dir.join(&file), &bin.join(&file))?;
    }
    Ok(())
}

/// The version in what `<exe> --version` says: `0.2.0` of `meadow 0.2.0`.
pub fn number(said: &str) -> &str {
    said.split_whitespace().nth(1).unwrap_or(said)
}

#[cfg(test)]
pub(crate) mod tests;
