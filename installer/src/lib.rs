//! The Meadow toolchain's installer, behind `meadowup`.
//!
//! Everything here is about *getting Meadow onto a machine*, and the
//! languages built on it (see [`lang`]): where they go, how a release is
//! fetched, and how the `bin` directory joins the `PATH`. The operations on
//! what is installed -- install, list, the default, remove, update -- are
//! [`toolchains::Manager`]'s, for the command line and anything else that
//! manages a home.
//! Neither the compiler nor the build tool depends on any of it -- `meadowup`
//! has to work before Meadow is installed at all, which is why it is a separate
//! program with no Meadow crates behind it, and why it is the thing people
//! download rather than something the toolchain carries.
//!
//! Downloading goes through `curl` and `tar`, which ship with macOS, essentially
//! every Linux, and Windows 10 1803 and later. That is deliberate: a tool whose
//! only job is to install another one should not drag in an HTTP and TLS stack.

use std::path::{Path, PathBuf};

/// Where releases come from.
pub const REPO: &str = "meadow-lang/meadow";

/// The build tool's file name on this system.
pub const fn exe_name() -> &'static str {
    if cfg!(windows) {
        "meadow.exe"
    } else {
        "meadow"
    }
}

/// This program's own file name on this system.
pub const fn up_name() -> &'static str {
    if cfg!(windows) {
        "meadowup.exe"
    } else {
        "meadowup"
    }
}

/// Where Meadow keeps everything that is not a source file: the binaries, the
/// extracted standard library, the git cache. `MEADOW_HOME` overrides it.
pub fn home() -> Result<PathBuf, String> {
    home_from(
        std::env::var_os("MEADOW_HOME"),
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")),
    )
}

/// [`home`], from `MEADOW_HOME` and the user's home directory as they are
/// set.
///
/// Either must be an absolute path. An empty or a relative one would be a
/// home in whatever directory meadowup was run from -- installed into, and
/// taken away by `uninstall` -- so it is refused, with what to set instead.
pub fn home_from(
    meadow_home: Option<std::ffi::OsString>,
    user_home: Option<std::ffi::OsString>,
) -> Result<PathBuf, String> {
    if let Some(dir) = meadow_home {
        let dir = PathBuf::from(dir);
        if dir.as_os_str().is_empty() {
            return Err(
                "MEADOW_HOME is set, but empty: set it to the absolute path of the \
                 directory meadow is to be installed in, or unset it for ~/.meadow"
                    .to_string(),
            );
        }
        if !dir.is_absolute() {
            return Err(format!(
                "MEADOW_HOME is {}, which is not an absolute path: set it to one",
                dir.display()
            ));
        }
        // Windows drops a space or a `.` from the end of a name, so such a
        // home would be made as one path and named as another.
        if cfg!(windows)
            && let Some(bad) = dir.components().find_map(|c| match c {
                std::path::Component::Normal(n) => {
                    let n = n.to_string_lossy();
                    n.ends_with([' ', '.']).then(|| n.to_string())
                }
                _ => None,
            })
        {
            return Err(format!(
                "MEADOW_HOME is {}, and `{bad}` in it ends in a space or a `.`, which Windows \
                 drops: name the home without them",
                dir.display()
            ));
        }
        return Ok(without_trailing_separator(&dir));
    }
    match user_home.map(PathBuf::from) {
        Some(base) if base.is_absolute() => Ok(without_trailing_separator(&base).join(".meadow")),
        _ => Err(
            "could not tell where your home directory is (neither USERPROFILE nor \
                  HOME is an absolute path): set MEADOW_HOME to the absolute path of the \
                  directory meadow is to be installed in"
                .to_string(),
        ),
    }
}

/// The file `meadowup` holds locked while it changes a home.
pub const LOCK: &str = ".meadowup.lock";

/// A home locked against any other meadowup changing it, for as long as this
/// is held.
///
/// The lock is the operating system's on an open file -- `flock` on Unix,
/// `LockFileEx` on Windows -- and so is let go of when this is dropped, or
/// when the process ends however it ends: a crash leaves no lock behind.
/// The file itself stays, empty, as a name to lock.
#[derive(Debug)]
pub struct HomeLock {
    file: Option<std::fs::File>,
    /// Why the home is not locked after all, where it could not be: a file
    /// system that cannot lock, as some network ones cannot. The caller says
    /// it, and goes on as before there was a lock.
    pub warning: Option<String>,
}

impl HomeLock {
    /// Take the lock file away while the lock is still held, where the
    /// system allows: then no other meadowup can have locked it in between.
    /// For `uninstall`, which takes the home away.
    pub fn remove_file(&self, home: &Path) {
        if self.file.is_some() {
            let _ = std::fs::remove_file(home.join(LOCK));
        }
    }
}

/// The lock is let go of before its file is closed. On Unix the lock goes
/// with the open file, and a child that another thread is starting shares
/// every open file until it has started: closing alone would leave the lock
/// held, for that moment, by the child's copy. Letting go of it frees it for
/// every copy.
impl Drop for HomeLock {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

/// Lock `home` against any other meadowup changing it at the same time.
/// Refused, saying so, when another holds it.
///
/// With `create`, a home that is not there is made -- for an install, and
/// nothing else: a command that only changes or removes what is installed,
/// run with `MEADOW_HOME` mistyped, must not leave a directory behind.
pub fn lock(home: &Path, create: bool) -> Result<HomeLock, String> {
    if create {
        std::fs::create_dir_all(home)
            .map_err(|e| format!("could not make {}: {e}", home.display()))?;
    } else if !home.is_dir() {
        return Err(format!(
            "nothing is installed in {}: there is no such directory (is MEADOW_HOME right?)",
            home.display()
        ));
    }
    let path = home.join(LOCK);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("could not open {}: {e}", path.display()))?;
    let tried = file.try_lock();
    locked(file, tried, &path, home)
}

/// The lock on `home`'s lock file `path`, `file`, as trying it went.
fn locked(
    file: std::fs::File,
    tried: Result<(), std::fs::TryLockError>,
    path: &Path,
    home: &Path,
) -> Result<HomeLock, String> {
    match tried {
        Ok(()) => Ok(HomeLock {
            file: Some(file),
            warning: None,
        }),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another meadowup is changing {} (it holds {}): let it finish, then run this again",
            home.display(),
            path.display()
        )),
        // A file system that cannot lock -- NFS without its lock daemon
        // answers ENOLCK, others that it is unsupported -- is used as it was
        // before there was a lock, and that is said.
        Err(std::fs::TryLockError::Error(e)) => Ok(HomeLock {
            file: None,
            warning: Some(format!(
                "could not lock {} ({e}), so nothing stops another meadowup changing {} at \
                 the same time",
                path.display(),
                home.display()
            )),
        }),
    }
}

/// Run `f`, which changes `home`, with the home locked ([`lock`]; with
/// `installs`, made if it is not there), telling `warn` where it could not
/// be locked.
///
/// A run that fails in a home it found with no lock file in it -- where
/// nothing was installed -- takes away what it made, so that the home is no
/// more meadow's than it was: the lock file and the scratch directory, if it
/// is empty; and the home itself, if the run made it and it is empty now.
pub fn changing<T>(
    home: &Path,
    installs: bool,
    warn: &mut dyn FnMut(String),
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let new_home = !home.exists();
    let new_lock = !home.join(LOCK).exists();
    let held = lock(home, installs)?;
    if let Some(w) = &held.warning {
        warn(w.clone());
    }
    let done = f();
    drop(held);
    if done.is_err() && new_lock && !home.join(uninstall::MARKER).exists() {
        let _ = std::fs::remove_file(home.join(LOCK));
        let _ = std::fs::remove_dir(home.join(SCRATCH));
        if new_home {
            let _ = std::fs::remove_dir(home);
        }
    }
    done
}

/// What is said last after a first install: how to start using what was
/// installed. To source `env` only when it went on the PATH -- where it did
/// not, `env` may be someone else's that meadowup would not replace.
pub fn closing_hint(on_path: bool, windows: bool, lang: &str, env: &Path, bin: &Path) -> String {
    match (on_path, windows) {
        (true, true) => format!("Open a new terminal, then run `{lang}`."),
        (true, false) => format!(
            "Open a new shell, or run:  . {}",
            sh_quote(&env.display().to_string())
        ),
        (false, _) => format!("Add this to your PATH: {}", bin.display()),
    }
}

/// `text` as one word to a POSIX shell, taken as it is: in single quotes,
/// inside which nothing is special, with each `'` in it closed, escaped and
/// opened again. A home is wherever `MEADOW_HOME` says, so its path is not
/// to be read by a shell for `$(...)`, a backquote or a `"`.
pub fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Put the running program in `bin` as meadowup, unless it is already the
/// one there; answering whether it was put there.
///
/// A downloaded `meadowup` installs itself first and the toolchain after, so
/// one download is all it takes -- and an update that goes on to replace this
/// file with a newer one simply overwrites what was just written.
pub fn install_self(bin: &Path) -> Result<bool, String> {
    let Ok(running) = std::env::current_exe() else {
        return Ok(false);
    };
    let dest = bin.join(up_name());
    // Already in place: `meadowup update` run from the installed copy.
    if std::fs::canonicalize(&running).ok() == std::fs::canonicalize(&dest).ok() {
        return Ok(false);
    }
    toolchain::place(&running, &dest)?;
    Ok(true)
}

/// `path` with no separator at its end, nor `.` in it: the same path.
///
/// A home that is a link, named with a separator at its end, is taken by
/// the system for the directory the link points to -- so the link itself
/// could not be told apart, nor taken away, by `uninstall`.
fn without_trailing_separator(path: &Path) -> PathBuf {
    path.components().collect()
}

/// `path` as a person would write it: on Windows, without the `\\?\` that
/// a path the system resolves (`canonicalize`) starts with, where the path
/// means the same without it -- a drive's or a share's, of normal length,
/// with no name in it Windows reads otherwise ([`windows_device`], or one
/// ending in `.` or a space). Anything else, and everywhere else, is
/// answered as it is.
pub fn simplified(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    let plain = if let Some(rest) = text.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = text.strip_prefix("\\\\?\\") {
        let drive = rest.as_bytes();
        if drive.len() < 3 || !drive[0].is_ascii_alphabetic() || &drive[1..3] != b":\\" {
            return path.to_path_buf();
        }
        rest.to_string()
    } else {
        return path.to_path_buf();
    };
    let names_ok = plain
        .split('\\')
        .skip(1)
        .filter(|n| !n.is_empty())
        .all(|n| !windows_device(n) && !n.ends_with(['.', ' ']) && n != "..");
    if plain.len() < 260 && !plain.contains('/') && names_ok {
        PathBuf::from(plain)
    } else {
        path.to_path_buf()
    }
}

/// Whether Windows takes the file name `name` for a device, whatever
/// follows its first `.`: `CON`, `PRN`, `AUX`, `NUL`, `COM0` to `COM9`,
/// `LPT0` to `LPT9`, in any case.
pub fn windows_device(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or_default().trim_end();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
    };
    matches!(stem, "con" | "prn" | "aux" | "nul") || numbered("com") || numbered("lpt")
}

