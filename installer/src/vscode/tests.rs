//! The extensions' files picked out of a release, the editor's command line
//! found, and an extension put in place -- through a fake `code` on a PATH
//! of the test's own, never the VS Code of the machine the tests run on.

use super::*;
use crate::release::Download;
use crate::toolchains::tests::{Fake, TARGET};
use crate::tui::{Finish, Op, perform};
use crate::{Scratch, scratch_dir};
use std::cell::RefCell;

const NIGHTLY: &str = "nightly 2026-11-28 84c9bd8";

fn names(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| s.to_string()).collect()
}

/// A [`Fake`]'s releases, carrying VS Code extensions too.
pub(crate) struct WithVsix<'a> {
    pub inner: &'a Fake,
    /// Each release's extensions: its repository, its tag, its files.
    pub vsix: Vec<(&'static str, &'static str, Vec<&'static str>)>,
    /// What every file downloaded holds.
    pub content: &'static [u8],
    /// What was downloaded: `repo tag file`.
    pub downloaded: RefCell<Vec<String>>,
}

impl<'a> WithVsix<'a> {
    /// Meadow's v0.5.0 and nightly, each with its extension and theme;
    /// Idyll's v0.1.0-alpha, with its extension.
    pub(crate) fn new(inner: &'a Fake) -> WithVsix<'a> {
        WithVsix {
            inner,
            vsix: vec![
                (
                    crate::REPO,
                    "v0.5.0",
                    vec!["meadow-0.5.0.vsix", "meadow-theme-0.5.0.vsix"],
                ),
                (
                    crate::REPO,
                    "nightly",
                    vec!["meadow-0.6.0.vsix", "meadow-theme-0.6.0.vsix"],
                ),
                (
                    "meadow-lang/idyll",
                    "v0.1.0-alpha",
                    vec!["idyll-0.1.0.vsix"],
                ),
            ],
            content: b"PK\x03\x04 a vsix",
            downloaded: RefCell::new(Vec::new()),
        }
    }
}

impl Releases for WithVsix<'_> {
    fn lookup(&self, repo: &str, tag: Option<&str>) -> Result<Release, LookupError> {
        let mut r = self.inner.lookup(repo, tag)?;
        if let Some((_, _, files)) = self
            .vsix
            .iter()
            .find(|(rp, t, _)| *rp == repo && *t == r.tag)
        {
            r.assets
                .get_or_insert_with(Vec::new)
                .extend(files.iter().map(|f| f.to_string()));
        }
        Ok(r)
    }

    fn fetch(
        &self,
        repo: &str,
        tag: &str,
        asset: &str,
        progress: &mut dyn FnMut(Download),
    ) -> Result<Scratch, String> {
        self.inner.fetch(repo, tag, asset, progress)
    }

    fn download(
        &self,
        repo: &str,
        tag: &str,
        asset: &str,
        progress: &mut dyn FnMut(Download),
    ) -> Result<(Scratch, PathBuf), String> {
        let listed = self
            .vsix
            .iter()
            .any(|(r, t, files)| *r == repo && *t == tag && files.contains(&asset));
        if !listed {
            return Err(format!("no {asset} in {repo} {tag}"));
        }
        self.downloaded
            .borrow_mut()
            .push(format!("{repo} {tag} {asset}"));
        progress(Download::Started(Some(self.content.len() as u64)));
        let dir = scratch_dir("meadowup-vsix").unwrap();
        let file = dir.join(asset);
        std::fs::write(&file, self.content).unwrap();
        progress(Download::Finished(self.content.len() as u64));
        Ok((dir, file))
    }
}

fn fake() -> Fake {
    let fake = Fake::new();
    fake.meadow("v0.5.0", None, true);
    fake.meadow("nightly", Some(NIGHTLY), false);
    fake.idyll(
        "v0.1.0-alpha",
        "stable 0.1.0-alpha 2026-12-03 e680379",
        None,
    );
    fake
}

pub(crate) const NO_FINISH: Finish = Finish {
    place_self: false,
    modify_path: false,
    editors: Editors::Nowhere,
    cancel: None,
};

/// Install `wanted` of `lang` into `home`, as the command line would.
fn install_toolchain(home: &Path, releases: &dyn Releases, lang: Lang, wanted: &str) {
    let op = Op::Install {
        lang,
        wanted: Some(wanted.to_string()),
    };
    perform(home, TARGET, releases, &op, NO_FINISH, &mut |_| {}).unwrap();
}

