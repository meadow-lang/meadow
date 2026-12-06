//! VS Code: each language's extension, which runs that language's server.
//!
//! The servers ship inside the toolchains -- `meadow lsp`, `idyll lsp` --
//! so a language's server is there once its toolchain is in `bin`. The
//! extensions ship beside them, as files every release carries:
//! `meadow-<version>.vsix` and `meadow-theme-<version>.vsix` in Meadow's,
//! `idyll-<version>.vsix` in Idyll's. `meadowup vscode` puts one in VS
//! Code: from the release the language's default toolchain came from, so
//! that the extension and the server it runs are of one build, or failing
//! that the newest of the channel it follows; downloaded as a toolchain
//! is, over HTTPS alone, into a directory of its own in the home's scratch
//! directory; and handed to the editor's own command line, `code
//! --install-extension`. Where there is no such command, the file is kept
//! in `~/.meadow/extensions` and what is said is how to install it by hand.

use crate::lang::Lang;
use crate::release::{LookupError, Release, Releases};
use crate::toolchains::{self, Note};
use crate::{Channel, NIGHTLY_TAG, Provenance};
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A VS Code extension a release carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extension {
    /// Whose releases carry it.
    pub lang: Lang,
    /// Its file's name before the version: `meadow` for
    /// `meadow-0.5.0.vsix`.
    pub stem: &'static str,
    /// What VS Code calls it: `publisher.name` from its `package.json`.
    pub id: &'static str,
    /// What it is, as a person reads it.
    pub what: &'static str,
}

/// Meadow's: the language client, which runs `meadow lsp`.
pub const MEADOW: Extension = Extension {
    lang: Lang::Meadow,
    stem: "meadow",
    id: "ChrisMcDearman.meadow",
    what: "the Meadow extension",
};

/// Meadow's colour theme, an extension of its own so that either can be
/// had without the other.
pub const THEME: Extension = Extension {
    lang: Lang::Meadow,
    stem: "meadow-theme",
    id: "ChrisMcDearman.meadow-theme",
    what: "the Meadow theme",
};

/// Idyll's, which runs `idyll lsp`.
pub const IDYLL: Extension = Extension {
    lang: Lang::Idyll,
    stem: "idyll",
    id: "ChrisMcDearman.idyll",
    what: "the Idyll extension",
};

/// The extension that runs `lang`'s server: a language's; a tool beside
/// one has none.
pub fn of(lang: Lang) -> Option<Extension> {
    match lang {
        Lang::Meadow => Some(MEADOW),
        Lang::Idyll => Some(IDYLL),
        Lang::MeadowFmt | Lang::IdyllFmt | Lang::Meadowup => None,
    }
}

/// The error for a tool with no extension of its own.
pub fn none_for(lang: Lang) -> String {
    let languages: Vec<&str> = Lang::all()
        .filter(|l| of(*l).is_some())
        .map(|l| l.name())
        .collect();
    format!(
        "{} has no VS Code extension of its own; the languages do: {}",
        lang.name(),
        languages.join(", ")
    )
}

/// Where an extension downloaded is kept when there is no editor command
/// to hand it to: `~/.meadow/extensions`.
pub const KEPT: &str = "extensions";

/// The version in `asset`, if it is a file of `ext`: `<stem>-<version>.vsix`,
/// the version starting with a digit -- so that `meadow-theme-0.5.0.vsix`
/// is not taken for Meadow's own.
fn version_in<'a>(ext: &Extension, asset: &'a str) -> Option<&'a str> {
    let version = asset
        .strip_prefix(ext.stem)?
        .strip_prefix('-')?
        .strip_suffix(".vsix")?;
    (version.starts_with(|c: char| c.is_ascii_digit()) && crate::valid_tag(asset))
        .then_some(version)
}

/// A version's numbers, to compare by: `0.10.0` after `0.9.1`.
fn numbers(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap_or(u64::MAX))
        .collect()
}

/// The file of `ext` among a release's `assets`: the newest, should it
/// carry more than one.
pub fn asset_in(ext: &Extension, assets: &[String]) -> Option<String> {
    assets
        .iter()
        .filter_map(|a| version_in(ext, a).map(|v| (numbers(v), a)))
        .max()
        .map(|(_, a)| a.clone())
}