/// Whether `name` is that of a directory [`scratch_in`] made:
/// `meadowup-<what>-<32 hexadecimal digits>`.
pub fn is_scratch_name(name: &str) -> bool {
    name.starts_with("meadowup-")
        && name.rsplit_once('-').is_some_and(|(_, h)| {
            h.len() == 32
                && h.chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
}

/// Remove what an interrupted run left in `home`'s scratch directory: a
/// download, which is removed when a run ends however it fails, but not
/// when it is killed. Only directories named as [`scratch_in`] names them,
/// and nothing through a link. For a run that holds the home's lock, so
/// that no other run's download is in there.
pub fn sweep_scratch(home: &Path) {
    let base = home.join(SCRATCH);
    let real_dir = |p: &Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
    };
    if !real_dir(&base) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&base) else {
        return;
    };
    for e in entries.flatten() {
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink());
        if is_dir && e.file_name().to_str().is_some_and(is_scratch_name) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// A string no other call in any process is likely to answer: for the name
/// of a directory of this run's own. From the random keys the standard
/// library seeds its hash maps with, the time, this process and a count.
pub fn unique() -> String {
    use std::hash::{BuildHasher, Hasher};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut words = [0u64; 2];
    for (i, w) in words.iter_mut().enumerate() {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(n);
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        h.write_usize(i);
        *w = h.finish();
    }
    format!("{:016x}{:016x}", words[0], words[1])
}

/// Where the toolchain in `home` came from, as the last install recorded it.
///
/// A build from source has the same version number as the release it was
/// built after, so the number alone cannot say which is installed -- and
/// `meadowup update` has to, to say why it did nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provenance {
    /// A published release, by tag.
    Release(String),
    /// Binaries handed over with `--from`: built from source, or unpacked by
    /// hand.
    Local,
}

/// The record of where the meadow in `bin` came from: `~/.meadow/toolchain`.
/// Each toolchain under `~/.meadow/toolchains` has one of its own, of the
/// same form, and this one is a copy of the default meadow's.
pub fn provenance_file(home: &Path) -> PathBuf {
    home.join(RECORD)
}

/// What a record file is called, in `home` and in each toolchain's
/// directory.
pub const RECORD: &str = "toolchain";

/// What the last install into `home` said it was. `None` for an install that
/// predates the record.
pub fn provenance(home: &Path) -> Option<Provenance> {
    read_record(&provenance_file(home)).map(|r| r.provenance)
}

/// Record what was just installed into `home`.
pub fn record(home: &Path, what: &Provenance) -> std::io::Result<()> {
    write_record(
        &provenance_file(home),
        &Record {
            provenance: what.clone(),
            name: None,
            whole: true,
        },
    )
}

/// A record file, read.
///
/// The first line is the provenance, and is all a meadowup older than
/// toolchains side by side reads; the others are each a word and what
/// follows it, and a line a reader does not know is skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub provenance: Provenance,
    /// The release's name, where it says more than its tag: `nightly
    /// 2026-11-28 84c9bd8`, the day and commit a moving tag pointed at.
    pub name: Option<String>,
    /// Whether all of a release's toolchain was installed (see
    /// [`recorded_whole`]).
    pub whole: bool,
}

/// Read the record file `file`.
pub fn read_record(file: &Path) -> Option<Record> {
    let text = std::fs::read_to_string(file).ok()?;
    let mut lines = text.lines().map(str::trim);
    let first = lines.next()?;
    let provenance = match first.split_once(' ') {
        Some(("release", tag)) => Provenance::Release(tag.trim().to_string()),
        _ if first == "local" => Provenance::Local,
        _ => return None,
    };
    let mut record = Record {
        provenance,
        name: None,
        whole: false,
    };
    for line in lines {
        if line == WHOLE {
            record.whole = true;
        } else if let Some(name) = line.strip_prefix("name ") {
            record.name = Some(name.trim().to_string()).filter(|n| !n.is_empty());
        }
    }
    Some(record)
}

/// Write `record` to the file `file`.
pub fn write_record(file: &Path, record: &Record) -> std::io::Result<()> {
    let mut text = match &record.provenance {
        Provenance::Release(tag) => format!("release {tag}\n"),
        Provenance::Local => "local\n".to_string(),
    };
    if record.whole {
        text.push_str(WHOLE);
        text.push('\n');
    }
    if let Some(name) = &record.name {
        text.push_str(&format!("name {name}\n"));
    }
    text.push_str("# Written by meadowup: where the installed toolchain came from.\n");
    std::fs::write(file, text)
}

/// The line a record carries when the meadowup that wrote it installs all of
/// a release's toolchain (see [`toolchain`]).
const WHOLE: &str = "whole";

/// Whether the last install into `home` put all of its release in place. A
/// meadowup older than [`toolchain`] installs only the file called `meadow`,
/// which in a release of MeadowBoot is the Rust compiler, and records the
/// release's tag all the same: then the version alone does not say the
/// toolchain is here, and `update` installs it again rather than say it is
/// unchanged.
pub fn recorded_whole(home: &Path) -> bool {
    std::fs::read_to_string(provenance_file(home))
        .is_ok_and(|text| text.lines().any(|l| l.trim() == WHOLE))
}

/// Which releases `meadowup update` follows, as rustup's channels: `stable`,
/// the newest release with a version; `nightly`, the build of `master`
/// published under the tag [`NIGHTLY_TAG`]; or `edge`, `master` with work not
/// merged yet, published under the tag [`EDGE_TAG`]. In that order, the
/// order the TUI lists them in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Channel {
    Stable,
    Nightly,
    Edge,
}

/// The tag the nightly build is published under. It moves; a version's tag
/// does not.
pub const NIGHTLY_TAG: &str = "nightly";

/// The tag the edge build is published under: the branch `edge`, which is
/// `master` and work not merged or reviewed yet. It moves, as the nightly's
/// does. Its release is named as a nightly's is, `nightly <day> <commit>`, so
/// that a meadowup that knows no edge can still tell one build of it from the
/// next; it is the tag that says it is an edge build.
pub const EDGE_TAG: &str = "edge";

impl Channel {
    /// Every channel, in order.
    pub const ALL: [Channel; 3] = [Channel::Stable, Channel::Nightly, Channel::Edge];

    pub fn named(name: &str) -> Option<Channel> {
        match name {
            "stable" => Some(Channel::Stable),
            "nightly" => Some(Channel::Nightly),
            "edge" => Some(Channel::Edge),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Nightly => "nightly",
            Channel::Edge => "edge",
        }
    }

    /// The tag its builds are published under, for a channel of one moving
    /// tag; `None` for stable, whose newest is the newest release.
    pub fn tag(self) -> Option<&'static str> {
        match self {
            Channel::Stable => None,
            Channel::Nightly => Some(NIGHTLY_TAG),
            Channel::Edge => Some(EDGE_TAG),
        }
    }

    /// The channel whose moving tag `tag` is: `nightly`, `edge`.
    pub fn of_tag(tag: &str) -> Option<Channel> {
        Channel::ALL.into_iter().find(|c| c.tag() == Some(tag))
    }
}

fn channel_file(home: &Path) -> PathBuf {
    home.join("channel")
}

/// The channel `home` follows: `stable` until `meadowup default` says
/// otherwise.
pub fn channel(home: &Path) -> Channel {
    std::fs::read_to_string(channel_file(home))
        .ok()
        .and_then(|text| text.lines().next().and_then(|l| Channel::named(l.trim())))
        .unwrap_or(Channel::Stable)
}

/// Have `home` follow `channel` from now on.
pub fn set_channel(home: &Path, channel: Channel) -> std::io::Result<()> {
    std::fs::create_dir_all(home)?;
    std::fs::write(
        channel_file(home),
        format!(
            "{}\n# Written by meadowup: the channel `meadowup update` follows.\n",
            channel.name()
        ),
    )
}

/// The release tag `wanted` names: `0.2.0` and `v0.2.0` are `v0.2.0`, and
/// anything else is taken as it is written.
pub fn tag_for(wanted: &str) -> String {
    if wanted.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v{wanted}")
    } else {
        wanted.to_string()
    }
}

/// The program called `name` a shell finds first on `path` (a `PATH`), when it
/// is not the one in `bin`: another of that name earlier on the `PATH` -- an
/// Idyll built from source into `~/.idyll/bin`, say -- runs in its place, and
/// what meadowup installs is never run. `None` where the first is `bin`'s, or
/// there is none at all (then `bin` is not on the `PATH` yet, which is said
/// elsewhere).
pub fn hidden_by(path: &std::ffi::OsStr, bin: &Path, name: &str) -> Option<PathBuf> {
    let same = |dir: &Path| {
        dir == bin
            || matches!(
                (dir.canonicalize(), bin.canonicalize()),
                (Ok(a), Ok(b)) if a == b
            )
    };
    for dir in std::env::split_paths(path) {
        // An empty entry is the current directory, which no shell is meant
        // to find a toolchain in.
        if dir.as_os_str().is_empty() {
            continue;
        }
        let found = dir.join(name);
        if found.is_file() {
            return (!same(&dir)).then_some(found);
        }
    }
    None
}

/// Where the binaries go, and what joins the `PATH`.
pub fn bin_dir(home: &Path) -> PathBuf {
    home.join("bin")
}

/// A line of the file [`env_file`] is, by which it is told from a file of
/// the same name that meadowup did not write.
pub const ENV_COMMENT: &str = "# Adds meadow to PATH. Sourced from your shell profile.";

/// Whether `file` is the one meadowup writes for a shell profile to source.
pub fn is_env_file(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| t.lines().any(|l| l.trim() == ENV_COMMENT))
}

/// The shell fragment a Unix profile sources. Rustup's `~/.cargo/env`, and for
/// the same reason: one line in a profile that keeps working when the rest of
/// this changes.
pub fn env_file(home: &Path) -> PathBuf {
    home.join("env")
}

/// The triple whose release assets suit this machine.
pub fn target_triple() -> Result<&'static str, String> {
    let triple = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        // Termux on a phone. A meadowup built for Android knows it is on
        // Android, and takes the build linked against Android's own C library
        // -- the Linux one expects glibc and does not run there.
        ("android", "aarch64") => "aarch64-linux-android",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        (os, arch) => return Err(format!("no published build for {os} on {arch}")),
    };
    Ok(triple)
}

/// What a release archive is called on this system.
pub const fn archive_ext() -> &'static str {
    if cfg!(windows) { "zip" } else { "tar.gz" }
}

/// A tag that is safe to put in a URL.
///
/// Release tags are `v1.2.3`, sometimes with a suffix. Anything else is refused
/// rather than escaped, because a tag is not a place to be clever: a `..` or a
/// `/` in one would reach somewhere else entirely.
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
        && !tag.contains("..")
}

/// meadowup's scratch directory in a home: where a download is unpacked.
pub const SCRATCH: &str = ".tmp";