/// What a fake editor command does: write each command line it was given
/// to `calls.txt` beside it, answer `--list-extensions` with Meadow's
/// extension, and anything else as an install that worked -- or with
/// `fails`, fail. An install whose file it can open, as the editor reads
/// its arguments, it names in `found.txt`.
fn fake_editor(dir: &Path, command: &str, fails: bool) -> PathBuf {
    if cfg!(windows) {
        let file = dir.join(format!("{command}.cmd"));
        let body = if fails {
            "@echo off\r\necho %*>>\"%~dp0calls.txt\"\r\necho it went wrong 1>&2\r\nexit /b 3\r\n"
                .to_string()
        } else {
            "@echo off\r\n\
             echo %*>>\"%~dp0calls.txt\"\r\n\
             if \"%~1\"==\"--list-extensions\" (\r\n\
             echo ChrisMcDearman.Meadow@0.4.0\r\n\
             echo someone.else@1.0.0\r\n\
             exit /b 0\r\n\
             )\r\n\
             if exist \"%~2\" echo %~nx2>>\"%~dp0found.txt\"\r\n\
             echo Extension was successfully installed.\r\n"
                .to_string()
        };
        std::fs::write(&file, body).unwrap();
        file
    } else {
        let file = dir.join(command);
        let body = if fails {
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/calls.txt\"\n\
             echo it went wrong >&2\nexit 3\n"
        } else {
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/calls.txt\"\n\
             if [ \"$1\" = --list-extensions ]; then\n\
             echo ChrisMcDearman.Meadow@0.4.0\necho someone.else@1.0.0\nexit 0\nfi\n\
             if [ -f \"$2\" ]; then basename \"$2\" >> \"$(dirname \"$0\")/found.txt\"; fi\n\
             echo Extension was successfully installed.\n"
        };
        std::fs::write(&file, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    }
}

fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("calls.txt"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn each_extension_is_told_from_the_others_by_its_files_name() {
    let assets = names(&[
        "meadow-x86_64-pc-windows-msvc.zip",
        "meadow-theme-0.5.0.vsix",
        "meadow-0.5.0.vsix",
        "meadowup-x86_64.exe",
    ]);
    assert_eq!(
        asset_in(&MEADOW, &assets).as_deref(),
        Some("meadow-0.5.0.vsix")
    );
    assert_eq!(
        asset_in(&THEME, &assets).as_deref(),
        Some("meadow-theme-0.5.0.vsix")
    );
    assert_eq!(asset_in(&IDYLL, &assets), None);
    assert_eq!(
        asset_in(
            &IDYLL,
            &names(&["idyll-0.1.0.vsix", "idyll-x86_64-pc-windows-msvc.zip"])
        )
        .as_deref(),
        Some("idyll-0.1.0.vsix")
    );
    // The newest of several, by number and not by text.
    let several = names(&[
        "meadow-0.9.1.vsix",
        "meadow-0.10.0.vsix",
        "meadow-0.2.0.vsix",
    ]);
    assert_eq!(
        asset_in(&MEADOW, &several).as_deref(),
        Some("meadow-0.10.0.vsix")
    );
    // Nothing without a version, or named to reach elsewhere.
    for odd in [
        "meadow.vsix",
        "meadow-.vsix",
        "meadow-x.vsix",
        "meadow-0..1.vsix",
    ] {
        assert_eq!(asset_in(&MEADOW, &names(&[odd])), None, "{odd}");
    }
}

#[test]
fn an_extension_comes_from_its_toolchains_release_then_its_channels() {
    let fake = fake();
    let home = scratch_dir("meadowup-vscode-sources").unwrap();
    // Nothing installed: the newest release.
    assert_eq!(sources(&home, Lang::Meadow), [None]);
    install_toolchain(&home, &fake, Lang::Meadow, "nightly");
    // The nightly installed, and followed.
    assert_eq!(sources(&home, Lang::Meadow), [Some("nightly".to_string())]);
    install_toolchain(&home, &fake, Lang::Meadow, "stable");
    // A stable, and the channel's newest after it.
    assert_eq!(
        sources(&home, Lang::Meadow),
        [Some("v0.5.0".to_string()), None]
    );
    assert_eq!(sources(&home, Lang::Idyll), [None]);
}

#[test]
fn the_editor_is_found_on_the_path_by_its_whole_path_and_never_relative() {
    let dir = scratch_dir("meadowup-vscode-path").unwrap();
    let bin = dir.join("bin");
    let other = dir.join("other");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();

    assert_eq!(find(Some(&path(&[&bin])), &[], cfg!(windows)), None);
    let cursor = fake_editor(&other, "cursor", false);
    let found = find(Some(&path(&[&bin, &other])), &[], cfg!(windows)).unwrap();
    assert_eq!((found.name, &found.program), ("Cursor", &cursor));
    // `code` before any other, wherever it is on the PATH.
    let code = fake_editor(&bin, "code", false);
    let found = find(Some(&path(&[&other, &bin])), &[], cfg!(windows)).unwrap();
    assert_eq!((found.name, &found.program), ("VS Code", &code));
    // A relative directory is wherever meadowup was run from: not looked
    // in, though there is an editor there -- one that, named relative to
    // where the tests run, is found by its whole path.
    let here = std::env::current_dir().unwrap();
    // What a run of this test that was killed left there, first: each is
    // removed when the test ends, as it panics too, but not when killed.
    for e in std::fs::read_dir(&here).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("meadowup-vscode-relative-") && crate::is_scratch_name(&name) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let near = crate::new_dir_in(&here, "meadowup-vscode-relative").unwrap();
    fake_editor(&near, "code", false);
    let relative = std::env::join_paths([Path::new(near.file_name().unwrap())]).unwrap();
    assert_eq!(find(Some(&relative), &[], cfg!(windows)), None);
    assert!(find(Some(&path(&[&near])), &[], cfg!(windows)).is_some());
    // Where it is usually installed, when the PATH has none.
    let found = find(None, std::slice::from_ref(&code), cfg!(windows)).unwrap();
    assert_eq!(found.program, code);
    assert_eq!(find(None, &[dir.join("missing").join("code")], false), None);
}

#[test]
fn on_windows_the_editor_is_its_cmd_and_never_the_shell_script_beside_it() {
    let dir = scratch_dir("meadowup-vscode-windows").unwrap();
    // VS Code's bin holds both: `code`, for a Unix shell, and `code.cmd`.
    // Each runnable, as a file must be on Unix to be found at all.
    let make = |name: &str, text: &str| {
        std::fs::write(dir.join(name), text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(dir.join(name), mode).unwrap();
        }
    };
    make("code", "#!/usr/bin/env sh\n");
    let path = std::env::join_paths([&*dir]).unwrap();
    assert_eq!(find(Some(&path), &[], true), None);
    make("code.cmd", "@echo off\r\n");
    let found = find(Some(&path), &[], true).unwrap();
    assert_eq!(found.program, dir.join("code.cmd"));
    assert!(found.is_batch());
    assert_eq!(file_names("codium", true), ["codium.cmd"]);
    assert_eq!(file_names("codium", false), ["codium"]);
}

/// Make `dir/name` holding `text`, runnable, as a file must be on Unix to
/// be found at all.
fn runnable_file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let file = dir.join(name);
    std::fs::write(&file, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&file, mode).unwrap();
    }
    file
}