/// The releases to take `lang`'s extension from, the likeliest first, as
/// tags (`None`: the newest release): the one its default toolchain was
/// installed from, so that the extension is of the build of the server it
/// runs; then the newest of the channel `lang` follows.
pub fn sources(home: &Path, lang: Lang) -> Vec<Option<String>> {
    let mut tags = Vec::new();
    if let Some(b) = toolchains::default_build(home, lang)
        && let Some(r) = &b.record
        && let Provenance::Release(tag) = &r.provenance
    {
        tags.push(Some(tag.clone()));
    }
    let channel = match toolchains::channel(home, lang) {
        Channel::Stable => None,
        Channel::Nightly => Some(NIGHTLY_TAG.to_string()),
    };
    if !tags.contains(&channel) {
        tags.push(channel);
    }
    tags
}

/// The first release of `tags` that carries `ext`, and its file; saying,
/// where it is not the first asked, why the others would not do.
fn release_with(
    releases: &dyn Releases,
    ext: &Extension,
    tags: &[Option<String>],
    say: &mut dyn FnMut(Note),
) -> Result<(Release, String), String> {
    let repo = ext.lang.repo();
    let mut why = Vec::new();
    for tag in tags {
        let release = match releases.lookup(repo, tag.as_deref()) {
            Ok(r) => r,
            Err(LookupError::Stopped) => return Err(LookupError::Stopped.to_string()),
            Err(e) => {
                why.push(e.to_string());
                continue;
            }
        };
        match release.assets.as_deref().and_then(|a| asset_in(ext, a)) {
            Some(asset) => {
                if !why.is_empty() {
                    say(Note::Info(format!(
                        "{}, so {} is taken from the {} release",
                        why.join("; "),
                        ext.what,
                        release.tag
                    )));
                }
                return Ok((release, asset));
            }
            None => why.push(format!(
                "the {} release of {repo} carries no {}-<version>.vsix",
                release.tag, ext.stem
            )),
        }
    }
    Err(format!("could not find {}: {}", ext.what, why.join("; ")))
}

/// Whether `file` is what a `.vsix` is, a zip archive, and not an error
/// page or nothing at all. VS Code reads what is in it.
fn check(file: &Path) -> Result<(), String> {
    let mut head = [0u8; 4];
    let read = std::fs::File::open(file).and_then(|mut f| {
        use std::io::Read;
        f.read_exact(&mut head)
    });
    match read {
        Ok(()) if head == *b"PK\x03\x04" => Ok(()),
        _ => Err(format!(
            "{} is not a VS Code extension (not a zip archive), so it is not installed",
            file.display()
        )),
    }
}

/// Keep the extension downloaded to `file` in `home`'s [`KEPT`], replacing
/// any of `ext` kept before; answering where it is now.
fn keep(home: &Path, ext: &Extension, file: &Path) -> Result<PathBuf, String> {
    let dir = home.join(KEPT);
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("could not make {}: {e}", dir.display())),
    }
    let meta = std::fs::symlink_metadata(&dir)
        .map_err(|e| format!("could not read {}: {e}", dir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "{} is not a directory of meadowup's own (it is a link, or a file): move it away, \
             and run this again",
            dir.display()
        ));
    }
    let name = file
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| format!("{} has no name", file.display()))?;
    for old in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if let Some(n) = old.file_name().to_str()
            && ((version_in(ext, n).is_some() && n != name) || n.starts_with(PART))
        {
            let _ = std::fs::remove_file(old.path());
        }
    }
    // Written to a name of its own, made new -- which follows no link, and
    // takes nothing that is there already -- and then renamed over the
    // name it is kept by, which replaces whatever is at that name, a link
    // included, rather than writing through it to where it points.
    let dest = dir.join(name);
    let part = dir.join(format!("{PART}{}-{name}", crate::unique()));
    let copied = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .and_then(|mut to| {
            let mut from = std::fs::File::open(file)?;
            std::io::copy(&mut from, &mut to)?;
            to.sync_all()
        })
        .and_then(|()| std::fs::rename(&part, &dest));
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&part);
        return Err(format!("could not copy it to {}: {e}", dest.display()));
    }
    Ok(dest)
}

/// What [`keep`] names a file it is still writing: `part-<unique>-<name>`,
/// still a `.vsix` to `uninstall` should one be left by a meadowup killed.
const PART: &str = "part-";