/// A directory of this run's own in `home`'s scratch directory, [`SCRATCH`],
/// removed when the [`Scratch`] is dropped: what is downloaded is unpacked
/// there.
///
/// In the home rather than the system's temporary directory, which other
/// users of the machine share -- on Windows, `%TEMP%` set to a directory of
/// the machine's lets them read what is put there, and change it between
/// its being checked and copied -- and which is on the system drive, when
/// the home may have been put elsewhere for want of room there. The
/// scratch directory is made readable by its owner alone on Unix, and
/// refused if it is a link.
pub fn scratch_in(home: &Path, prefix: &str) -> Result<Scratch, String> {
    std::fs::create_dir_all(home).map_err(|e| format!("could not make {}: {e}", home.display()))?;
    let base = home.join(SCRATCH);
    match private_dir().create(&base) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("could not make {}: {e}", base.display())),
    }
    let meta = std::fs::symlink_metadata(&base)
        .map_err(|e| format!("could not read {}: {e}", base.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "{} is not a directory of meadowup's own (it is a link, or a file): move it \
             away, and run this again",
            base.display()
        ));
    }
    new_dir_in(&base, prefix)
}

/// A directory builder that makes one directory, readable by its owner
/// alone on Unix.
fn private_dir() -> std::fs::DirBuilder {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut make = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make
}

/// A directory of this run's own under the system's temporary one, removed
/// when the [`Scratch`] is dropped: for tests, and for what is not a
/// download. Made as [`scratch_in`] makes one.
pub fn scratch_dir(prefix: &str) -> Result<Scratch, String> {
    new_dir_in(&std::env::temp_dir(), prefix)
}

/// A new directory in `base`, named `<prefix>-<32 hexadecimal digits>`.
///
/// Each call has a directory of its own, so that an install that fetches two
/// releases -- an Idyll and the Meadow it needs -- keeps both. The name is
/// one no one else could have guessed, and the directory is made new --
/// never one that is there already, which someone else could have made, or
/// put a link at -- and on Unix, readable by its owner alone.
fn new_dir_in(base: &Path, prefix: &str) -> Result<Scratch, String> {
    for _ in 0..8 {
        let dir = base.join(format!("{prefix}-{}", unique()));
        match private_dir().create(&dir) {
            Ok(()) => return Ok(Scratch(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("could not make {}: {e}", dir.display())),
        }
    }
    Err(format!(
        "could not make a directory of this run's own in {}",
        base.display()
    ))
}

/// A directory that is removed when this is dropped: when an install is done,
/// and as well when a download or an install fails part way -- a `?` returns
/// past any line that would have removed it, and a download left behind is a
/// toolchain's worth of space on the system drive.
#[derive(Debug)]
pub struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Where a displaced binary is put.
///
/// A running program's image cannot be deleted on Windows, and `meadowup`
/// replacing itself is exactly that case. Moving it aside always works, and the
/// next run clears it.
pub fn backup_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// Move whatever is at `dest` out of the way, answering where it went.
pub fn displace(dest: &Path) -> Option<PathBuf> {
    if !dest.exists() {
        return None;
    }
    let backup = backup_path(dest);
    let _ = std::fs::remove_file(&backup);
    std::fs::rename(dest, &backup).ok().map(|()| backup)
}

/// What `exe --version` says, for reporting what was installed.
///
/// A file written a moment ago can be refused as busy (`ETXTBSY`) for a short
/// while: a process forked elsewhere in this one, between its fork and its
/// exec, still holds the handle that wrote the file. That passes as soon as
/// the fork has run what it was forked for, so a busy file is tried again,
/// a few times, before it is taken to be one that will not run.
pub fn version_of(exe: &Path) -> Option<String> {
    let mut tries = 0;
    let out = loop {
        match std::process::Command::new(exe).arg("--version").output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25 * tries));
            }
            other => break other.ok()?,
        }
    };
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

pub mod colour;
pub mod lang;
pub mod release;
pub mod requires;
pub mod toolchain;
pub mod toolchains;
pub mod tui;
pub mod ui;
pub mod uninstall;
pub mod vscode;

/// True when this process owns its console, which on Windows means it was
/// double-clicked rather than run from a shell.
///
/// The window would vanish along with the output, so the caller holds it open.
/// Always false elsewhere: nobody double-clicks a Unix binary expecting a
/// terminal to stay.
#[cfg(windows)]
pub fn launched_by_double_click() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;
    let mut pids = [0u32; 4];
    let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) };
    count == 1
}

#[cfg(not(windows))]
pub fn launched_by_double_click() -> bool {
    false
}