#[test]
fn on_windows_the_editor_itself_is_never_taken_for_its_command_line() {
    // VS Code's own directory holds `Code.exe`, which to NTFS is
    // `code.exe`; its `bin` holds `code.cmd`. With the first before the
    // second on the PATH, the editor itself would open a window and wait.
    let dir = scratch_dir("meadowup-vscode-exe").unwrap();
    let install = dir.join("Microsoft VS Code");
    let bin = install.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    runnable_file(&install, "code.exe", "MZ");
    let only_exe = std::env::join_paths([&install]).unwrap();
    assert_eq!(find(Some(&only_exe), &[], true), None);
    let cmd = runnable_file(&bin, "code.cmd", "@echo off\r\n");
    let both = std::env::join_paths([&install, &bin]).unwrap();
    assert_eq!(find(Some(&both), &[], true).unwrap().program, cmd);
}

/// Make a link at `link` to the file `to`, where this system lets a test
/// make one: Windows asks for a privilege, or developer mode.
fn file_link(to: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(to, link).is_ok();
    #[cfg(windows)]
    return std::os::windows::fs::symlink_file(to, link).is_ok();
}

#[test]
fn a_link_at_the_kept_name_is_replaced_and_not_written_through() {
    let home = scratch_dir("meadowup-vscode-keep-link").unwrap();
    let outside = scratch_dir("meadowup-vscode-keep-outside").unwrap();
    let theirs = outside.join("theirs.txt");
    std::fs::write(&theirs, "theirs").unwrap();
    std::fs::create_dir_all(home.join(KEPT)).unwrap();
    let at = home.join(KEPT).join("meadow-0.5.0.vsix");
    if !file_link(&theirs, &at) {
        eprintln!("skipped: this system will not let a test make a link to a file");
        return;
    }
    let src = scratch_dir("meadowup-vscode-keep-src").unwrap();
    let file = src.join("meadow-0.5.0.vsix");
    std::fs::write(&file, b"PK\x03\x04 new").unwrap();
    assert_eq!(keep(&home, &MEADOW, &file).unwrap(), at);
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");
    assert!(
        !std::fs::symlink_metadata(&at)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(&at).unwrap(), b"PK\x03\x04 new");
    // Nothing left of the copy on its way.
    let left: Vec<_> = std::fs::read_dir(home.join(KEPT)).unwrap().collect();
    assert_eq!(left.len(), 1);
}

#[test]
fn an_extensions_directory_that_is_a_link_is_not_kept_in() {
    let home = scratch_dir("meadowup-vscode-kept-link").unwrap();
    let outside = scratch_dir("meadowup-vscode-kept-elsewhere").unwrap();
    let link = home.join(KEPT);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&*outside, &link).unwrap();
    #[cfg(windows)]
    {
        // A junction, which anyone may make.
        let made = Command::new(crate::release::tool("cmd").unwrap())
            .arg("/c")
            .arg("mklink")
            .arg("/J")
            .arg(&link)
            .arg(&*outside)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(made.success());
    }
    let src = scratch_dir("meadowup-vscode-kept-link-src").unwrap();
    let file = src.join("meadow-0.5.0.vsix");
    std::fs::write(&file, b"PK\x03\x04").unwrap();
    let e = keep(&home, &MEADOW, &file).unwrap_err();
    assert!(e.contains("not a directory of meadowup's own"), "{e}");
    assert_eq!(std::fs::read_dir(&*outside).unwrap().count(), 0);
    let _ = crate::uninstall::remove_link(&link);
}

/// An editor command that answers nothing for half a minute, having made
/// `started` beside it.
fn slow_editor(dir: &Path) -> Editor {
    let program = if cfg!(windows) {
        runnable_file(
            dir,
            "code.cmd",
            "@echo off\r\necho.>\"%~dp0started\"\r\nping -n 30 127.0.0.1 >nul\r\n",
        )
    } else {
        runnable_file(
            dir,
            "code",
            "#!/bin/sh\n: > \"$(dirname \"$0\")/started\"\nsleep 30\n",
        )
    };
    Editor {
        name: "VS Code",
        program,
    }
}