/// How to install what was kept at `files` by hand.
fn by_hand(files: &[PathBuf]) -> String {
    let mut said = format!(
        "Found no VS Code command line ({}, on the PATH or where each is usually installed). \
         To install by hand, run \"Extensions: Install from VSIX...\" from VS Code's command \
         palette and choose:",
        EDITORS.map(|(c, _)| c).join(", ")
    );
    for f in files {
        said.push_str(&format!("\n  {}", f.display()));
    }
    said
}

/// What stops the editor's command part way.
#[derive(Debug, Clone, Copy)]
pub enum Stop<'a> {
    /// Nothing but its time running out.
    Never,
    /// This flag, once set: the TUI's, where Ctrl-C is a key.
    When(&'a AtomicBool),
    /// Ctrl-C or `SIGTERM` while it runs, on Unix ([`Interrupts`]): the
    /// command line's, whose editor command is in a process group of its
    /// own, and so is not sent the terminal's Ctrl-C itself.
    OnInterrupt,
}

/// Why [`install`] did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Stopped while the editor ran: by the TUI, or on the command line by
    /// the signal `signal`. `installed`, what was installed before it was
    /// stopped, as it is said; `kept`, where the extension it was stopped
    /// installing was kept to install by hand, if it could be.
    Stopped {
        signal: Option<i32>,
        installed: Vec<String>,
        kept: Option<PathBuf>,
    },
    Failed(String),
}

impl From<String> for Failure {
    fn from(said: String) -> Failure {
        Failure::Failed(said)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Failed(said) => f.write_str(said),
            Failure::Stopped {
                signal,
                installed,
                kept,
            } => {
                for done in installed {
                    write!(f, "{done}; then ")?;
                }
                match signal {
                    Some(s) => write!(f, "stopped by {}", signal_name(*s))?,
                    None => f.write_str("stopped")?,
                }
                if let Some(at) = kept {
                    write!(
                        f,
                        "; the extension is kept at {}, to install with \"Extensions: \
                         Install from VSIX...\"",
                        at.display()
                    )?;
                }
                Ok(())
            }
        }
    }
}

/// A signal, as a person knows it.
pub fn signal_name(signal: i32) -> String {
    #[cfg(unix)]
    match signal {
        libc::SIGINT => return "Ctrl-C".to_string(),
        libc::SIGTERM => return "SIGTERM".to_string(),
        _ => {}
    }
    format!("signal {signal}")
}

/// `meadowup vscode [lang] [--theme]`, once `lang`'s toolchain is in `bin`:
/// put the extension that runs its server, and with `theme` Meadow's
/// theme, into `editor`; or with no editor, keep them in the home and say
/// how to install them by hand. Answering what was done. The editor is
/// stopped as `stop` says.
pub fn install(
    home: &Path,
    releases: &dyn Releases,
    lang: Lang,
    theme: bool,
    editor: Option<&Editor>,
    stop: Stop,
    say: &mut dyn FnMut(Note),
) -> Result<String, Failure> {
    let mut wanted = vec![of(lang).ok_or_else(|| none_for(lang))?];
    if theme {
        wanted.push(THEME);
    }
    let mut said = Vec::new();
    let mut kept = Vec::new();
    for ext in &wanted {
        let repo = ext.lang.repo();
        let (release, asset) = release_with(releases, ext, &sources(home, ext.lang), say)?;
        let version = version_in(ext, &asset).unwrap_or_default().to_string();
        say(Note::Info(format!(
            "downloading {asset} from the {} release of {repo}",
            release.tag
        )));
        let (_dir, file) =
            releases.download(repo, &release.tag, &asset, &mut |d| say(Note::Download(d)))?;
        check(&file)?;
        match editor {
            Some(ed) => {
                // Signals are caught only while the editor runs: anywhere
                // else, Ctrl-C ends meadowup as it always has.
                let caught = match stop {
                    Stop::OnInterrupt => Interrupts::catch(),
                    _ => Interrupts::none(),
                };
                let flag = match stop {
                    Stop::When(flag) => Some(flag),
                    _ => caught.flag(),
                };
                let done = ed.install(&file, flag, say);
                // Read once what was there is back, so that a signal that
                // came in between is not lost.
                let signal = caught.finish();
                let stopped = signal.is_some() || flag.is_some_and(|f| f.load(Ordering::SeqCst));
                let this = format!("{} {version} installed in {}", ext.what, ed.name);
                match done {
                    // Stopped as it finished: this one is installed, and
                    // nothing more is done.
                    Ok(()) if stopped => {
                        said.push(this);
                        return Err(Failure::Stopped {
                            signal,
                            installed: said,
                            kept: None,
                        });
                    }
                    Ok(()) => {}
                    Err(_) if stopped => {
                        let kept = keep(home, ext, &file).ok();
                        return Err(Failure::Stopped {
                            signal,
                            installed: said,
                            kept,
                        });
                    }
                    // The editor's failure is said whether or not the file
                    // could be kept.
                    Err(e) => {
                        return Err(Failure::Failed(match keep(home, ext, &file) {
                            Ok(at) => format!(
                                "{e}\nIt is kept at {}: install it with \"Extensions: Install \
                                 from VSIX...\" from {}'s command palette",
                                at.display(),
                                ed.name
                            ),
                            Err(k) => {
                                format!("{e}\nNor could it be kept to install by hand: {k}")
                            }
                        }));
                    }
                }
                said.push(this);
            }
            None => {
                kept.push(keep(home, ext, &file)?);
                said.push(format!(
                    "{} {version} downloaded, from the {} release",
                    ext.what, release.tag
                ));
            }
        }
    }
    let exe = crate::bin_dir(home).join(lang.exe());
    if exe.is_file() {
        said.push(format!(
            "it runs `{} lsp`, the language server, from {}",
            lang.name(),
            exe.display()
        ));
    }
    if !kept.is_empty() {
        said.push(by_hand(&kept));
    }
    Ok(said.join("\n"))
}