/// Wait for a keypress, so that what was printed can be read.
pub fn wait_for_enter() {
    use std::io::Write;
    println!();
    print!("Press Enter to close this window...");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

/// Adding and removing the `bin` directory from the user's `PATH`.
///
/// Two quite different jobs: on Windows the user `PATH` is a registry value, and
/// everywhere else it is whatever the shell profiles say, which is why this is a
/// file they source rather than a line this writes into each of them.
pub mod path {
    #[cfg(windows)]
    pub(crate) mod imp {
        // A test reads and writes a fake `PATH`, and never opens the registry.
        #![cfg_attr(test, allow(dead_code, unused_imports))]

        use std::path::Path;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegType};
        use winreg::{RegKey, RegValue};

        /// Add `dir` to the user `PATH`. `Ok(false)` if it was already there.
        ///
        /// The value is read and written **raw**: `PATH` is often a `REG_EXPAND_SZ`
        /// holding entries like `%JAVA_HOME%\bin`, and reading it through an API that
        /// expands those would bake the expansion in permanently.
        pub fn add(dir: &Path) -> Result<crate::OnPath, String> {
            let dir = dir
                .to_str()
                .ok_or_else(|| {
                    format!(
                        "{} is not a name the PATH can hold as it is: set MEADOW_HOME to a \
                         directory whose name is",
                        dir.display()
                    )
                })?
                .to_string();
            fits(&dir)?;
            let (value, kind) = read()?;
            if entries(&value).any(|e| eq_path(e, &dir)) {
                return Ok(crate::OnPath::Already);
            }
            let mut updated: Vec<String> = entries(&value).map(str::to_string).collect();
            updated.push(dir);
            write(&updated.join(";"), kind)?;
            broadcast();
            Ok(crate::OnPath::Added)
        }

        /// Refuse a directory the user `PATH` cannot hold as it is: one with
        /// a `;` in it would be read as two entries, and one with a
        /// `%name%` in it -- in a value that is, or would become,
        /// `REG_EXPAND_SZ` -- as a variable to expand. A lone `%`, or `%%`,
        /// is read as it is.
        pub(crate) fn fits(dir: &str) -> Result<(), String> {
            let refuse = |what: &str| {
                Err(format!(
                    "{dir} has {what} in it, which the PATH would not read as part of a \
                     directory: set MEADOW_HOME to a directory without one"
                ))
            };
            if dir.contains(';') {
                return refuse("a `;`");
            }
            // Between two `%`s, a name: any part but the first and last of
            // what `%` splits it into that is not empty.
            let parts: Vec<&str> = dir.split('%').collect();
            if parts.len() > 2 && parts[1..parts.len() - 1].iter().any(|p| !p.is_empty()) {
                return refuse("a `%name%`");
            }
            Ok(())
        }

        /// Remove `dir` from the user `PATH`. `Ok(false)` if it was not there — in
        /// which case the registry is left completely untouched.
        pub fn remove(dir: &Path) -> Result<bool, String> {
            let dir = dir.to_string_lossy().to_string();
            let (value, kind) = read()?;
            if !entries(&value).any(|e| eq_path(e, &dir)) {
                return Ok(false);
            }
            let kept: Vec<String> = entries(&value)
                .filter(|e| !eq_path(e, &dir))
                .map(str::to_string)
                .collect();
            write(&kept.join(";"), kind)?;
            broadcast();
            Ok(true)
        }

        pub(crate) fn entries(value: &str) -> impl Iterator<Item = &str> {
            value.split(';').filter(|e| !e.is_empty())
        }

        /// Windows paths are case-insensitive, and a trailing slash means nothing.
        pub(crate) fn eq_path(a: &str, b: &str) -> bool {
            let norm = |s: &str| s.trim_end_matches(['\\', '/']).to_lowercase();
            norm(a) == norm(b)
        }

        fn env_key(write: bool) -> Result<RegKey, String> {
            let access = if write {
                KEY_READ | KEY_WRITE
            } else {
                KEY_READ
            };
            RegKey::predef(HKEY_CURRENT_USER)
                .open_subkey_with_flags("Environment", access)
                .map_err(|e| format!("could not open HKCU\\Environment: {e}"))
        }

        /// In a test, the user `PATH` is [`super::fake`]'s, never the
        /// registry's.
        #[cfg(test)]
        fn read() -> Result<(String, RegType), String> {
            super::fake::user_path().map(|p| (p, RegType::REG_EXPAND_SZ))
        }

        #[cfg(test)]
        fn write(value: &str, _kind: RegType) -> Result<(), String> {
            super::fake::set_user_path(value);
            Ok(())
        }

        #[cfg(test)]
        fn broadcast() {}

        #[cfg(not(test))]
        fn read() -> Result<(String, RegType), String> {
            let key = env_key(false)?;
            match key.get_raw_value("Path") {
                // `get_raw_value` does not expand `%VARS%`, which is what we want.
                Ok(raw) => {
                    let text = String::from_utf16_lossy(&as_u16(&raw.bytes))
                        .trim_end_matches('\0')
                        .to_string();
                    Ok((text, raw.vtype))
                }
                // No user PATH yet: create one.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Ok((String::new(), RegType::REG_EXPAND_SZ))
                }
                // Anything else is a PATH that exists and could not be read.
                // Carrying on as if it were empty would write `bin` back as the
                // user's entire PATH, so refuse, and leave the value as it is.
                Err(e) => Err(format!("could not read PATH: {e}")),
            }
        }

        #[cfg(not(test))]
        fn write(value: &str, kind: RegType) -> Result<(), String> {
            // An entry with `%VARS%` only works from a REG_EXPAND_SZ value.
            let kind = if value.contains('%') {
                RegType::REG_EXPAND_SZ
            } else {
                kind
            };
            let mut bytes: Vec<u8> = Vec::with_capacity(value.len() * 2 + 2);
            for unit in value.encode_utf16().chain(std::iter::once(0)) {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            let key = env_key(true)?;
            key.set_raw_value("Path", &RegValue { bytes, vtype: kind })
                .map_err(|e| format!("could not write PATH: {e}"))
        }

        fn as_u16(bytes: &[u8]) -> Vec<u16> {
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect()
        }

        /// Tell running programs the environment changed, so a newly opened terminal
        /// picks up the new `PATH` without a logout.
        #[cfg(not(test))]
        fn broadcast() {
            use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
            };
            const HWND_BROADCAST: HWND = 0xffff as HWND;
            let env: Vec<u16> = "Environment"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut result = 0usize;
            unsafe {
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    0 as WPARAM,
                    env.as_ptr() as LPARAM,
                    SMTO_ABORTIFHUNG,
                    5000,
                    &mut result,
                );
            }
        }
    }

    #[cfg(not(windows))]
    pub(crate) mod imp {
        use super::super::{bin_dir, env_file};
        use std::io::Write;
        use std::path::Path;

        /// The profiles a login or interactive shell reads. All of them that
        /// exist are edited: which one is read depends on the shell and on how
        /// it was started, and adding a line to each is cheaper than being
        /// wrong.
        pub(crate) fn profiles_in(home: &Path) -> Vec<std::path::PathBuf> {
            [".profile", ".bash_profile", ".bashrc", ".zshenv"]
                .iter()
                .map(|n| home.join(n))
                .collect()
        }

        /// The profiles made where they are not there, so that a new shell
        /// finds `bin` whichever profiles a person happened to have:
        /// `.profile`, which `sh` reads, and a login `bash` that has no
        /// `.bash_profile`; and `.zshenv` when zsh is the login shell
        /// (`shell`, as `$SHELL` says), as zsh reads none of the others.
        ///
        /// Making only the first of [`profiles_in`], and only where none was
        /// there, left a home whose only profile was `.bashrc` with `bin` on
        /// the PATH of an interactive `bash` and of no login shell -- until a
        /// second install made `.profile`, as by then every profile there
        /// had the line.
        pub(crate) fn made_in(
            home: &Path,
            shell: Option<&std::ffi::OsStr>,
        ) -> Vec<std::path::PathBuf> {
            let mut made = vec![home.join(".profile")];
            let zsh = shell
                .and_then(|s| Path::new(s).file_name())
                .is_some_and(|n| n == "zsh");
            if zsh {
                made.push(home.join(".zshenv"));
            }
            made
        }

        /// The user's home directory, whose profiles are changed, and the
        /// login shell; in a test, [`super::fake`]'s, never the real ones.
        #[cfg(not(test))]
        fn user() -> Option<(std::path::PathBuf, Option<std::ffi::OsString>)> {
            let home = std::env::var_os("HOME")?;
            Some((home.into(), std::env::var_os("SHELL")))
        }

        #[cfg(test)]
        fn user() -> Option<(std::path::PathBuf, Option<std::ffi::OsString>)> {
            Some(super::fake::shell_home())
        }

        fn profiles() -> Vec<std::path::PathBuf> {
            match user() {
                Some((home, _)) => profiles_in(&home),
                None => Vec::new(),
            }
        }

        fn made() -> Vec<std::path::PathBuf> {
            match user() {
                Some((home, shell)) => made_in(&home, shell.as_deref()),
                None => Vec::new(),
            }
        }

        /// The line a profile carries. It names the env file, which is what the
        /// removal looks for.
        fn source_line(home: &Path) -> String {
            format!(
                ". {}",
                crate::sh_quote(&env_file(home).display().to_string())
            )
        }

        /// Whether `line` is one that sources `env`, and that one only: as
        /// meadowup writes it now, quoted for the shell, or as it wrote it
        /// before, in double quotes. The whole line, and not a part of it:
        /// the `env` of a home whose path ends with this one's path is
        /// another file.
        pub(crate) fn sources_env(line: &str, env: &Path) -> bool {
            let raw = env.display().to_string();
            let line = line.trim();
            line == format!(". {}", crate::sh_quote(&raw)) || line == format!(". \"{raw}\"")
        }

        const MARK: &str = "# added by the meadow installer";

        /// Write the file the profiles source.
        ///
        /// It guards against adding the directory twice, so re-sourcing it --
        /// which a shell does on every new terminal -- does not grow `PATH`.
        fn write_env(home: &Path) -> Result<(), String> {
            let file = env_file(home);
            let bin = bin_dir(home);
            // `PATH` separates its directories with `:`, so one with a `:`
            // in it cannot be on it; a line break would end the line a
            // profile sources `env` with part way; and a name that is not
            // UTF-8 would be written as what it is not.
            let refuse = |what: &str| {
                Err(format!(
                    "{} has {what} in it, which the PATH or a shell profile cannot hold as \
                     it is: set MEADOW_HOME to a directory without one",
                    bin.display()
                ))
            };
            let Some(name) = bin.to_str() else {
                return refuse("what is not UTF-8");
            };
            if name.contains(':') {
                return refuse("a `:`");
            }
            if name.contains(['\n', '\r']) {
                return refuse("a line break");
            }
            // Written through, a link would make or replace a file
            // elsewhere: in the user's dotfiles, or another home's `env`.
            if std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(format!(
                    "{} is a link, and meadowup does not write through one: add {} to your \
                     PATH yourself, or take the link away",
                    file.display(),
                    bin.display()
                ));
            }
            // A home shared with other programs may have an `env` of its
            // own, which is not meadowup's to replace.
            if file.exists() && !super::super::is_env_file(&file) {
                return Err(format!(
                    "{} is there already, and meadowup did not write it, so it is left as \
                     it is: add {} to your PATH yourself",
                    file.display(),
                    bin.display()
                ));
            }
            // In single quotes: nothing in the path is read by the shell.
            let text = format!(
                "#!/bin/sh\n\
                 # Adds meadow to PATH. Sourced from your shell profile.\n\
                 case \":${{PATH}}:\" in\n\
                 \x20   *:{bin}:*) ;;\n\
                 \x20   *) export PATH={bin}\":$PATH\" ;;\n\
                 esac\n",
                bin = crate::sh_quote(&bin.display().to_string())
            );
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("could not make {}: {e}", parent.display()))?;
            }
            std::fs::write(&file, text)
                .map_err(|e| format!("could not write {}: {e}", file.display()))
        }

        /// Add `dir` to the `PATH` of new shells. `Already` only where a
        /// profile sources `env` already; with none that does -- every
        /// profile there is a link meadowup does not write through, say, or
        /// there is no `$HOME` -- it is `Not`, and the person is told to add
        /// it themselves.
        pub fn add(dir: &Path) -> Result<crate::OnPath, String> {
            let profiles = profiles();
            if add_for(dir, &profiles, &made())? {
                return Ok(crate::OnPath::Added);
            }
            Ok(if sourced_in(dir, &profiles) {
                crate::OnPath::Already
            } else {
                crate::OnPath::Not
            })
        }

        /// Whether any of `profiles` sources the `env` beside `dir`.
        pub(crate) fn sourced_in(dir: &Path, profiles: &[std::path::PathBuf]) -> bool {
            let env = env_file(dir.parent().unwrap_or(dir));
            profiles.iter().any(|p| {
                std::fs::read_to_string(p).is_ok_and(|t| t.lines().any(|l| sources_env(l, &env)))
            })
        }

        /// [`add`], against a given set of profiles, and of those to make
        /// where they are not there ([`made_in`]) -- which is how it is
        /// tested without writing into the profiles of whoever is running the
        /// tests.
        pub(crate) fn add_for(
            dir: &Path,
            profiles: &[std::path::PathBuf],
            made: &[std::path::PathBuf],
        ) -> Result<bool, String> {
            // `dir` is the bin directory; the env file sits beside it.
            let home = dir.parent().unwrap_or(dir);
            write_env(home)?;
            let line = source_line(home);
            let env = env_file(home);
            let mut touched = false;
            for profile in profiles {
                if made.contains(profile) && std::fs::symlink_metadata(profile).is_err() {
                    // Made only if it is still not there: never through a
                    // link, nor over a file, that has appeared since.
                    match std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(profile)
                    {
                        Ok(mut f) => {
                            write!(f, "{MARK}\n{line}\n").map_err(|e| {
                                format!("could not write {}: {e}", profile.display())
                            })?;
                            touched = true;
                            continue;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => {
                            return Err(format!("could not write {}: {e}", profile.display()));
                        }
                    }
                }
                if !profile.is_file() {
                    continue;
                }
                let had = std::fs::read_to_string(profile).unwrap_or_default();
                if had.lines().any(|l| sources_env(l, &env)) {
                    continue;
                }
                let mut f = std::fs::OpenOptions::new()
                    .append(true)
                    .open(profile)
                    .map_err(|e| format!("could not open {}: {e}", profile.display()))?;
                writeln!(f, "\n{MARK}\n{line}")
                    .map_err(|e| format!("could not write {}: {e}", profile.display()))?;
                touched = true;
            }
            Ok(touched)
        }

        pub fn remove(dir: &Path) -> Result<bool, String> {
            remove_for(dir, &profiles())
        }

        pub(crate) fn remove_for(
            dir: &Path,
            profiles: &[std::path::PathBuf],
        ) -> Result<bool, String> {
            let home = dir.parent().unwrap_or(dir);
            let env = env_file(home);
            // An `env` meadowup did not write is not meadowup's, and nor is a
            // line that sources it: the profiles are left as they are.
            if std::fs::symlink_metadata(&env).is_ok() && !super::super::is_env_file(&env) {
                return Ok(false);
            }
            let marker = env.display().to_string();
            let mut touched = false;
            // A profile that cannot be written is said, and the others are
            // changed still; but then it sources `env` yet, which is kept.
            let mut failed = Vec::new();
            for profile in profiles {
                // One that is not there has nothing of meadow's. One that
                // cannot be read, or is not UTF-8 yet names `env`, may source
                // it still: said, like one that cannot be written.
                let had = match std::fs::read(profile) {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => text,
                        Err(e) => {
                            let bytes = e.into_bytes();
                            let named = bytes
                                .windows(marker.len().max(1))
                                .any(|w| w == marker.as_bytes());
                            if named {
                                failed.push(format!("{} (not UTF-8)", profile.display()));
                            }
                            continue;
                        }
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => {
                        failed.push(format!("{} ({e})", profile.display()));
                        continue;
                    }
                };
                let nl = if had.contains("\r\n") { "\r\n" } else { "\n" };
                // Only the line meadowup added, which is the one right after
                // its comment, and the comment: a line the user wrote that
                // sources the same file is theirs.
                let lines: Vec<&str> = had.lines().collect();
                let mut kept: Vec<&str> = Vec::new();
                let mut changed = false;
                let mut i = 0;
                while i < lines.len() {
                    let ours = lines[i].trim() == MARK
                        && lines.get(i + 1).is_some_and(|l| sources_env(l, &env));
                    if ours {
                        // And the blank line put ahead of the comment.
                        if kept.last().is_some_and(|l| l.trim().is_empty()) {
                            kept.pop();
                        }
                        changed = true;
                        i += 2;
                    } else {
                        kept.push(lines[i]);
                        i += 1;
                    }
                }
                if !changed {
                    continue;
                }
                // A profile meadowup made -- its first line is meadowup's
                // comment, where one it added to has what was there before
                // it, or at least the blank line put ahead of the comment --
                // and that holds nothing else, goes. Not a link, which
                // meadowup never makes: a profile kept in the person's
                // dotfiles is written through, as one meadowup added to.
                let made = lines.first().is_some_and(|l| l.trim() == MARK)
                    && std::fs::symlink_metadata(profile).is_ok_and(|m| m.is_file());
                if made && kept.iter().all(|l| l.trim().is_empty()) {
                    match std::fs::remove_file(profile) {
                        Ok(()) => touched = true,
                        Err(e) => failed.push(format!("{} ({e})", profile.display())),
                    }
                    continue;
                }
                // Trailing blank lines would pile up over install and uninstall
                // cycles, since the line added ahead of ours was blank.
                // In the profile's own line endings.
                let text = format!("{}{nl}", kept.join(nl).trim_end());
                match std::fs::write(profile, text) {
                    Ok(()) => touched = true,
                    Err(e) => failed.push(format!("{} ({e})", profile.display())),
                }
            }
            if !failed.is_empty() {
                return Err(format!(
                    "could not take meadow out of {}, which still source {}, so it is kept: \
                     take the lines after `{MARK}` out yourself, then delete it",
                    failed.join(", "),
                    env.display()
                ));
            }
            if super::super::is_env_file(&env) {
                let _ = std::fs::remove_file(&env);
            }
            Ok(touched)
        }
    }

    pub use imp::{add, remove};

    /// What a test changes in place of the real `PATH`: on Windows a user
    /// `Path` value kept here rather than the registry, and elsewhere the
    /// profiles in a scratch home directory rather than `$HOME`'s. Each test
    /// runs on a thread of its own, and so has its own; one that changes the
    /// `PATH` without having set it up fails, rather than reach the real one.
    #[cfg(test)]
    pub(crate) mod fake {
        use std::cell::RefCell;
        use std::ffi::OsString;
        use std::path::{Path, PathBuf};

        thread_local! {
            static USER_PATH: RefCell<Option<String>> = const { RefCell::new(None) };
            static SHELL_HOME: RefCell<Option<(PathBuf, Option<OsString>)>> =
                const { RefCell::new(None) };
        }

        /// Stand in for the user's `PATH` on this thread, from now on: the
        /// user `Path` is `path`, and the profiles are those in `home`, for
        /// the login shell `shell`.
        pub(crate) fn set_up(path: &str, home: &Path, shell: Option<&str>) {
            USER_PATH.with(|p| *p.borrow_mut() = Some(path.to_string()));
            SHELL_HOME
                .with(|h| *h.borrow_mut() = Some((home.to_path_buf(), shell.map(OsString::from))));
        }

        #[cfg_attr(not(windows), allow(dead_code))]
        pub(crate) fn user_path() -> Result<String, String> {
            USER_PATH
                .with(|p| p.borrow().clone())
                .ok_or_else(|| "a test changed the PATH without `path::fake::set_up`".to_string())
        }

        #[cfg_attr(not(windows), allow(dead_code))]
        pub(crate) fn set_user_path(value: &str) {
            USER_PATH.with(|p| *p.borrow_mut() = Some(value.to_string()));
        }

        #[cfg_attr(windows, allow(dead_code))]
        pub(crate) fn shell_home() -> (PathBuf, Option<OsString>) {
            SHELL_HOME
                .with(|h| h.borrow().clone())
                .expect("a test changed the PATH without `path::fake::set_up`")
        }

        /// Whether a new shell would find `bin` on its `PATH`: on Windows,
        /// whether the user `Path` names it; elsewhere, whether the `env`
        /// beside it adds it and `.profile` sources that `env`.
        pub(crate) fn finds(bin: &Path) -> bool {
            if cfg!(windows) {
                let dir = bin.display().to_string();
                return user_path().is_ok_and(|p| {
                    p.split(';')
                        .any(|e| e.trim_end_matches(['\\', '/']).eq_ignore_ascii_case(&dir))
                });
            }
            let env = crate::env_file(bin.parent().unwrap_or(bin));
            let (home, _) = shell_home();
            let adds = std::fs::read_to_string(&env)
                .is_ok_and(|t| t.contains(&crate::sh_quote(&bin.display().to_string())));
            let sourced = std::fs::read_to_string(home.join(".profile")).is_ok_and(|t| {
                t.contains(&format!(
                    ". {}",
                    crate::sh_quote(&env.display().to_string())
                ))
            });
            adds && sourced
        }
    }
}