#[test]
fn an_editor_that_does_not_answer_is_stopped_when_its_time_is_up() {
    let dir = scratch_dir("meadowup-vscode-slow").unwrap();
    let editor = slow_editor(&dir);
    let started = Instant::now();
    let e = editor
        .run(
            &[OsStr::new("--list-extensions")],
            Duration::from_millis(500),
            None,
        )
        .unwrap_err();
    assert!(e.contains("did not finish in 0 seconds"), "{e}");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn an_editor_is_stopped_once_it_is_cancelled() {
    let dir = scratch_dir("meadowup-vscode-cancel").unwrap();
    let editor = slow_editor(&dir);
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let set = cancel.clone();
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        set.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let e = editor.list(Some(&cancel)).unwrap_err();
    setter.join().unwrap();
    assert_eq!(e, "stopped");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn what_the_editor_lists_reaches_the_terminal_without_escapes() {
    let list = listed("evil.ext@1.0\x1b]0;title\x07\x1b[2J\nx\x1b[1m.y@2\n");
    for (id, version) in &list {
        assert!(!id.contains(['\x1b', '\x07']), "{id:?}");
        assert!(!version.contains(['\x1b', '\x07']), "{version:?}");
    }
    assert!(list[0].1.starts_with("1.0"), "{list:?}");
}

#[test]
fn nothing_cmd_exe_would_read_as_its_own_is_handed_to_a_batch_file() {
    for ok in [
        r"C:\Users\a b\.meadow\.tmp\x\meadow-0.5.0.vsix",
        "/home/x/y.vsix",
        "--force",
    ] {
        assert!(safe_for_batch(OsStr::new(ok)), "{ok}");
    }
    for bad in [r"C:\Users\%PATH%\x.vsix", "a\"b", "a!b", "a^b", "a\r\nb"] {
        assert!(!safe_for_batch(OsStr::new(bad)), "{bad:?}");
    }
    let batch = Editor {
        name: "VS Code",
        program: PathBuf::from("C:/x/code.cmd"),
    };
    let e = batch
        .install(Path::new("C:/100%/x.vsix"), None, &mut |_| {})
        .unwrap_err();
    assert!(e.contains("cmd.exe would read"), "{e}");
}

#[test]
fn what_the_editor_lists_is_read_by_id_whatever_its_case() {
    let list = listed("ChrisMcDearman.Meadow@0.4.0\r\nsomeone.else@1.0.0\n\nnot a line\n");
    assert_eq!(
        list,
        [
            ("ChrisMcDearman.Meadow".to_string(), "0.4.0".to_string()),
            ("someone.else".to_string(), "1.0.0".to_string())
        ]
    );
    assert_eq!(version_installed(&list, &MEADOW), Some("0.4.0"));
    assert_eq!(version_installed(&list, &THEME), None);
}

#[test]
fn the_extension_is_handed_to_the_editors_command_line() {
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-install").unwrap();
    install_toolchain(&home, &fake, Lang::Meadow, "nightly");
    let editors = scratch_dir("meadowup-vscode-editor").unwrap();
    let program = fake_editor(&editors, "code", false);
    let editor = Editors::In(editors.to_path_buf()).find().unwrap();
    assert_eq!(editor.program, program);

    let mut notes = Vec::new();
    let said = install(
        &home,
        &releases,
        Lang::Meadow,
        true,
        Some(&editor),
        Stop::Never,
        &mut |n| notes.push(n),
    )
    .unwrap();
    // The nightly's, as the toolchain is.
    assert_eq!(
        *releases.downloaded.borrow(),
        [
            "meadow-lang/meadow nightly meadow-0.6.0.vsix",
            "meadow-lang/meadow nightly meadow-theme-0.6.0.vsix"
        ]
    );
    assert!(
        said.contains("the Meadow extension 0.6.0 installed in VS Code"),
        "{said}"
    );
    assert!(
        said.contains("the Meadow theme 0.6.0 installed in VS Code"),
        "{said}"
    );
    assert!(said.contains("it runs `meadow lsp`"), "{said}");
    let ran = calls(&editors);
    assert_eq!(ran.len(), 2, "{ran:?}");
    let files = ["meadow-0.6.0.vsix", "meadow-theme-0.6.0.vsix"];
    for (call, file) in ran.iter().zip(files) {
        // The path as the command line held it: quoted, where Rust quotes
        // it for `cmd.exe` -- as it does one with a `~` in it, such as a
        // short name of the temporary directory -- which the editor's own
        // argument parsing takes off.
        let path = call
            .strip_prefix("--install-extension ")
            .and_then(|c| c.strip_suffix(" --force"))
            .unwrap_or_else(|| panic!("{call}"));
        let path = path
            .strip_prefix('"')
            .and_then(|p| p.strip_suffix('"'))
            .unwrap_or(path);
        let path = Path::new(path);
        assert_eq!(path.file_name().unwrap(), file, "{call}");
        // Downloaded into a directory of its own in the temporary one,
        // however that is named; gone now, as the download is.
        let canonical = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_eq!(
            canonical(path.parent().unwrap().parent().unwrap()),
            canonical(&std::env::temp_dir()),
            "{call}"
        );
    }
    // And what the editor was given was a file it could open.
    let found = std::fs::read_to_string(editors.join("found.txt")).unwrap_or_default();
    let found: Vec<&str> = found.lines().map(str::trim).collect();
    assert_eq!(found, files, "{ran:?}");
    assert!(
        notes.contains(&Note::Info(
            "Extension was successfully installed.".to_string()
        )),
        "{notes:?}"
    );
    // Nothing kept, and nothing left of the download.
    assert!(!home.join(KEPT).exists());
    assert_eq!(
        std::fs::read_dir(home.join(crate::SCRATCH))
            .map(|d| d.count())
            .unwrap_or(0),
        0
    );
    assert_eq!(
        editor.list(None).unwrap()[0],
        ("ChrisMcDearman.Meadow".to_string(), "0.4.0".to_string())
    );
}

#[test]
fn with_no_editor_the_extension_is_kept_and_how_to_install_it_said() {
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-kept").unwrap();
    install_toolchain(&home, &fake, Lang::Meadow, "stable");
    // One kept before, of an older release, is replaced.
    std::fs::create_dir_all(home.join(KEPT)).unwrap();
    std::fs::write(home.join(KEPT).join("meadow-0.4.0.vsix"), "old").unwrap();
    std::fs::write(home.join(KEPT).join("meadow-theme-0.4.0.vsix"), "theirs").unwrap();

    let said = install(
        &home,
        &releases,
        Lang::Meadow,
        false,
        None,
        Stop::Never,
        &mut |_| {},
    )
    .unwrap();
    let kept = home.join(KEPT).join("meadow-0.5.0.vsix");
    assert_eq!(std::fs::read(&kept).unwrap(), releases.content);
    assert!(!home.join(KEPT).join("meadow-0.4.0.vsix").exists());
    assert!(home.join(KEPT).join("meadow-theme-0.4.0.vsix").exists());
    assert!(said.contains("Found no VS Code command line"), "{said}");
    assert!(said.contains("Extensions: Install from VSIX..."), "{said}");
    assert!(said.contains(&kept.display().to_string()), "{said}");

    // And uninstall takes it away with the rest.
    let cleared = crate::uninstall::clear(&home).unwrap();
    assert!(cleared.removed.iter().any(|r| r == KEPT), "{cleared:?}");
    assert!(!home.join(KEPT).exists());
}

#[test]
fn a_release_without_an_extension_gives_way_to_the_channels_newest() {
    let fake = fake();
    // MeadowBoot's prereleases carry the toolchain and no extension.
    fake.meadow("meadowboot-v0.1.0-pre.6", None, false);
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-fallback").unwrap();
    install_toolchain(&home, &fake, Lang::Meadow, "meadowboot-v0.1.0-pre.6");
    assert_eq!(
        sources(&home, Lang::Meadow),
        [Some("meadowboot-v0.1.0-pre.6".to_string()), None]
    );
    let mut notes = Vec::new();
    install(
        &home,
        &releases,
        Lang::Meadow,
        false,
        None,
        Stop::Never,
        &mut |n| notes.push(n),
    )
    .unwrap();
    assert_eq!(
        *releases.downloaded.borrow(),
        ["meadow-lang/meadow v0.5.0 meadow-0.5.0.vsix"]
    );
    assert!(
        notes.iter().any(|n| matches!(n, Note::Info(s)
            if s.contains("meadowboot-v0.1.0-pre.6 release of meadow-lang/meadow carries no meadow-<version>.vsix")
            && s.contains("taken from the v0.5.0 release"))),
        "{notes:?}"
    );

    // With none anywhere, it says where it looked.
    let bare = Fake::new();
    bare.meadow("v0.5.0", None, true);
    let none = WithVsix {
        vsix: Vec::new(),
        ..WithVsix::new(&bare)
    };
    let home = scratch_dir("meadowup-vscode-none").unwrap();
    let e = install(
        &home,
        &none,
        Lang::Meadow,
        false,
        None,
        Stop::Never,
        &mut |_| {},
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("could not find the Meadow extension"), "{e}");
    assert!(e.contains("v0.5.0 release"), "{e}");
}

#[test]
fn what_is_not_a_vsix_is_not_handed_to_the_editor() {
    let fake = fake();
    let releases = WithVsix {
        content: b"<html>Not Found</html>",
        ..WithVsix::new(&fake)
    };
    let home = scratch_dir("meadowup-vscode-html").unwrap();
    let editors = scratch_dir("meadowup-vscode-html-editor").unwrap();
    fake_editor(&editors, "code", false);
    let editor = Editors::In(editors.to_path_buf()).find().unwrap();
    let e = install(
        &home,
        &releases,
        Lang::Meadow,
        false,
        Some(&editor),
        Stop::Never,
        &mut |_| {},
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("not a VS Code extension"), "{e}");
    assert!(calls(&editors).is_empty());
}

#[test]
fn an_editor_that_fails_leaves_the_extension_where_it_can_be_installed_by_hand() {
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-fails").unwrap();
    let editors = scratch_dir("meadowup-vscode-fails-editor").unwrap();
    fake_editor(&editors, "code", true);
    let editor = Editors::In(editors.to_path_buf()).find().unwrap();
    let e = install(
        &home,
        &releases,
        Lang::Meadow,
        false,
        Some(&editor),
        Stop::Never,
        &mut |_| {},
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("it went wrong"), "{e}");
    let kept = home.join(KEPT).join("meadow-0.5.0.vsix");
    assert!(kept.is_file());
    assert!(e.contains(&kept.display().to_string()), "{e}");
    assert_eq!(calls(&editors).len(), 1);
}

#[test]
fn the_tuis_change_installs_the_toolchain_first_then_the_extension() {
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-tui").unwrap();
    let editors = scratch_dir("meadowup-vscode-tui-editor").unwrap();
    fake_editor(&editors, "code", false);
    let finish = Finish {
        editors: Editors::In(editors.to_path_buf()),
        ..NO_FINISH
    };
    let op = Op::Vscode {
        lang: Lang::Idyll,
        theme: false,
    };
    let mut notes = Vec::new();
    let said = perform(&home, TARGET, &releases, &op, finish, &mut |n| {
        notes.push(n)
    })
    .unwrap();
    // Idyll's toolchain, as `meadowup install idyll` installs it -- with the
    // meadow it runs -- then its extension, from its release.
    assert!(crate::bin_dir(&home).join(Lang::Idyll.exe()).is_file());
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Note::Info(s) if s.contains("idyll is not installed"))),
        "{notes:?}"
    );
    assert!(said.contains("idyll installed - "), "{said}");
    assert!(
        said.contains("the Idyll extension 0.1.0 installed in VS Code"),
        "{said}"
    );
    assert!(said.contains("it runs `idyll lsp`"), "{said}");
    assert_eq!(
        *releases.downloaded.borrow(),
        ["meadow-lang/idyll v0.1.0-alpha idyll-0.1.0.vsix"]
    );

    // Again: the toolchain is there, and only the extension is installed.
    let mut notes = Vec::new();
    let finish = Finish {
        editors: Editors::In(editors.to_path_buf()),
        ..NO_FINISH
    };
    let said = perform(&home, TARGET, &releases, &op, finish, &mut |n| {
        notes.push(n)
    })
    .unwrap();
    assert!(!said.contains("idyll installed"), "{said}");
    assert!(
        !notes
            .iter()
            .any(|n| matches!(n, Note::Info(s) if s.contains("not installed"))),
        "{notes:?}"
    );
    assert_eq!(calls(&editors).len(), 2);
}