/// The editors whose command line installs an extension, the one looked
/// for first first: the command, and what it is called.
pub const EDITORS: [(&str, &str); 4] = [
    ("code", "VS Code"),
    ("code-insiders", "VS Code Insiders"),
    ("codium", "VSCodium"),
    ("cursor", "Cursor"),
];

/// An editor's command line, found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    /// What it is called: `VS Code`.
    pub name: &'static str,
    /// Its whole path: on Windows, a `.cmd` file.
    pub program: PathBuf,
}

/// Where to look for an editor's command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Editors {
    /// On the `PATH`, then where each is usually installed ([`editor`]).
    System,
    /// Nowhere: there is none.
    Nowhere,
    /// In this directory alone: for a test, which must never run the VS
    /// Code of the machine it runs on.
    In(PathBuf),
}

impl Editors {
    pub fn find(&self) -> Option<Editor> {
        match self {
            Editors::System => editor(),
            Editors::Nowhere => None,
            Editors::In(dir) => find(Some(dir.as_os_str()), &[], cfg!(windows)),
        }
    }
}

/// The editor command on this machine: [`find`] in the `PATH` and where
/// each is usually installed.
pub fn editor() -> Option<Editor> {
    find(
        std::env::var_os("PATH").as_deref(),
        &usual_places(),
        cfg!(windows),
    )
}

/// The files an editor's command may be, by `command`'s name: on Windows
/// its `.cmd`, which VS Code, its Insiders build, VSCodium and Cursor each
/// put in their `bin`; the name alone elsewhere. Never an `.exe` on
/// Windows: the directory each is installed in holds the editor itself --
/// `Code.exe`, which to a file system that ignores case is `code.exe` --
/// and run, that opens a window and does not return. Nor the name alone,
/// which there is VS Code's script for a Unix shell.
fn file_names(command: &str, windows: bool) -> Vec<String> {
    if windows {
        vec![format!("{command}.cmd")]
    } else {
        vec![command.to_string()]
    }
}

/// Whether `file` is one that could be run.
fn runnable(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && executable(&m))
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_meta: &std::fs::Metadata) -> bool {
    true
}