/// Whether `bin` is on the `PATH` after [`put_on_path`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnPath {
    /// It was not to be put there (`--no-modify-path`), or could not be.
    Not,
    /// It was there already.
    Already,
    /// It was put there just now.
    Added,
}

impl OnPath {
    /// Whether a new shell will find it, which is how the closing hint
    /// ([`closing_hint`]) reads.
    pub fn is_on(self) -> bool {
        self != OnPath::Not
    }
}

/// Whether what is done after putting a toolchain in place changes the
/// `PATH`: an install's does, and an update's only where it put the language
/// in `bin` for the first time (`first`) -- `meadowup update` in a home with
/// nothing in it installs meadow. Otherwise an update leaves the `PATH` as
/// the person left it.
pub fn changes_path(updating: bool, first: bool) -> bool {
    !updating || first
}

/// Put `bin` on the `PATH` after an install, where `modify_path` says to,
/// telling `say` what was done.
///
/// Every install runs this, whatever the language, and whether or not
/// anything was downloaded: `meadowup install idyll` in a home that has never
/// had a meadow puts `bin` on the `PATH` as `meadowup install` does, and so
/// does one that finds everything already installed.
pub fn put_on_path(bin: &Path, modify_path: bool, say: &mut dyn FnMut(toolchains::Note)) -> OnPath {
    put_on_path_with(bin, modify_path, &mut path::add, say)
}

/// [`put_on_path`], with `add` to change the `PATH` in place of
/// [`path::add`]: how the command line's use of it is tested.
pub fn put_on_path_with(
    bin: &Path,
    modify_path: bool,
    add: &mut dyn FnMut(&Path) -> Result<OnPath, String>,
    say: &mut dyn FnMut(toolchains::Note),
) -> OnPath {
    if !modify_path {
        return OnPath::Not;
    }
    match add(bin) {
        Ok(OnPath::Added) => {
            say(toolchains::Note::Info(format!(
                "added {} to your PATH",
                bin.display()
            )));
            OnPath::Added
        }
        Ok(OnPath::Already) => OnPath::Already,
        Ok(OnPath::Not) => {
            say(toolchains::Note::Warn(format!(
                "no shell profile meadowup could change sources {}, so a new shell will \
                 not find {}",
                env_file(bin.parent().unwrap_or(bin)).display(),
                bin.display()
            )));
            OnPath::Not
        }
        Err(e) => {
            say(toolchains::Note::Warn(format!(
                "could not update PATH: {e}"
            )));
            OnPath::Not
        }
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;

    #[test]
    fn a_program_earlier_on_the_path_is_found_to_hide_bins() {
        let root = scratch_dir("meadowup-hidden").unwrap();
        let (bin, other, empty) = (root.join("bin"), root.join("other"), root.join("empty"));
        for d in [&bin, &other, &empty] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(bin.join("idyll"), "ours").unwrap();
        std::fs::write(other.join("idyll"), "theirs").unwrap();
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();
        // Another earlier: it hides ours.
        assert_eq!(
            hidden_by(&path(&[&empty, &other, &bin]), &bin, "idyll"),
            Some(other.join("idyll"))
        );
        // Ours first, or alone: nothing is hidden.
        assert_eq!(hidden_by(&path(&[&bin, &other]), &bin, "idyll"), None);
        assert_eq!(hidden_by(&path(&[&empty, &bin]), &bin, "idyll"), None);
        // Ours reached by another spelling of its path is still ours.
        let dotted = bin.join("..").join("bin");
        assert_eq!(hidden_by(&path(&[&dotted, &other]), &bin, "idyll"), None);
        // None of that name at all: not this check's to say.
        assert_eq!(hidden_by(&path(&[&empty]), &bin, "idyll"), None);
    }

    #[test]
    fn a_home_follows_stable_until_it_is_told_otherwise() {
        let home = scratch_dir("meadowup-channel").unwrap();
        assert_eq!(channel(&home), Channel::Stable);
        set_channel(&home, Channel::Nightly).unwrap();
        assert_eq!(channel(&home), Channel::Nightly);
        set_channel(&home, Channel::Stable).unwrap();
        assert_eq!(channel(&home), Channel::Stable);
    }

    #[test]
    fn a_version_is_its_tag_with_or_without_the_v() {
        assert_eq!(tag_for("0.2.0"), "v0.2.0");
        assert_eq!(tag_for("v0.2.0"), "v0.2.0");
        assert_eq!(tag_for("nightly"), "nightly");
    }

    #[test]
    fn what_is_recorded_is_read_back() {
        let home = scratch_dir("meadowup-prov").unwrap();
        assert_eq!(provenance(&home), None, "nothing recorded yet");

        record(&home, &Provenance::Release("v0.2.0".into())).unwrap();
        assert_eq!(
            provenance(&home),
            Some(Provenance::Release("v0.2.0".into()))
        );

        record(&home, &Provenance::Local).unwrap();
        assert_eq!(provenance(&home), Some(Provenance::Local));
    }

    #[test]
    fn a_record_with_a_name_reads_back_and_reads_as_before_to_an_older_reader() {
        let home = scratch_dir("meadowup-named").unwrap();
        let file = provenance_file(&home);
        let rec = Record {
            provenance: Provenance::Release("nightly".into()),
            name: Some("nightly 2026-11-28 84c9bd8".into()),
            whole: true,
        };
        write_record(&file, &rec).unwrap();
        assert_eq!(read_record(&file), Some(rec));
        // What an older meadowup reads of it: the first line, and `whole`.
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().next(), Some("release nightly"));
        assert!(recorded_whole(&home));
        assert_eq!(
            provenance(&home),
            Some(Provenance::Release("nightly".into()))
        );
    }

    #[test]
    fn a_record_an_older_meadowup_wrote_does_not_say_all_of_it_is_here() {
        let home = scratch_dir("meadowup-whole").unwrap();
        assert!(!recorded_whole(&home));
        std::fs::write(
            provenance_file(&home),
            "release v0.5.0\n# Written by meadowup: where the installed toolchain came from.\n",
        )
        .unwrap();
        assert_eq!(
            provenance(&home),
            Some(Provenance::Release("v0.5.0".into()))
        );
        assert!(!recorded_whole(&home));
        record(&home, &Provenance::Release("v0.6.0".into())).unwrap();
        assert!(recorded_whole(&home));
        assert_eq!(
            provenance(&home),
            Some(Provenance::Release("v0.6.0".into()))
        );
    }
}

#[cfg(test)]
mod home_tests {
    use super::*;
    use std::ffi::OsString;

    fn abs(p: &str) -> OsString {
        let base = std::env::temp_dir();
        base.join(p).into_os_string()
    }

    #[test]
    fn an_empty_or_relative_home_is_refused_rather_than_the_current_directory() {
        let user = Some(abs("someone"));
        let err = home_from(Some(OsString::new()), user.clone()).unwrap_err();
        assert!(err.contains("MEADOW_HOME is set, but empty"), "{err}");
        let err = home_from(Some("relative/home".into()), user.clone()).unwrap_err();
        assert!(err.contains("not an absolute path"), "{err}");
        let err = home_from(Some(".".into()), user.clone()).unwrap_err();
        assert!(err.contains("not an absolute path"), "{err}");
        // No home directory to go by is refused too, not `./.meadow`.
        let err = home_from(None, None).unwrap_err();
        assert!(err.contains("set MEADOW_HOME"), "{err}");
        let err = home_from(None, Some("".into())).unwrap_err();
        assert!(err.contains("set MEADOW_HOME"), "{err}");

        assert_eq!(
            home_from(Some(abs("mh")), user.clone()).unwrap(),
            PathBuf::from(abs("mh"))
        );
        assert_eq!(
            home_from(None, user).unwrap(),
            PathBuf::from(abs("someone")).join(".meadow")
        );
    }