/// An editor command that starts a program which, two seconds on, writes
/// `marker.txt` beside it, holding the command's output open the while;
/// and then, with `waits`, answers nothing for half a minute, or without,
/// exits at once.
fn editor_that_starts_another(dir: &Path, waits: bool) -> Editor {
    let program = if cfg!(windows) {
        runnable_file(
            dir,
            "child.cmd",
            "@echo off\r\nping -n 3 127.0.0.1 >nul\r\necho done>\"%~dp0marker.txt\"\r\n",
        );
        let wait = if waits {
            "ping -n 30 127.0.0.1 >nul\r\n"
        } else {
            ""
        };
        let body = format!("@echo off\r\nstart \"\" /b \"%~dp0child.cmd\"\r\n{wait}");
        runnable_file(dir, "code.cmd", &body)
    } else {
        let wait = if waits { "sleep 30\n" } else { "" };
        let body =
            format!("#!/bin/sh\n(sleep 2; echo done > \"$(dirname \"$0\")/marker.txt\") &\n{wait}");
        runnable_file(dir, "code", &body)
    };
    Editor {
        name: "VS Code",
        program,
    }
}

#[test]
fn what_the_editor_started_is_stopped_with_it_when_its_time_is_up() {
    for waits in [true, false] {
        let dir = scratch_dir("meadowup-vscode-tree").unwrap();
        let editor = editor_that_starts_another(&dir, waits);
        let started = Instant::now();
        let got = editor.run(
            &[OsStr::new("--list-extensions")],
            Duration::from_secs(1),
            None,
        );
        let took = started.elapsed();
        // Exited or not, what it started held its output open past the
        // limit: that is the limit reached, and all of it stopped.
        let e = got.unwrap_err();
        assert!(
            e.contains("did not finish in 1 seconds"),
            "waits {waits}: {e}"
        );
        assert!(took < Duration::from_secs(2), "waits {waits}: {took:?}");
        std::thread::sleep(Duration::from_millis(3500));
        assert!(
            !dir.join("marker.txt").exists(),
            "waits {waits}: what the editor started was left running"
        );
    }
}