/// The first of [`EDITORS`] to be found: in a directory of `path` -- only
/// one named by its whole path, as a relative one is wherever meadowup
/// happens to have been run -- or else among `places`, the files where
/// one is usually installed. Every program is named by its whole path, so
/// none is looked for beside meadowup, as Windows would look for a program
/// named alone.
pub fn find(path: Option<&OsStr>, places: &[PathBuf], windows: bool) -> Option<Editor> {
    let dirs: Vec<PathBuf> = path
        .map(|p| {
            std::env::split_paths(p)
                .filter(|d| d.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    for (command, name) in EDITORS {
        let names = file_names(command, windows);
        let on_path = dirs
            .iter()
            .flat_map(|d| names.iter().map(move |n| d.join(n)));
        let usual = places.iter().filter(|p| {
            p.is_absolute()
                && p.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|f| names.iter().any(|n| n == f))
        });
        if let Some(program) = on_path.chain(usual.cloned()).find(|p| runnable(p)) {
            return Some(Editor { name, program });
        }
    }
    None
}

/// Where the editors are usually installed, for one whose command is not
/// on the PATH: VS Code's installer for one user leaves it off until a new
/// login, and on macOS it is never put there unless asked.
fn usual_places() -> Vec<PathBuf> {
    let env_dir = |var: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let mut all = Vec::new();
    if cfg!(windows) {
        let local = env_dir("LOCALAPPDATA").map(|d| d.join("Programs"));
        let program_files = env_dir("ProgramFiles");
        for base in [local.clone(), program_files].into_iter().flatten() {
            all.push(base.join("Microsoft VS Code/bin/code.cmd"));
            all.push(base.join("Microsoft VS Code Insiders/bin/code-insiders.cmd"));
            all.push(base.join("VSCodium/bin/codium.cmd"));
        }
        if let Some(local) = local {
            all.push(local.join("cursor/resources/app/bin/cursor.cmd"));
        }
    } else if cfg!(target_os = "macos") {
        let mut apps = vec![PathBuf::from("/Applications")];
        apps.extend(env_dir("HOME").map(|h| h.join("Applications")));
        for base in apps {
            all.push(base.join("Visual Studio Code.app/Contents/Resources/app/bin/code"));
            all.push(base.join("VSCodium.app/Contents/Resources/app/bin/codium"));
            all.push(base.join("Cursor.app/Contents/Resources/app/bin/cursor"));
        }
        all.push(PathBuf::from("/opt/homebrew/bin/code"));
        all.push(PathBuf::from("/usr/local/bin/code"));
    } else {
        for p in [
            "/usr/share/code/bin/code",
            "/snap/bin/code",
            "/usr/local/bin/code",
            "/usr/share/codium/bin/codium",
            "/snap/bin/codium",
        ] {
            all.push(PathBuf::from(p));
        }
    }
    all
}

/// Whether `arg` can be handed to a batch file without `cmd.exe` reading
/// anything in it as its own. Rust quotes what it hands a `.cmd` for
/// `cmd.exe`, but what is handed to one here is only ever a path meadowup
/// made, and one that holds anything `cmd.exe` might expand or end a line
/// at is not handed over at all.
fn safe_for_batch(arg: &OsStr) -> bool {
    arg.to_str()
        .is_some_and(|s| !s.contains(['"', '%', '!', '^', '\r', '\n', '\0']))
}

impl Editor {
    fn is_batch(&self) -> bool {
        self.program
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
    }

    /// Run it with `args`, answering what it wrote to its standard output.
    /// Its standard input is nothing: it is never waited on for a key. Nor
    /// is it waited on for longer than `limit`, or once `cancel` is set:
    /// then it is stopped, with what it started ([`stop`]).
    fn run(
        &self,
        args: &[&OsStr],
        limit: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<String, String> {
        if self.is_batch() && !args.iter().all(|a| safe_for_batch(a)) {
            return Err(format!(
                "a path handed to {} holds a character cmd.exe would read as its own",
                self.program.display()
            ));
        }
        let mut cmd = Command::new(&self.program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A group of its own, to be stopped as one: VS Code's `code` is a
        // script that starts the program that does the work.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not run {}: {e}", self.program.display()))?;
        // Everything it starts, to be stopped with it -- even once it has
        // exited itself and left them running. On Windows this is the
        // moment after it starts, in which what it starts is not caught: a
        // `.cmd` starts nothing that soon.
        let tree = Tree::of(&child);
        // Caught by the command line's Ctrl-C, its group is ended by the
        // signal itself, at once ([`Interrupts`]).
        let _ended_by_signal = SignalEnds::group_of(&child, cancel);
        // What it writes, read as it is written, and handed over when each
        // pipe closes: when it, and everything it started, has let go of it.
        let (tx, rx) = mpsc::channel::<(usize, Vec<u8>)>();
        let drain = |i: usize, pipe: Option<Box<dyn Read + Send>>| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut all = Vec::new();
                if let Some(mut p) = pipe {
                    let _ = p.read_to_end(&mut all);
                }
                let _ = tx.send((i, all));
            });
        };
        drain(0, child.stdout.take().map(|p| Box::new(p) as _));
        drain(1, child.stderr.take().map(|p| Box::new(p) as _));
        drop(tx);
        let deadline = Instant::now() + limit;
        let stopped = || cancel.is_some_and(|c| c.load(Ordering::SeqCst));
        let give_up = |child: &mut std::process::Child, stopped: bool| {
            tree.stop(child);
            // What it started may hold its output open still, should it
            // have escaped: what reads that is left, and ends when it does.
            if stopped {
                "stopped".to_string()
            } else {
                format!(
                    "{} did not finish in {} seconds, so it was stopped",
                    self.program.display(),
                    limit.as_secs()
                )
            }
        };
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    let s = stopped();
                    if s || Instant::now() >= deadline {
                        return Err(give_up(&mut child, s));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    tree.stop(&mut child);
                    let program = self.program.display();
                    return Err(format!("could not wait for {program}: {e}"));
                }
            }
        };
        // It has exited; what it started may not have, and may hold its
        // output open. Waited for under the same limit.
        let mut got: [Option<Vec<u8>>; 2] = [None, None];
        while got.iter().any(Option::is_none) {
            let s = stopped();
            let left = deadline.saturating_duration_since(Instant::now());
            if s || left.is_zero() {
                return Err(give_up(&mut child, s));
            }
            match rx.recv_timeout(left.min(Duration::from_millis(50))) {
                Ok((i, bytes)) => got[i] = Some(bytes),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let [stdout, stderr] = got;
        let out = std::process::Output {
            status,
            stdout: stdout.unwrap_or_default(),
            stderr: stderr.unwrap_or_default(),
        };
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let said = [stderr.trim(), stdout.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            return Err(format!(
                "{} failed ({}){}",
                self.program.display(),
                out.status,
                if said.is_empty() {
                    String::new()
                } else {
                    format!(": {}", crate::ui::printable(&said))
                }
            ));
        }
        Ok(stdout)
    }

    /// `code --install-extension <vsix> --force`, saying what it says.
    /// Stopped after [`INSTALL_LIMIT`], or once `cancel` is set.
    pub fn install(
        &self,
        vsix: &Path,
        cancel: Option<&AtomicBool>,
        say: &mut dyn FnMut(Note),
    ) -> Result<(), String> {
        let args = [
            OsStr::new("--install-extension"),
            vsix.as_os_str(),
            OsStr::new("--force"),
        ];
        let said = crate::ui::printable(&self.run(&args, INSTALL_LIMIT, cancel)?);
        for line in said.lines().map(str::trim).filter(|l| !l.is_empty()) {
            say(Note::Info(line.to_string()));
        }
        Ok(())
    }

    /// `code --list-extensions --show-versions`: each extension installed,
    /// and its version. Stopped after [`LIST_LIMIT`], or once `cancel` is
    /// set.
    pub fn list(&self, cancel: Option<&AtomicBool>) -> Result<Vec<(String, String)>, String> {
        let args = [
            OsStr::new("--list-extensions"),
            OsStr::new("--show-versions"),
        ];
        Ok(listed(&self.run(&args, LIST_LIMIT, cancel)?))
    }
}

/// How long `code --install-extension` is given. In WSL, `code` may fetch
/// VS Code's server for it before it answers.
pub const INSTALL_LIMIT: Duration = Duration::from_secs(120);

/// How long `code --list-extensions` is given: what it says is only shown.
pub const LIST_LIMIT: Duration = Duration::from_secs(30);

/// An editor's command and everything it starts, to be stopped as one:
/// `code.cmd` runs the editor's own program, and VS Code's `code` for a
/// Unix shell is a script that does, and stopping the command alone would
/// leave that running. On Unix, the process group [`Editor::run`] gives
/// it, which outlives it while anything in it runs; on Windows, a job
/// object, which holds what it starts even once it has exited.
struct Tree {
    #[cfg(windows)]
    job: Option<job::Job>,
    #[cfg(windows)]
    pid: u32,
    #[cfg(unix)]
    group: libc::pid_t,
}

#[cfg(all(test, windows))]
thread_local! {
    /// For a test: make no job, as where the system will not, so that the
    /// way it is stopped then is what is tested.
    pub(crate) static NO_JOB: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Tree {
    fn of(child: &std::process::Child) -> Tree {
        #[cfg(all(test, windows))]
        let no_job = NO_JOB.with(|n| n.get());
        #[cfg(all(not(test), windows))]
        let no_job = false;
        Tree {
            #[cfg(windows)]
            job: if no_job {
                None
            } else {
                job::Job::holding(child)
            },
            #[cfg(windows)]
            pid: child.id(),
            // The group's id is its first member's, which a group in use
            // keeps from being given to anything else.
            #[cfg(unix)]
            group: child.id() as libc::pid_t,
        }
    }

    /// Stop it all, and wait for the command itself.
    fn stop(&self, child: &mut std::process::Child) {
        // Without a job, what it started while it still runs, with the
        // system's own `taskkill`, by its whole path. A known limit: once
        // the command itself has exited, `taskkill /T` no longer finds
        // what it started, which is then left; only a job reaches that.
        #[cfg(windows)]
        match &self.job {
            Some(job) => job.terminate(),
            None => {
                if let Ok(taskkill) = crate::release::tool("taskkill") {
                    let _ = Command::new(taskkill)
                        .args(["/T", "/F", "/PID", &self.pid.to_string()])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
        }
        #[cfg(unix)]
        // SAFETY: a signal sent to a process group; nothing is borrowed.
        unsafe {
            libc::killpg(self.group, libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
    };

    /// A job object of this process's own.
    pub struct Job(HANDLE);

    impl Job {
        /// A new job holding `child`, and so what it starts from now on;
        /// `None` where the system would not make one, or put it in one.
        pub fn holding(child: &std::process::Child) -> Option<Job> {
            // SAFETY: an unnamed job with default security; the handle is
            // this struct's own, closed when it is dropped, and `child`'s
            // handle is valid for as long as `child` is.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                if AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Job(job))
            }
        }

        /// End every process in it.
        pub fn terminate(&self) {
            // SAFETY: the handle is this struct's own, and open.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: as above; closing it ends nothing, as it is not asked
            // to kill on close.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Ctrl-C and `SIGTERM`, caught for as long as this is held, on Unix: for
/// the command line, while the editor's command runs in a process group
/// of its own -- and so is not sent the terminal's Ctrl-C itself -- that
/// it, and all it started, is stopped ([`Editor::run`]) before meadowup
/// ends.
///
/// Each signal is caught once only (`SA_RESETHAND`, which is per signal):
/// the second Ctrl-C, or the second `SIGTERM`, is the system's to act on,
/// and ends meadowup. So the first ends the editor's process group itself,
/// in the handler, at once ([`SignalEnds`]): a second close behind it
/// would otherwise end meadowup before it had. What was there before is
/// put back when this is dropped or [finished](Interrupts::finish); a
/// signal that was being ignored is left ignored, and not caught. On
/// Windows nothing is caught: Ctrl-C reaches every program at the console.
pub struct Interrupts {
    #[cfg(unix)]
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

#[cfg(unix)]
static CAUGHT: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
#[cfg(unix)]
static STOP: AtomicBool = AtomicBool::new(false);
/// The process group of the editor's command running under [`Interrupts`],
/// or 0: what a signal caught ends.
#[cfg(unix)]
static EDITOR_GROUP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn on_signal(signal: libc::c_int) {
    // Atomic loads and stores, and `kill`, are all async-signal-safe.
    CAUGHT.store(signal, Ordering::SeqCst);
    STOP.store(true, Ordering::SeqCst);
    let group = EDITOR_GROUP.load(Ordering::SeqCst);
    if group > 0 {
        // SAFETY: a signal to a process group.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    }
}

/// While held, the editor's command's process group is the one a signal
/// caught by [`Interrupts`] ends -- where `cancel` is their flag, so that
/// only the command line's run is, and never a TUI's or a test's.
struct SignalEnds {
    #[cfg(unix)]
    registered: bool,
}

impl SignalEnds {
    #[cfg(unix)]
    fn group_of(child: &std::process::Child, cancel: Option<&AtomicBool>) -> SignalEnds {
        let registered = cancel.is_some_and(|c| std::ptr::eq(c, &STOP));
        if registered {
            // Its group's id is its own ([`Editor::run`]).
            EDITOR_GROUP.store(child.id() as i32, Ordering::SeqCst);
        }
        SignalEnds { registered }
    }

    #[cfg(not(unix))]
    fn group_of(_child: &std::process::Child, _cancel: Option<&AtomicBool>) -> SignalEnds {
        SignalEnds {}
    }
}

impl Drop for SignalEnds {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.registered {
            EDITOR_GROUP.store(0, Ordering::SeqCst);
        }
    }
}

impl Interrupts {
    /// Catching nothing.
    pub fn none() -> Interrupts {
        Interrupts {
            #[cfg(unix)]
            previous: Vec::new(),
        }
    }

    /// Catch Ctrl-C and `SIGTERM` from now until this is dropped.
    #[cfg(unix)]
    pub fn catch() -> Interrupts {
        CAUGHT.store(0, Ordering::SeqCst);
        STOP.store(false, Ordering::SeqCst);
        let mut previous = Vec::new();
        for signal in [libc::SIGINT, libc::SIGTERM] {
            // SAFETY: `sigaction` with structures of this function's own;
            // the handler only stores to static atomics.
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, std::ptr::null(), &mut old) != 0
                    || old.sa_sigaction == libc::SIG_IGN
                {
                    continue;
                }
                let mut new: libc::sigaction = std::mem::zeroed();
                let handler: extern "C" fn(libc::c_int) = on_signal;
                new.sa_sigaction = handler as libc::sighandler_t;
                new.sa_flags = libc::SA_RESETHAND;
                libc::sigemptyset(&mut new.sa_mask);
                if libc::sigaction(signal, &new, &mut old) == 0 {
                    previous.push((signal, old));
                }
            }
        }
        Interrupts { previous }
    }

    #[cfg(not(unix))]
    pub fn catch() -> Interrupts {
        Interrupts::none()
    }

    /// The flag a signal caught sets, if any is being caught.
    pub fn flag(&self) -> Option<&'static AtomicBool> {
        #[cfg(unix)]
        if !self.previous.is_empty() {
            return Some(&STOP);
        }
        None
    }

    /// The signal caught so far, if one was.
    pub fn caught(&self) -> Option<i32> {
        #[cfg(unix)]
        if !self.previous.is_empty() {
            return Some(CAUGHT.load(Ordering::SeqCst)).filter(|&s| s != 0);
        }
        None
    }

    /// Put back what was there, and then answer the signal caught, if one
    /// was: read after, so that none caught in between is missed.
    pub fn finish(self) -> Option<i32> {
        #[cfg(unix)]
        let caught_any = !self.previous.is_empty();
        drop(self);
        #[cfg(unix)]
        if caught_any {
            return Some(CAUGHT.load(Ordering::SeqCst)).filter(|&s| s != 0);
        }
        None
    }
}

impl Drop for Interrupts {
    fn drop(&mut self) {
        #[cfg(unix)]
        for (signal, old) in &self.previous {
            // SAFETY: what `sigaction` answered when this was made.
            unsafe {
                libc::sigaction(*signal, old, std::ptr::null_mut());
            }
        }
    }
}

/// End this process as `signal` would have, once what it caught it for is
/// done -- so that the shell that ran it sees it was interrupted -- or
/// failing that, with the exit code a shell gives it.
pub fn end_by(signal: i32) -> ! {
    #[cfg(unix)]
    // SAFETY: the signal's own action put back, and it raised.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
    std::process::exit(128 + signal)
}

/// What `code --list-extensions --show-versions` says, read: a line for
/// each extension, `publisher.name@version` -- with nothing in it a
/// terminal would take for an escape, as it is drawn there.
fn listed(said: &str) -> Vec<(String, String)> {
    said.lines()
        .filter_map(|l| {
            let (id, version) = l.trim().split_once('@')?;
            let plain = |s: &str| crate::ui::printable(s).trim().to_string();
            Some((plain(id), plain(version)))
        })
        .collect()
}

/// The version of `ext` among what an editor has installed.
pub fn version_installed<'a>(list: &'a [(String, String)], ext: &Extension) -> Option<&'a str> {
    list.iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(ext.id))
        .map(|(_, v)| v.as_str())
}

#[cfg(test)]
pub(crate) mod tests;