    #[test]
    fn a_scratch_directory_is_new_unguessable_and_private() {
        let a = scratch_dir("meadowup-private").unwrap();
        let b = scratch_dir("meadowup-private").unwrap();
        assert_ne!(*a, *b);
        let name = a.file_name().unwrap().to_string_lossy().to_string();
        let suffix = name.strip_prefix("meadowup-private-").unwrap();
        assert_eq!(suffix.len(), 32, "{name}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&*a).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        let path = a.to_path_buf();
        drop(a);
        assert!(!path.exists());
    }

    #[test]
    fn a_home_is_changed_by_one_meadowup_at_a_time() {
        let home = scratch_dir("meadowup-lock").unwrap();
        let held = lock(&home, false).unwrap();
        assert!(held.warning.is_none());
        let err = lock(&home, false).unwrap_err();
        assert!(err.contains("another meadowup is changing"), "{err}");
        drop(held);
        // Let go of, it is there to take again.
        let again = lock(&home, false).unwrap();
        drop(again);
    }

    #[test]
    fn a_lock_let_go_of_is_free_while_a_copy_of_its_file_is_still_open() {
        let home = scratch_dir("meadowup-lock-shared").unwrap();
        let held = lock(&home, false).unwrap();
        // What a child another thread is starting holds until it has
        // started: the same open file.
        let shared = held.file.as_ref().unwrap().try_clone().unwrap();
        drop(held);
        let again = lock(&home, false);
        drop(shared);
        assert!(again.is_ok(), "{again:?}");
    }

    #[test]
    fn only_an_install_makes_a_home_that_is_not_there() {
        let base = scratch_dir("meadowup-lock-new").unwrap();
        let mistyped = base.join("not-a-home");
        let err = lock(&mistyped, false).unwrap_err();
        assert!(err.contains("is MEADOW_HOME right?"), "{err}");
        assert!(!mistyped.exists(), "a home was made");
        lock(&mistyped, true).unwrap();
        assert!(mistyped.join(LOCK).is_file());
    }

    #[test]
    fn a_file_system_that_cannot_lock_is_warned_of_and_used() {
        let home = scratch_dir("meadowup-lock-nfs").unwrap();
        let file = std::fs::File::create(home.join(LOCK)).unwrap();
        // NFS without its lock daemon: ENOLCK, which is not `Unsupported`.
        let nolck = std::io::Error::other("No locks available (os error 37)");
        let held = locked(
            file,
            Err(std::fs::TryLockError::Error(nolck)),
            &home.join(LOCK),
            &home,
        )
        .unwrap();
        let said = held.warning.clone().unwrap();
        assert!(said.contains("No locks available"), "{said}");
        let file = std::fs::File::create(home.join(LOCK)).unwrap();
        let err = locked(
            file,
            Err(std::fs::TryLockError::WouldBlock),
            &home.join(LOCK),
            &home,
        )
        .unwrap_err();
        assert!(err.contains("another meadowup"), "{err}");
    }

    #[test]
    fn a_download_is_unpacked_in_the_home_not_a_shared_directory() {
        let home = scratch_dir("meadowup-scratch-home").unwrap();
        let a = scratch_in(&home, "meadowup-install").unwrap();
        assert_eq!(a.parent(), Some(home.join(SCRATCH).as_path()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode();
            assert_eq!(mode(&home.join(SCRATCH)) & 0o077, 0);
            assert_eq!(mode(&a) & 0o077, 0);
        }
        drop(a);
        assert_eq!(std::fs::read_dir(home.join(SCRATCH)).unwrap().count(), 0);
        // A scratch directory that is a link, or not a directory, is refused.
        let other = scratch_dir("meadowup-scratch-file").unwrap();
        std::fs::write(other.join(SCRATCH), "x").unwrap();
        assert!(scratch_in(&other, "meadowup-install").is_err());
        #[cfg(unix)]
        {
            let linked = scratch_dir("meadowup-scratch-link").unwrap();
            let target = scratch_dir("meadowup-scratch-target").unwrap();
            std::os::unix::fs::symlink(&*target, linked.join(SCRATCH)).unwrap();
            let err = scratch_in(&linked, "meadowup-install").unwrap_err();
            assert!(err.contains("not a directory of meadowup's own"), "{err}");
        }
    }
    #[test]
    fn a_home_named_with_a_trailing_separator_is_the_home_without_it() {
        let user = Some(abs("someone"));
        let with = format!(
            "{}{}",
            abs("mh").to_string_lossy(),
            std::path::MAIN_SEPARATOR
        );
        let home = home_from(Some(with.into()), user.clone()).unwrap();
        assert_eq!(home, PathBuf::from(abs("mh")));
        assert!(!home.to_string_lossy().ends_with(std::path::MAIN_SEPARATOR));
        let twice = format!(
            "{}{}{}",
            abs("mh").to_string_lossy(),
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        );
        assert_eq!(
            home_from(Some(twice.into()), user).unwrap(),
            PathBuf::from(abs("mh"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_path_is_shown_without_the_verbatim_prefix_where_it_can_be() {
        assert_eq!(
            simplified(Path::new(r"\\?\D:\meadow\home")),
            PathBuf::from(r"D:\meadow\home")
        );
        assert_eq!(
            simplified(Path::new(r"\\?\UNC\server\share\home")),
            PathBuf::from(r"\\server\share\home")
        );
        assert_eq!(
            simplified(Path::new(r"D:\meadow\home")),
            PathBuf::from(r"D:\meadow\home")
        );
        // A name Windows would read otherwise without the prefix keeps it.
        assert_eq!(
            simplified(Path::new(r"\\?\D:\meadow\con")),
            PathBuf::from(r"\\?\D:\meadow\con")
        );
    }
    #[cfg(windows)]
    #[test]
    fn a_home_with_a_name_windows_drops_the_end_of_is_refused() {
        for bad in ["mh\\bad \\home", "mh\\dotted.\\home", "mh\\end "] {
            let dir = format!("{}\\{bad}", std::env::temp_dir().display());
            let err = home_from(Some(dir.clone().into()), None).unwrap_err();
            assert!(err.contains("ends in"), "{dir}: {err}");
        }
    }
}

#[cfg(test)]
mod put_on_path_tests {
    use super::path::fake;
    use super::*;

    fn said(notes: &[toolchains::Note]) -> String {
        notes
            .iter()
            .map(|n| format!("{n:?}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn bin_is_put_on_the_path_once_and_found_by_a_new_shell() {
        let user = scratch_dir("meadowup-on-path").unwrap();
        let home = user.join(".meadow");
        let bin = bin_dir(&home);
        std::fs::create_dir_all(&bin).unwrap();
        let theirs = r"%JAVA_HOME%\bin;C:\Windows";
        fake::set_up(theirs, &user, Some("/bin/sh"));
        let mut notes = Vec::new();

        // Not asked to: nothing changes.
        assert_eq!(
            put_on_path(&bin, false, &mut |n| notes.push(n)),
            OnPath::Not
        );
        assert!(!fake::finds(&bin));
        assert!(notes.is_empty());

        assert_eq!(
            put_on_path(&bin, true, &mut |n| notes.push(n)),
            OnPath::Added
        );
        assert!(fake::finds(&bin));
        assert!(said(&notes).contains("to your PATH"), "{}", said(&notes));
        if cfg!(windows) {
            // What was there is kept as it was, `%VARS%` and all.
            let now = fake::user_path().unwrap();
            assert!(now.starts_with(theirs), "{now}");
        }

        notes.clear();
        assert_eq!(
            put_on_path(&bin, true, &mut |n| notes.push(n)),
            OnPath::Already
        );
        assert!(notes.is_empty(), "{}", said(&notes));
        assert!(fake::finds(&bin));

        // Taken off it, as `uninstall` does.
        assert!(path::remove(&bin).unwrap());
        assert!(!fake::finds(&bin));
        if cfg!(windows) {
            assert_eq!(fake::user_path().unwrap(), theirs);
        }
    }
}

#[cfg(all(test, not(windows)))]
mod unix_path_tests {
    use super::path::imp::{add_for, made_in, profiles_in, remove_for, sources_env};
    use super::{Scratch, bin_dir, env_file, scratch_dir};

    /// A pretend home directory, with the profiles that exist in it named.
    fn home(which: &str, existing: &[&str]) -> Scratch {
        let dir = scratch_dir(&format!("meadowup-path-{which}")).unwrap();
        for name in existing {
            std::fs::write(dir.join(name), "# something that was already here\n").unwrap();
        }
        dir
    }

    #[test]
    fn the_env_file_is_written_and_sourced_from_every_profile_there_is() {
        let shell_home = home("add", &[".profile", ".zshenv"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);

        assert!(add_for(&bin, &profiles, &[]).unwrap(), "nothing was added");

        // The file itself, guarding against adding the directory twice.
        let env = std::fs::read_to_string(env_file(&meadow_home)).unwrap();
        assert!(env.contains(&bin.display().to_string()), "{env}");
        assert!(
            env.contains("case"),
            "no guard against a repeated PATH: {env}"
        );

        // And a line in each profile that exists, but not in ones that do not.
        for name in [".profile", ".zshenv"] {
            let text = std::fs::read_to_string(shell_home.join(name)).unwrap();
            assert!(text.contains("# something that was already here"), "{name}");
            assert!(
                text.contains(&env_file(&meadow_home).display().to_string()),
                "{name}"
            );
        }
        assert!(
            !shell_home.join(".bashrc").exists(),
            "made a profile that did not exist"
        );
    }

    #[test]
    fn adding_twice_does_not_write_the_line_twice() {
        let shell_home = home("twice", &[".profile"]);
        let bin = bin_dir(&shell_home.join(".meadow"));
        let profiles = profiles_in(&shell_home);

        assert!(add_for(&bin, &profiles, &[]).unwrap());
        assert!(
            !add_for(&bin, &profiles, &[]).unwrap(),
            "said it added something again"
        );

        let text = std::fs::read_to_string(shell_home.join(".profile")).unwrap();
        let marker = env_file(&shell_home.join(".meadow")).display().to_string();
        assert_eq!(text.matches(&marker).count(), 1, "{text}");
    }

    #[test]
    fn with_no_profile_at_all_one_is_made() {
        // Otherwise a new shell would never find meadow.
        let shell_home = home("none", &[]);
        let bin = bin_dir(&shell_home.join(".meadow"));
        let profiles = profiles_in(&shell_home);

        assert!(
            add_for(
                &bin,
                &profiles,
                &made_in(&shell_home, Some("/bin/bash".as_ref()))
            )
            .unwrap()
        );
        assert!(shell_home.join(".profile").is_file(), "no profile was made");
        assert!(!shell_home.join(".zshenv").exists());
    }

    #[test]
    fn a_profile_is_made_beside_a_bashrc_on_the_first_add_as_on_the_second() {
        // `.bashrc` alone is read by an interactive bash and by no login
        // shell. The first add made no `.profile` then, as a profile had
        // been changed, and a second -- `meadowup install idyll` after
        // `meadowup install` -- made one, as none was left to change: a
        // home that only ever had one install was not on a login shell's
        // PATH.
        let shell_home = home("bashrc-only", &[".bashrc"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        let made = made_in(&shell_home, Some("/bin/bash".as_ref()));
        let marker = env_file(&meadow_home).display().to_string();

        assert!(add_for(&bin, &profiles, &made).unwrap());
        for name in [".bashrc", ".profile"] {
            let text = std::fs::read_to_string(shell_home.join(name)).unwrap();
            assert_eq!(text.matches(&marker).count(), 1, "{name}: {text}");
        }
        assert!(!shell_home.join(".bash_profile").exists());
        assert!(!shell_home.join(".zshenv").exists());

        // The second add finds it all there, and changes nothing.
        let before: Vec<String> = [".bashrc", ".profile"]
            .iter()
            .map(|n| std::fs::read_to_string(shell_home.join(n)).unwrap())
            .collect();
        assert!(!add_for(&bin, &profiles, &made).unwrap());
        let after: Vec<String> = [".bashrc", ".profile"]
            .iter()
            .map(|n| std::fs::read_to_string(shell_home.join(n)).unwrap())
            .collect();
        assert_eq!(after, before);

        // And taking it away takes the line out of `.bashrc`, which is as it
        // was, and the `.profile` meadowup made, which held nothing else.
        assert!(remove_for(&bin, &profiles).unwrap());
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".bashrc")).unwrap(),
            "# something that was already here\n"
        );
        assert!(
            !shell_home.join(".profile").exists(),
            "the made .profile was left"
        );
    }

    #[test]
    fn a_made_profile_that_was_written_to_since_is_kept() {
        let shell_home = home("made-then-edited", &[]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        add_for(&bin, &profiles, &made_in(&shell_home, None)).unwrap();
        let profile = shell_home.join(".profile");
        let mut text = std::fs::read_to_string(&profile).unwrap();
        text.push_str("export MINE=1\n");
        std::fs::write(&profile, &text).unwrap();
        assert!(remove_for(&bin, &profiles).unwrap());
        assert_eq!(
            std::fs::read_to_string(&profile).unwrap(),
            "export MINE=1\n"
        );
    }

    #[test]
    fn an_empty_profile_of_the_persons_own_is_kept() {
        let shell_home = home("own-empty", &[]);
        std::fs::write(shell_home.join(".profile"), "").unwrap();
        let bin = bin_dir(&shell_home.join(".meadow"));
        let profiles = profiles_in(&shell_home);
        add_for(&bin, &profiles, &made_in(&shell_home, None)).unwrap();
        assert!(remove_for(&bin, &profiles).unwrap());
        assert!(
            shell_home.join(".profile").is_file(),
            "the person's .profile was taken"
        );
    }

    #[test]
    fn zsh_as_the_login_shell_is_given_a_zshenv() {
        // zsh reads none of `.profile`, `.bash_profile` and `.bashrc`: with
        // only a `.zshrc`, as a Mac often has, a new terminal found nothing.
        let shell_home = home("zsh", &[".zshrc"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        let marker = env_file(&meadow_home).display().to_string();

        for shell in ["/bin/zsh", "/usr/local/bin/zsh"] {
            assert_eq!(
                made_in(&shell_home, Some(shell.as_ref())),
                [shell_home.join(".profile"), shell_home.join(".zshenv")]
            );
        }
        assert_eq!(
            made_in(&shell_home, Some("/bin/zsh-not".as_ref())),
            [shell_home.join(".profile")]
        );
        assert_eq!(made_in(&shell_home, None), [shell_home.join(".profile")]);

        let made = made_in(&shell_home, Some("/bin/zsh".as_ref()));
        assert!(add_for(&bin, &profiles, &made).unwrap());
        let zshenv = std::fs::read_to_string(shell_home.join(".zshenv")).unwrap();
        assert!(zshenv.contains(&marker), "{zshenv}");
        // `.zshrc` is the person's own, and is not one meadowup edits.
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".zshrc")).unwrap(),
            "# something that was already here\n"
        );
        assert!(remove_for(&bin, &profiles).unwrap());
        for made in [".zshenv", ".profile"] {
            assert!(!shell_home.join(made).exists(), "{made} was left");
        }
    }

    #[test]
    fn a_home_path_is_never_read_by_the_shell() {
        // `$(...)` in the home's path would run in every login shell, and a
        // `"` would break the profile, were the path in double quotes.
        let shell_home = home("injection", &[]);
        let meadow_home = shell_home.join(format!(
            "me$(touch {})x\"q'y",
            shell_home.join("PWNED").display()
        ));
        let bin = bin_dir(&meadow_home);
        std::fs::create_dir_all(&bin).unwrap();
        let profiles = profiles_in(&shell_home);
        assert!(add_for(&bin, &profiles, &made_in(&shell_home, None)).unwrap());
        let out = std::process::Command::new("sh")
            .args(["-lc", "printf '%s' \"$PATH\""])
            .env_clear()
            .env("HOME", &*shell_home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(
            !shell_home.join("PWNED").exists(),
            "the home's path was run"
        );
        let path = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            path.split(':').any(|d| d == bin.display().to_string()),
            "{path}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Taken out again by what removes it.
        assert!(remove_for(&bin, &profiles).unwrap());
        assert!(!shell_home.join(".profile").exists());
    }

    #[test]
    fn a_home_whose_path_has_a_colon_is_refused() {
        let shell_home = home("colon", &[".profile"]);
        let bin = bin_dir(&shell_home.join("a:b"));
        let err = add_for(&bin, &profiles_in(&shell_home), &[]).unwrap_err();
        assert!(err.contains("`:`"), "{err}");
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            "# something that was already here\n"
        );
    }

    #[test]
    fn a_home_whose_path_has_a_line_break_or_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let shell_home = home("unholdable", &[".profile"]);
        let odd = std::ffi::OsStr::from_bytes(b"caf\xe9");
        for (home, said) in [
            (shell_home.join("a\nb"), "line break"),
            (shell_home.join("a\rb"), "line break"),
            (shell_home.join(odd), "UTF-8"),
        ] {
            let bin = bin_dir(&home);
            let err =
                add_for(&bin, &profiles_in(&shell_home), &made_in(&shell_home, None)).unwrap_err();
            assert!(err.contains(said), "{err}");
            assert!(!env_file(&home).exists());
        }
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            "# something that was already here\n"
        );
    }

    #[test]
    fn only_a_line_that_sources_this_env_is_this_homes() {
        let env = std::path::Path::new("/s/q/env");
        assert!(sources_env(". '/s/q/env'", env));
        assert!(
            sources_env("  . \"/s/q/env\"  ", env),
            "as meadowup wrote it before"
        );
        // Another home's, whose path ends with this one's.
        assert!(!sources_env(". '/s/p/s/q/env'", env));
        assert!(!sources_env(". \"/s/p/s/q/env\"", env));
        assert!(!sources_env("# . '/s/q/env'", env));
        assert!(!sources_env(". '/s/q/env' && rm -rf ~", env));
    }

    #[test]
    fn a_home_inside_another_homes_path_is_told_apart_from_it() {
        // B's path ends with A's: B = <S>/p<S>/q, A = <S>/q.
        let shell_home = home("nested", &[".profile"]);
        let s = shell_home.display().to_string();
        let a = shell_home.join("q");
        let b = std::path::PathBuf::from(format!("{s}/p{s}/q"));
        let profiles = profiles_in(&shell_home);
        assert!(add_for(&bin_dir(&b), &profiles, &[]).unwrap());
        // A is added, not taken to be there already.
        assert!(
            add_for(&bin_dir(&a), &profiles, &[]).unwrap(),
            "A was taken to be on the PATH"
        );
        let text = std::fs::read_to_string(shell_home.join(".profile")).unwrap();
        for home in [&a, &b] {
            let line = format!(". '{}'", env_file(home).display());
            assert_eq!(text.lines().filter(|l| *l == line).count(), 1, "{text}");
        }
        // Taking A away leaves B's line.
        assert!(remove_for(&bin_dir(&a), &profiles).unwrap());
        let text = std::fs::read_to_string(shell_home.join(".profile")).unwrap();
        assert!(
            text.contains(&format!(". '{}'", env_file(&b).display())),
            "{text}"
        );
        assert!(
            !text.contains(&format!(". '{}'\n", env_file(&a).display())),
            "{text}"
        );
    }

    #[test]
    fn a_made_profile_kept_as_a_link_is_written_through_not_deleted() {
        // A profile made by meadowup, then moved into the person's dotfiles
        // and linked back, as stow does.
        let shell_home = home("stowed", &[]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        add_for(&bin, &profiles, &made_in(&shell_home, None)).unwrap();
        let dotfiles = shell_home.join("dotfiles");
        std::fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("profile");
        std::fs::rename(shell_home.join(".profile"), &target).unwrap();
        std::os::unix::fs::symlink(&target, shell_home.join(".profile")).unwrap();
        assert!(remove_for(&bin, &profiles).unwrap());
        assert!(
            std::fs::symlink_metadata(shell_home.join(".profile")).is_ok(),
            "the link was deleted"
        );
        let text = std::fs::read_to_string(&target).unwrap();
        assert!(
            !text.contains(&env_file(&meadow_home).display().to_string()),
            "{text}"
        );
    }

    #[test]
    fn already_is_said_only_where_a_profile_sources_env() {
        use super::path::fake;
        use super::{OnPath, put_on_path};
        // Its only profile a link meadowup does not write through: nothing
        // sources `env`, so `bin` is not on the PATH, and is not said to be.
        let shell_home = home("not-sourced", &[]);
        let target = shell_home.join("dotfiles").join("profile");
        std::os::unix::fs::symlink(&target, shell_home.join(".profile")).unwrap();
        let bin = bin_dir(&shell_home.join(".meadow"));
        fake::set_up("", &shell_home, Some("/bin/sh"));
        let mut said = Vec::new();
        assert_eq!(put_on_path(&bin, true, &mut |n| said.push(n)), OnPath::Not);
        assert!(format!("{said:?}").contains("no shell profile"), "{said:?}");
        assert!(!target.exists());

        // With a profile that sources it, it is there already.
        let shell_home = home("sourced", &[".profile"]);
        let bin = bin_dir(&shell_home.join(".meadow"));
        fake::set_up("", &shell_home, Some("/bin/sh"));
        assert_eq!(put_on_path(&bin, true, &mut |_| {}), OnPath::Added);
        assert_eq!(put_on_path(&bin, true, &mut |_| {}), OnPath::Already);
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_that_is_a_dangling_link_is_not_made_through() {
        let shell_home = home("profile-link", &[]);
        let bin = bin_dir(&shell_home.join(".meadow"));
        let target = shell_home.join("dotfiles").join("profile");
        std::os::unix::fs::symlink(&target, shell_home.join(".profile")).unwrap();
        let made = made_in(&shell_home, None);
        add_for(&bin, &profiles_in(&shell_home), &made).unwrap();
        assert!(!target.exists(), "a file was made where the link points");
    }

    #[test]
    fn removing_leaves_the_profile_as_it_was() {
        let shell_home = home("remove", &[".profile", ".bashrc"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        let before = std::fs::read_to_string(shell_home.join(".profile")).unwrap();

        add_for(&bin, &profiles, &[]).unwrap();
        assert!(remove_for(&bin, &profiles).unwrap(), "nothing was removed");

        let after = std::fs::read_to_string(shell_home.join(".profile")).unwrap();
        assert_eq!(
            after, before,
            "the profile did not come back to what it was"
        );
        assert!(
            !env_file(&meadow_home).exists(),
            "the env file was left behind"
        );
    }

    #[test]
    fn install_and_uninstall_cycles_do_not_pile_up_blank_lines() {
        let shell_home = home("cycles", &[".profile"]);
        let bin = bin_dir(&shell_home.join(".meadow"));
        let profiles = profiles_in(&shell_home);
        let before = std::fs::read_to_string(shell_home.join(".profile")).unwrap();

        for _ in 0..3 {
            add_for(&bin, &profiles, &[]).unwrap();
            remove_for(&bin, &profiles).unwrap();
        }
        let after = std::fs::read_to_string(shell_home.join(".profile")).unwrap();
        assert_eq!(after, before, "the profile grew over repeated cycles");
    }

    #[test]
    fn removing_what_was_never_added_changes_nothing() {
        let shell_home = home("noop", &[".profile"]);
        let bin = bin_dir(&shell_home.join(".meadow"));
        let profiles = profiles_in(&shell_home);
        let before = std::fs::read_to_string(shell_home.join(".profile")).unwrap();

        assert!(!remove_for(&bin, &profiles).unwrap());
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            before
        );
    }
    #[test]
    fn removing_takes_only_the_line_meadowup_added_under_its_comment() {
        let shell_home = home("own-line", &[".profile", ".bashrc"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        // The user sources the env file from .bashrc themselves.
        let own = format!(
            "# something that was already here\n. \"{}\"\n",
            env_file(&meadow_home).display()
        );
        std::fs::write(shell_home.join(".bashrc"), &own).unwrap();
        let before = std::fs::read_to_string(shell_home.join(".profile")).unwrap();
        add_for(&bin, &profiles, &[]).unwrap();
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".bashrc")).unwrap(),
            own
        );
        remove_for(&bin, &profiles).unwrap();
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            before
        );
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".bashrc")).unwrap(),
            own,
            "the user's own line was taken"
        );
    }

    #[test]
    fn an_env_meadowup_did_not_write_is_not_replaced_nor_unsourced() {
        let shell_home = home("foreign-env", &[".profile"]);
        let meadow_home = shell_home.join(".meadow");
        std::fs::create_dir_all(&meadow_home).unwrap();
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        let env = env_file(&meadow_home);
        std::fs::write(&env, "export MYVAR=1\n").unwrap();
        let own = format!("# mine\n. \"{}\"\n", env.display());
        std::fs::write(shell_home.join(".profile"), &own).unwrap();

        let err = add_for(&bin, &profiles, &[]).unwrap_err();
        assert!(err.contains("meadowup did not write it"), "{err}");
        assert_eq!(std::fs::read_to_string(&env).unwrap(), "export MYVAR=1\n");
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            own
        );

        assert!(!remove_for(&bin, &profiles).unwrap());
        assert_eq!(std::fs::read_to_string(&env).unwrap(), "export MYVAR=1\n");
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            own
        );
    }

    #[test]
    fn an_env_that_is_a_link_is_not_written_through() {
        let shell_home = home("env-link", &[".profile"]);
        let meadow_home = shell_home.join(".meadow");
        std::fs::create_dir_all(&meadow_home).unwrap();
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        let dotfiles = shell_home.join("dotfiles");
        std::fs::create_dir_all(&dotfiles).unwrap();

        // A dangling link: following it would make a file in the dotfiles.
        let target = dotfiles.join("env");
        std::os::unix::fs::symlink(&target, env_file(&meadow_home)).unwrap();
        let err = add_for(&bin, &profiles, &[]).unwrap_err();
        assert!(err.contains("link"), "{err}");
        assert!(!target.exists(), "a file was made where the link points");

        // A link to another home's env, which meadowup wrote.
        std::fs::remove_file(env_file(&meadow_home)).unwrap();
        let other = shell_home.join("other-home");
        add_for(&bin_dir(&other), &[], &[]).unwrap();
        let theirs = std::fs::read_to_string(env_file(&other)).unwrap();
        std::os::unix::fs::symlink(env_file(&other), env_file(&meadow_home)).unwrap();
        assert!(add_for(&bin, &profiles, &[]).is_err());
        assert_eq!(std::fs::read_to_string(env_file(&other)).unwrap(), theirs);
    }
    #[test]
    fn a_profile_that_cannot_be_written_does_not_stop_the_others() {
        use std::os::unix::fs::PermissionsExt;
        let shell_home = home("read-only", &[".profile", ".bashrc"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        add_for(&bin, &profiles, &[]).unwrap();
        let ro = shell_home.join(".profile");
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().append(true).open(&ro).is_ok() {
            crate::skipped("no permission stops what runs as root");
            return;
        }
        let err = remove_for(&bin, &profiles).unwrap_err();
        assert!(err.contains(".profile"), "{err}");
        let marker = env_file(&meadow_home).display().to_string();
        assert!(
            !std::fs::read_to_string(shell_home.join(".bashrc"))
                .unwrap()
                .contains(&marker),
            "the profile after it was left"
        );
        assert!(
            env_file(&meadow_home).is_file(),
            "env was taken while a profile still sources it"
        );
    }

    #[test]
    fn a_profile_that_cannot_be_read_keeps_env() {
        use std::os::unix::fs::PermissionsExt;
        let shell_home = home("unreadable", &[".profile", ".zshenv"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        add_for(&bin, &profiles, &[]).unwrap();
        let hidden = shell_home.join(".zshenv");
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&hidden).is_ok() {
            crate::skipped("no permission stops what runs as root");
            return;
        }
        let err = remove_for(&bin, &profiles).unwrap_err();
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(err.contains(".zshenv"), "{err}");
        assert!(
            env_file(&meadow_home).is_file(),
            "env was taken while a profile that could not be read may source it"
        );
    }

    #[test]
    fn a_profile_that_is_not_utf8_and_names_env_keeps_it() {
        let shell_home = home("not-utf8", &[".profile"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        add_for(&bin, &profiles, &[]).unwrap();
        let profile = shell_home.join(".profile");
        let mut bytes = b"# caf\xe9\n".to_vec();
        bytes.extend(std::fs::read(&profile).unwrap());
        std::fs::write(&profile, &bytes).unwrap();
        let err = remove_for(&bin, &profiles).unwrap_err();
        assert!(err.contains("not UTF-8"), "{err}");
        assert!(env_file(&meadow_home).is_file());
        assert_eq!(
            std::fs::read(&profile).unwrap(),
            bytes,
            "the profile was changed"
        );
    }

    #[test]
    fn a_profile_with_crlf_line_endings_keeps_them() {
        let shell_home = home("crlf", &[]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        let before = "# mine\r\nexport A=1\r\n";
        std::fs::write(shell_home.join(".profile"), before).unwrap();
        add_for(&bin, &profiles, &[]).unwrap();
        remove_for(&bin, &profiles).unwrap();
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            before
        );
    }

    #[test]
    fn with_an_env_meadowup_did_not_write_no_profile_is_changed() {
        let shell_home = home("foreign-env-pair", &[".profile"]);
        let meadow_home = shell_home.join(".meadow");
        let bin = bin_dir(&meadow_home);
        let profiles = profiles_in(&shell_home);
        add_for(&bin, &profiles, &[]).unwrap();
        // The env is someone else's now: the line meadowup added sources
        // what is theirs, and is left.
        std::fs::write(env_file(&meadow_home), "export MYVAR=1\n").unwrap();
        let before = std::fs::read_to_string(shell_home.join(".profile")).unwrap();
        assert!(!remove_for(&bin, &profiles).unwrap());
        assert_eq!(
            std::fs::read_to_string(shell_home.join(".profile")).unwrap(),
            before
        );
    }
}

#[cfg(all(test, windows))]
mod windows_path_tests {
    use super::path::imp::{entries, eq_path};

    #[test]
    fn path_entries_skip_empties() {
        let got: Vec<&str> = entries(r"C:\a;;C:\b;").collect();
        assert_eq!(got, vec![r"C:\a", r"C:\b"]);
    }

    #[test]
    fn path_comparison_ignores_case_and_trailing_slash() {
        assert!(eq_path(
            r"C:\Users\me\.meadow\bin",
            r"c:\users\me\.meadow\bin"
        ));
        assert!(eq_path(r"C:\a\bin\", r"C:\a\bin"));
        assert!(eq_path(r"C:\a\bin/", r"C:\a\bin"));
        assert!(!eq_path(r"C:\a\bin", r"C:\a\binary"));
    }

    #[test]
    fn unexpanded_variables_are_left_alone() {
        // The whole point of reading the registry raw: an entry like this must
        // survive an add/remove round trip untouched.
        let path = r"%JAVA_HOME%\bin;C:\Windows";
        let kept: Vec<&str> = entries(path)
            .filter(|e| !eq_path(e, r"C:\Windows"))
            .collect();
        assert_eq!(kept, vec![r"%JAVA_HOME%\bin"]);
    }

    #[test]
    fn a_directory_the_user_path_cannot_hold_is_refused_and_left_out() {
        use super::path::{add, fake};
        let user = super::scratch_dir("meadowup-path-unfit").unwrap();
        let theirs = r"C:\Windows";
        for bad in [r"D:\a;C:\evil\.meadow\bin", r"D:\a%PATH%b\.meadow\bin"] {
            fake::set_up(theirs, &user, None);
            let err = add(std::path::Path::new(bad)).unwrap_err();
            assert!(err.contains("MEADOW_HOME"), "{err}");
            assert_eq!(fake::user_path().unwrap(), theirs);
        }
        assert_eq!(
            add(std::path::Path::new(r"D:\fine\.meadow\bin")).unwrap(),
            super::OnPath::Added
        );
    }

    #[test]
    fn only_a_percent_pair_with_a_name_between_is_refused() {
        use super::path::imp::fits;
        for fine in [
            r"D:\100%\.meadow\bin",
            r"D:\a%%b\.meadow\bin",
            r"D:\a%b\.meadow\bin",
        ] {
            assert_eq!(fits(fine), Ok(()), "{fine}");
        }
        for bad in [r"D:\a%PATH%b\.meadow\bin", r"D:\%x%\bin", r"D:\a;b\bin"] {
            assert!(fits(bad).is_err(), "{bad}");
        }
    }
}

/// Say, where whoever runs the tests sees it even with the output of passing
/// tests hidden, that a test checked nothing: what it needs cannot be made
/// here (`why`), as when it is run as root, which no permission stops.
#[cfg(test)]
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn skipped(why: &str) {
    use std::io::Write;
    let test = std::thread::current()
        .name()
        .unwrap_or("a test")
        .to_string();
    let _ = writeln!(std::io::stderr(), "note: {test} checked nothing: {why}");
}