#[test]
fn what_the_editor_says_is_said_without_escapes() {
    let dir = scratch_dir("meadowup-vscode-escapes").unwrap();
    let line = "\x1b]0;title\x07Extension \x1b[1minstalled\x1b[0m.";
    let program = if cfg!(windows) {
        runnable_file(
            dir.as_ref(),
            "code.cmd",
            &format!("@echo off\r\necho {line}\r\n"),
        )
    } else {
        runnable_file(
            dir.as_ref(),
            "code",
            &format!("#!/bin/sh\nprintf '%s\\n' '{line}'\n"),
        )
    };
    let editor = Editor {
        name: "VS Code",
        program,
    };
    let mut notes = Vec::new();
    editor
        .install(&dir.join("x.vsix"), None, &mut |n| notes.push(n))
        .unwrap();
    assert_eq!(notes, [Note::Info("Extension installed.".to_string())]);
}

#[test]
fn an_editor_that_fails_is_said_to_even_when_the_file_cannot_be_kept() {
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-fails-unkept").unwrap();
    // Where it would be kept is a file, so it cannot be.
    std::fs::write(home.join(KEPT), "in the way").unwrap();
    let editors = scratch_dir("meadowup-vscode-fails-unkept-editor").unwrap();
    fake_editor(&editors, "code", true);
    let editor = Editors::In(editors.to_path_buf()).find().unwrap();
    let e = install(
        &home,
        &releases,
        Lang::Meadow,
        false,
        Some(&editor),
        Stop::Never,
        &mut |_| {},
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("it went wrong"), "{e}");
    assert!(e.contains("Nor could it be kept"), "{e}");
    assert!(e.contains("not a directory of meadowup's own"), "{e}");
}

#[test]
fn an_editor_stopped_part_way_is_said_to_be_stopped_and_how() {
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-stopped").unwrap();
    let editors = scratch_dir("meadowup-vscode-stopped-editor").unwrap();
    fake_editor(&editors, "code", false);
    let editor = Editors::In(editors.to_path_buf()).find().unwrap();
    // Asked to stop before it starts: it is stopped as soon as it is run.
    let flag = AtomicBool::new(true);
    let got = install(
        &home,
        &releases,
        Lang::Meadow,
        true,
        Some(&editor),
        Stop::When(&flag),
        &mut |_| {},
    );
    let kept = home.join(KEPT).join("meadow-0.5.0.vsix");
    assert_eq!(
        got,
        Err(Failure::Stopped {
            signal: None,
            installed: Vec::new(),
            kept: Some(kept.clone())
        })
    );
    // Nothing more: not the theme.
    assert_eq!(releases.downloaded.borrow().len(), 1);
    let said = got.unwrap_err().to_string();
    assert!(
        said.starts_with("stopped; the extension is kept at"),
        "{said}"
    );
    assert!(said.contains(&kept.display().to_string()), "{said}");

    // On the command line, by what stopped it.
    #[cfg(unix)]
    for (signal, by) in [(libc::SIGINT, "Ctrl-C"), (libc::SIGTERM, "SIGTERM")] {
        let f = Failure::Stopped {
            signal: Some(signal),
            installed: Vec::new(),
            kept: None,
        };
        assert_eq!(f.to_string(), format!("stopped by {by}"));
    }
}

/// What changes how this process takes a signal, one test at a time: it is
/// the whole process's.
#[cfg(unix)]
static SIGNALS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How this process takes `signal` now.
#[cfg(unix)]
fn action_of(signal: libc::c_int) -> libc::sighandler_t {
    // SAFETY: a query, into a structure of this function's own.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut now);
        now.sa_sigaction
    }
}

/// Take `signal` with `handler` (or `SIG_IGN`, `SIG_DFL`), answering what
/// was there, to be put back.
#[cfg(unix)]
fn set_action(signal: libc::c_int, handler: libc::sighandler_t) -> libc::sigaction {
    // SAFETY: structures of this function's own; the handlers set by the
    // tests do nothing.
    unsafe {
        let mut new: libc::sigaction = std::mem::zeroed();
        let mut old: libc::sigaction = std::mem::zeroed();
        new.sa_sigaction = handler;
        libc::sigemptyset(&mut new.sa_mask);
        libc::sigaction(signal, &new, &mut old);
        old
    }
}

#[cfg(unix)]
extern "C" fn before(_: libc::c_int) {}

#[cfg(unix)]
#[test]
fn ctrl_c_is_caught_once_while_the_editor_runs_and_then_put_back() {
    let _one = SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
    let handler: extern "C" fn(libc::c_int) = before;
    let mine = handler as libc::sighandler_t;
    let was_int = set_action(libc::SIGINT, mine);
    let was_term = set_action(libc::SIGTERM, mine);

    let caught = Interrupts::catch();
    let flag = caught.flag().unwrap();
    assert!(!flag.load(Ordering::SeqCst));
    assert_eq!(caught.caught(), None);
    // SAFETY: the handler set only stores to atomics.
    unsafe {
        libc::raise(libc::SIGTERM);
    }
    // Handled, so this process is still here; which signal it was is kept,
    // and the next of it is the system's to act on.
    assert!(flag.load(Ordering::SeqCst));
    assert_eq!(caught.caught(), Some(libc::SIGTERM));
    assert_eq!(action_of(libc::SIGTERM), libc::SIG_DFL);
    drop(caught);
    // What was there before is put back, for both.
    assert_eq!(action_of(libc::SIGINT), mine);
    assert_eq!(action_of(libc::SIGTERM), mine);

    // A signal ignored when it began is left ignored, and not caught.
    set_action(libc::SIGTERM, libc::SIG_IGN);
    let caught = Interrupts::catch();
    assert_eq!(action_of(libc::SIGTERM), libc::SIG_IGN);
    assert_ne!(action_of(libc::SIGINT), mine);
    drop(caught);
    assert_eq!(action_of(libc::SIGTERM), libc::SIG_IGN);
    assert_eq!(action_of(libc::SIGINT), mine);

    // Nor anything at all where both are ignored.
    set_action(libc::SIGINT, libc::SIG_IGN);
    let caught = Interrupts::catch();
    assert!(caught.flag().is_none());
    drop(caught);

    // SAFETY: what was there when the test began.
    unsafe {
        libc::sigaction(libc::SIGINT, &was_int, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &was_term, std::ptr::null_mut());
    }
}

#[cfg(unix)]
#[test]
fn ctrl_c_on_the_command_line_stops_the_editor_and_says_so() {
    let _one = SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-ctrl-c").unwrap();
    let editors = scratch_dir("meadowup-vscode-ctrl-c-editor").unwrap();
    let editor = slow_editor(&editors);
    // A handler of the test's own, to see it put back after.
    let handler: extern "C" fn(libc::c_int) = before;
    let mine = handler as libc::sighandler_t;
    let was = set_action(libc::SIGINT, mine);
    // Ctrl-C once the editor is running, sent to the process as a terminal
    // sends it.
    let started_file = editors.join("started");
    let sender = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        while !started_file.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        // SAFETY: a signal to this process, which is catching it.
        unsafe {
            libc::kill(libc::getpid(), libc::SIGINT);
        }
    });
    let started = Instant::now();
    let got = install(
        &home,
        &releases,
        Lang::Meadow,
        false,
        Some(&editor),
        Stop::OnInterrupt,
        &mut |_| {},
    );
    sender.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(15));
    let f = got.unwrap_err();
    assert_eq!(
        f,
        Failure::Stopped {
            signal: Some(libc::SIGINT),
            installed: Vec::new(),
            kept: Some(home.join(KEPT).join("meadow-0.5.0.vsix"))
        }
    );
    assert!(f.to_string().starts_with("stopped by Ctrl-C"), "{f}");
    // And what took Ctrl-C before the editor ran takes it again.
    assert_eq!(action_of(libc::SIGINT), mine);
    // SAFETY: what was there when the test began.
    unsafe {
        libc::sigaction(libc::SIGINT, &was, std::ptr::null_mut());
    }
}

/// What a test run as a process of its own does, when the test that runs
/// it says so, with `MEADOWUP_TEST_SIGNALS` naming a directory holding a
/// fake editor: catch Ctrl-C as the command line does, and run the editor,
/// until a signal ends this.
#[cfg(unix)]
#[test]
#[ignore = "run by ctrl_c_twice_at_once_still_stops_the_editor_and_what_it_started"]
fn signalled_child() {
    let Some(dir) = std::env::var_os("MEADOWUP_TEST_SIGNALS") else {
        return;
    };
    let editor = Editor {
        name: "VS Code",
        program: PathBuf::from(dir).join("code"),
    };
    let caught = Interrupts::catch();
    let _ = editor.run(
        &[OsStr::new("--list-extensions")],
        Duration::from_secs(30),
        caught.flag(),
    );
}

#[cfg(unix)]
#[test]
fn ctrl_c_twice_at_once_still_stops_the_editor_and_what_it_started() {
    // The second Ctrl-C ends meadowup, as it is caught once only: the
    // first must have ended the editor's group already, in its handler,
    // and not left that to the next look at the flag.
    let dir = scratch_dir("meadowup-vscode-twice").unwrap();
    runnable_file(
        &dir,
        "code",
        "#!/bin/sh\nd=\"$(dirname \"$0\")\"\n\
         (sleep 2; echo done > \"$d/marker.txt\") &\n\
         echo $$ > \"$d/group.tmp\" && mv \"$d/group.tmp\" \"$d/group\"\n\
         sleep 30\n",
    );
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "vscode::tests::signalled_child",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("MEADOWUP_TEST_SIGNALS", &*dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let group_file = dir.join("group");
    let until = Instant::now() + Duration::from_secs(20);
    while !group_file.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let group: libc::pid_t = std::fs::read_to_string(&group_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid = child.id() as libc::pid_t;
    // Two, as close together as they can be and still be two: sent at
    // once, the second may arrive while the first is pending, and the two
    // are then one. Still far inside the editor's next poll, 50 ms on.
    // SAFETY: signals to the test's own child.
    unsafe {
        libc::kill(pid, libc::SIGINT);
    }
    std::thread::sleep(Duration::from_millis(2));
    // SAFETY: as above.
    unsafe {
        libc::kill(pid, libc::SIGINT);
    }
    let status = child.wait().unwrap();
    // The second ended it, as the system ends a program.
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGINT),
        "{status:?}"
    );
    std::thread::sleep(Duration::from_millis(3000));
    let left = {
        // SAFETY: a query, sending nothing.
        unsafe { libc::kill(-group, 0) == 0 }
    };
    let mut seen = String::new();
    if left {
        if let Ok(out) = Command::new("ps")
            .args(["-o", "pid,pgid,ppid,stat,args", "-g", &group.to_string()])
            .output()
        {
            seen = String::from_utf8_lossy(&out.stdout).to_string();
        }
        // SAFETY: the test's own editor's group, which it must not leave.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    }
    assert!(!left, "the editor's group was left running:\n{seen}");
    assert!(!dir.join("marker.txt").exists(), "what it started ran on");
}

#[test]
fn an_editor_stopped_as_it_finished_says_what_it_did_install() {
    // The flag is set as the editor says it is done, which is after the
    // last look at it: the extension is installed, and the theme is not
    // started.
    let fake = fake();
    let releases = WithVsix::new(&fake);
    let home = scratch_dir("meadowup-vscode-stopped-late").unwrap();
    let editors = scratch_dir("meadowup-vscode-stopped-late-editor").unwrap();
    fake_editor(&editors, "code", false);
    let editor = Editors::In(editors.to_path_buf()).find().unwrap();
    let flag = AtomicBool::new(false);
    let got = install(
        &home,
        &releases,
        Lang::Meadow,
        true,
        Some(&editor),
        Stop::When(&flag),
        &mut |n| {
            if matches!(&n, Note::Info(s) if s.contains("successfully installed")) {
                flag.store(true, Ordering::SeqCst);
            }
        },
    );
    let f = got.unwrap_err();
    assert_eq!(
        f,
        Failure::Stopped {
            signal: None,
            installed: vec!["the Meadow extension 0.5.0 installed in VS Code".to_string()],
            kept: None,
        }
    );
    assert_eq!(
        f.to_string(),
        "the Meadow extension 0.5.0 installed in VS Code; then stopped"
    );
    assert_eq!(releases.downloaded.borrow().len(), 1);
    assert_eq!(calls(&editors).len(), 1);
}

#[cfg(windows)]
#[test]
#[ignore = "a known limit: without a job, what a command that has exited started is not found"]
fn without_a_job_what_an_exited_editor_started_is_left() {
    // `taskkill /T` finds a process's children by its id, which once it
    // has exited names nothing. Only a job reaches them, and a job is made
    // wherever the system allows one.
    super::NO_JOB.with(|n| n.set(true));
    let dir = scratch_dir("meadowup-vscode-no-job-exited").unwrap();
    let editor = editor_that_starts_another(&dir, false);
    let got = editor.run(
        &[OsStr::new("--list-extensions")],
        Duration::from_secs(1),
        None,
    );
    super::NO_JOB.with(|n| n.set(false));
    assert!(got.is_err());
    std::thread::sleep(Duration::from_millis(3500));
    assert!(!dir.join("marker.txt").exists(), "what it started was left");
}

#[cfg(windows)]
#[test]
fn without_a_job_what_the_editor_started_is_still_stopped() {
    // Where the system makes no job, what is running is stopped by
    // `taskkill /T`: the command, and what it started while it runs.
    super::NO_JOB.with(|n| n.set(true));
    let dir = scratch_dir("meadowup-vscode-no-job").unwrap();
    let editor = editor_that_starts_another(&dir, true);
    let started = Instant::now();
    let got = editor.run(
        &[OsStr::new("--list-extensions")],
        Duration::from_secs(1),
        None,
    );
    super::NO_JOB.with(|n| n.set(false));
    let e = got.unwrap_err();
    assert!(e.contains("did not finish in 1 seconds"), "{e}");
    assert!(started.elapsed() < Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(3500));
    assert!(!dir.join("marker.txt").exists(), "what it started was left");
}
