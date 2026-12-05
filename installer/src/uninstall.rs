//! What `meadowup uninstall` takes away from a home, and what it leaves.
//!
//! A home is wherever `MEADOW_HOME` says, and that can be a directory with
//! other things in it -- `~/.local`, say, whose `bin` and `lib` hold other
//! programs. So nothing is taken away for its name alone:
//!
//! * The home must be one meadowup made: it has the mark meadowup writes
//!   when it installs ([`MARKER`]), or, from before there was one, the record
//!   of the meadow in `bin` and `bin/meadowup` beside it ([`is_meadow_home`]).
//! * In `bin`, only the files a toolchain puts there go, and `bin/lib` only
//!   when it is a toolchain's library. `bin` itself goes once it is empty.
//! * The caches the Rust `meadow` keeps in the home -- `lib`, `std` and
//!   `git` -- go only when what is in them is what it puts there, and `src`
//!   only when it is the clone `scripts/install.sh` makes. The rest of
//!   meadowup's own -- `toolchains`, the `channel` and `toolchain` records,
//!   `env`, its scratch directory -- go when they are what meadowup wrote.
//! * A link is never followed: the link itself goes, and what it points to
//!   is left as it was.
//!
//! Anything else is left, and named, with the home that holds it.

use crate::lang::{Lang, exe};
use crate::toolchain::{host_name, rust_name};
use crate::{Channel, LOCK, RECORD, SCRATCH, bin_dir, read_record, up_name};
use std::path::{Path, PathBuf};

/// The file meadowup writes in a home it installs into, which says the home
/// is meadow's to take away.
pub const MARKER: &str = ".meadowup-home";

/// Mark `home` as meadow's, if it is not already.
pub fn mark(home: &Path) -> std::io::Result<()> {
    let file = home.join(MARKER);
    if file.is_file() {
        return Ok(());
    }
    std::fs::write(
        file,
        "Written by meadowup: this directory is a Meadow home, and\n\
         `meadowup uninstall` takes away what meadowup and meadow put in it.\n",
    )
}

/// Whether `home` is one meadowup made: it has [`MARKER`], or it is an
/// install from before there was one, with the record of where the meadow in
/// `bin` came from and `bin/meadowup` beside it -- or all that is left of
/// one is what was moved aside in `bin` because it was running when an
/// uninstall took the rest, as an uninstall before the mark was kept for it
/// left a home ([`only_aside_left`]).
pub fn is_meadow_home(home: &Path) -> bool {
    home.join(MARKER).is_file()
        || (read_record(&crate::provenance_file(home)).is_some()
            && bin_dir(home).join(up_name()).is_file())
        || only_aside_left(home)
}

/// Whether all `home` holds is `bin` -- and the lock file, and meadowup's
/// scratch directory -- and all `bin` holds is a toolchain's files moved
/// aside, `<name>.old`, at least one of them. Anything else, and the home
/// may be anyone's: a `meadow.old` beside a build of one's own is.
fn only_aside_left(home: &Path) -> bool {
    let bin = bin_dir(home);
    let known: Vec<String> = bin_files()
        .into_iter()
        .map(|f| format!("{f}.old"))
        .collect();
    let real_dir =
        std::fs::symlink_metadata(&bin).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
    real_dir
        && !names_in(&bin).is_empty()
        && only(&bin, |n, t| t.is_file() && known.iter().any(|k| k == n))
        && names_in(home)
            .iter()
            .all(|n| n == "bin" || n == LOCK || n == SCRATCH)
}

/// The files of a toolchain in `home`'s `bin` that were moved aside to be
/// deleted, `<name>.old`, and are still there: on Windows, the image of a
/// program that was running, `meadowup` above all when an uninstall is run
/// from it. Not through a link.
pub fn aside_in_bin(home: &Path) -> Vec<PathBuf> {
    let bin = bin_dir(home);
    let real_dir =
        std::fs::symlink_metadata(&bin).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
    if !real_dir {
        return Vec::new();
    }
    bin_files()
        .into_iter()
        .map(|f| bin.join(format!("{f}.old")))
        .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
        .collect()
}

/// What [`clear`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Cleared {
    /// What was taken away, as a path in the home: `bin/meadow`, `git`.
    pub removed: Vec<String>,
    /// What of meadow's names was left, or only unlinked, and why.
    pub kept: Vec<String>,
    /// Everything still in the home but the lock file, by name: if this is
    /// empty, the home itself can go.
    pub left: Vec<String>,
    /// What of a toolchain's is still in `bin` because it is running, moved
    /// aside to be deleted once it has stopped ([`aside_in_bin`]). While
    /// anything is, the home keeps its mark.
    pub running: Vec<PathBuf>,
}

/// One of meadow's names at the top of a home, and whether what is there
/// is what meadow or meadowup put there.
type Entry = (&'static str, fn(&Path) -> bool);

/// Everything at the top of a home but `bin` that meadowup or meadow makes,
/// and how what they make there is told from anything else.
const ENTRIES: &[Entry] = &[
    ("toolchains", is_toolchains),
    ("channel", is_channel),
    (RECORD, is_record),
    ("env", is_env),
    ("lib", is_cache_lib),
    ("std", is_std_sources),
    ("git", is_git_cache),
    ("src", is_source_clone),
    (SCRATCH, is_scratch),
    (crate::vscode::KEPT, is_kept_extensions),
];

/// Take away what meadowup and meadow put in `home`, which must be one
/// [`is_meadow_home`] says is. The lock file is the caller's, as it holds
/// the lock; and so is `home` itself, when nothing is left in it.
pub fn clear(home: &Path) -> Result<Cleared, String> {
    clear_except(home, &[])
}

/// [`clear`], leaving the entries named in `keep` as they are: `env`, where
/// a shell profile that could not be changed still sources it.
pub fn clear_except(home: &Path, keep: &[&str]) -> Result<Cleared, String> {
    let mut out = Cleared::default();
    clear_bin(home, &mut out)?;
    // Something of meadow's kept on purpose: the next uninstall must still
    // know the home for meadow's, to take it once it can.
    let mut kept_ours = false;
    for (name, ours) in ENTRIES {
        let path = home.join(name);
        if keep.contains(name) {
            if std::fs::symlink_metadata(&path).is_ok() {
                kept_ours = true;
                out.kept.push(format!(
                    "{name} is left: a shell profile that could not be changed still sources it"
                ));
            }
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            unlink(&path, name, &mut out)?;
        } else if ours(&path) {
            remove(&path, meta.is_dir())?;
            out.removed.push(name.to_string());
        } else {
            out.kept.push(format!(
                "{name} is left: it holds what meadow does not put there"
            ));
        }
    }
    // The mark goes last, and only when nothing of meadow's is left: with
    // a program of it still running, the next uninstall must still know the
    // home for meadow's.
    out.running = aside_in_bin(home);
    let marker = home.join(MARKER);
    if marker.is_file() && out.running.is_empty() && !kept_ours {
        remove(&marker, false)?;
        out.removed.push(MARKER.to_string());
    }
    out.left = names_in(home).into_iter().filter(|n| n != LOCK).collect();
    Ok(out)
}

/// The files a toolchain puts in `bin`, by name: each language's, the
/// meadow an Idyll runs, and meadowup.
fn bin_files() -> Vec<String> {
    let mut all = vec![
        exe("meadow"),
        rust_name(),
        host_name().to_string(),
        up_name().to_string(),
    ];
    for lang in Lang::all().filter(|l| *l != Lang::Meadow) {
        all.extend(lang.info().binaries.iter().map(|b| exe(b)));
        all.extend(crate::toolchains::link_file(lang));
    }
    all
}

/// Take away from `bin` what a toolchain put there, and `bin` itself when
/// nothing else is in it.
fn clear_bin(home: &Path, out: &mut Cleared) -> Result<(), String> {
    let bin = bin_dir(home);
    let Ok(meta) = std::fs::symlink_metadata(&bin) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        return unlink(&bin, "bin", out);
    }
    if !meta.is_dir() {
        out.kept
            .push("bin is left: it is not a directory".to_string());
        return Ok(());
    }
    for name in bin_files() {
        // What an earlier install moved aside, `<name>.old`, is deleted
        // first. Then the file itself: a running program's image on Windows
        // cannot be deleted, but can be moved aside, and is deleted from
        // there if it can be -- or left, as `<name>.old`, and named.
        for (name, aside) in [(format!("{name}.old"), false), (name, true)] {
            let path = bin.join(&name);
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let shown = format!("bin/{name}");
            if meta.file_type().is_symlink() {
                unlink(&path, &shown, out)?;
            } else if meta.is_file() {
                if aside {
                    // What could not be taken away is still in `bin`, and
                    // named with what the home is left holding.
                    let _ = crate::toolchain::remove(&path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
                if std::fs::symlink_metadata(&path).is_err() {
                    out.removed.push(shown);
                }
            }
        }
    }
    for name in names_in(&bin) {
        let path = bin.join(&name);
        let is_lib = name == crate::toolchain::LIB
            || name == "lib.old"
            || crate::toolchain::is_aside_of(&name, crate::toolchain::LIB);
        if !is_lib {
            continue;
        }
        let shown = format!("bin/{name}");
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => unlink(&path, &shown, out)?,
            Ok(m) if m.is_dir() && is_toolchain_lib(&path) => {
                remove(&path, true)?;
                out.removed.push(shown);
            }
            _ => out
                .kept
                .push(format!("{shown} is left: it is not a toolchain's library")),
        }
    }
    let rest = names_in(&bin);
    if rest.is_empty() {
        remove(&bin, true)?;
        out.removed.push("bin".to_string());
    } else {
        out.kept.push(format!(
            "bin is left, holding what is not meadow's, or is in use: {}",
            rest.join(", ")
        ));
    }
    Ok(())
}

/// Take away the link `path`, and not what it points to.
fn unlink(path: &Path, shown: &str, out: &mut Cleared) -> Result<(), String> {
    remove_link(path).map_err(|e| format!("could not remove the link {}: {e}", path.display()))?;
    out.kept.push(format!(
        "{shown} was a link: the link is removed, and what it points to is left as it was"
    ));
    Ok(())
}

/// Remove the link `path` itself: a file's, a directory's, or on Windows a
/// junction.
pub fn remove_link(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        // A link to a directory, or a junction, is removed on Windows as a
        // directory is -- which removes the link, not what it points to.
        Err(_) if cfg!(windows) => std::fs::remove_dir(path),
        Err(e) => Err(e),
    }
}

/// Remove `path`, a directory and what is in it or a file.
fn remove(path: &Path, dir: bool) -> Result<(), String> {
    let done = if dir {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    done.map_err(|e| {
        let hint = if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied {
            ": a program in it may be running; close it, and uninstall again"
        } else {
            ""
        };
        format!("could not remove {} ({e}){hint}", path.display())
    })
}

/// The names in the directory `dir`, sorted; none if it cannot be read.
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The entries of the directory `dir` with their kinds, not following
/// links: `None` if it cannot be read.
fn entries(dir: &Path) -> Option<Vec<(String, std::fs::FileType)>> {
    let mut all = Vec::new();
    for e in std::fs::read_dir(dir).ok()? {
        let e = e.ok()?;
        all.push((e.file_name().to_str()?.to_string(), e.file_type().ok()?));
    }
    Some(all)
}

/// Whether every entry of `dir` is a plain file or directory that `ok` says
/// is one of meadow's.
fn only(dir: &Path, ok: impl Fn(&str, &std::fs::FileType) -> bool) -> bool {
    entries(dir).is_some_and(|all| {
        all.iter()
            .all(|(n, t)| (t.is_dir() || t.is_file()) && ok(n, t))
    })
}

/// `toolchains`: a directory for each language.
fn is_toolchains(dir: &Path) -> bool {
    only(dir, |n, t| t.is_dir() && Lang::named(n).is_some())
}

/// `channel`: a channel's name, as meadowup writes it.
fn is_channel(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| {
        t.lines()
            .next()
            .is_some_and(|l| Channel::named(l.trim()).is_some())
    })
}

/// `toolchain`: a record meadowup reads.
fn is_record(file: &Path) -> bool {
    read_record(file).is_some()
}

/// `env`: the file meadowup writes for a Unix shell profile to source.
fn is_env(file: &Path) -> bool {
    crate::is_env_file(file)
}

/// `lib`: the Rust `meadow`'s runtime libraries and compiled standard
/// library (`meadow_glade_<hash>`, `meadow_silo_<hash>`, and before them
/// `meadow_rts_<hash>`; `std/<fingerprint>`), and the stamp of its last
/// prune, `.pruned`.
fn is_cache_lib(dir: &Path) -> bool {
    only(dir, |n, t| {
        if t.is_file() {
            return n == ".pruned";
        }
        n == "std"
            || ["meadow_glade_", "meadow_silo_", "meadow_rts_"]
                .iter()
                .any(|p| n.starts_with(p))
    })
}

/// `std`: the standard library's sources as the editor support reads them,
/// `std/<version>/Std`.
fn is_std_sources(dir: &Path) -> bool {
    only(dir, |_, t| t.is_dir())
        && names_in(dir).iter().all(|v| {
            let version = dir.join(v);
            only(&version, |n, t| t.is_dir() && n == "Std")
        })
}

/// A git cache's name for a repository: its last word, `-`, and sixteen
/// hexadecimal digits.
fn is_slug(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(word, hash)| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            && hash.len() == 16
            && hash
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

/// `git`: the bare clones in `db` (each with the lock of whoever fetches
/// into it) and the checkouts in `checkouts`, each under its slug.
fn is_git_cache(dir: &Path) -> bool {
    let absent_or = |sub: &str, ok: fn(&str, &std::fs::FileType) -> bool| {
        std::fs::symlink_metadata(dir.join(sub)).is_err() || only(&dir.join(sub), ok)
    };
    only(dir, |n, t| t.is_dir() && (n == "db" || n == "checkouts"))
        && absent_or("db", |n, t| {
            (t.is_dir() && is_slug(n))
                || (t.is_file() && n.strip_suffix(".lock").is_some_and(is_slug))
        })
        && absent_or("checkouts", |n, t| t.is_dir() && is_slug(n))
}

/// `src`: the clone of Meadow's source `scripts/install.sh` makes to build
/// from: a git checkout of the Meadow repository, the installer and the
/// build tool in it.
pub fn is_source_clone(dir: &Path) -> bool {
    let config = std::fs::read_to_string(dir.join(".git").join("config")).unwrap_or_default();
    dir.join("installer").join("Cargo.toml").is_file()
        && dir.join("buildtools").join("Cargo.toml").is_file()
        && [
            "github.com/meadow-lang/meadow",
            "github.com/mcdearman/meadow",
        ]
        .iter()
        .any(|r| config.contains(r))
}

/// meadowup's scratch directory: what is left of downloads, each in a
/// directory named `meadowup-<what>-<32 hexadecimal digits>`.
fn is_scratch(dir: &Path) -> bool {
    only(dir, |n, t| t.is_dir() && crate::is_scratch_name(n))
}

/// `extensions`: the VS Code extensions `meadowup vscode` downloaded and
/// kept, where there was no editor command to hand them to.
fn is_kept_extensions(dir: &Path) -> bool {
    only(dir, |n, t| {
        t.is_file() && n.ends_with(".vsix") && crate::valid_tag(n)
    })
}

/// `bin/lib`: a toolchain's library, as a release lays it out: `Std` with
/// its `Meadow.toml`, the precompiled `Std.mwstd`, and a directory of Silo's
/// runtime for each phone's target.
pub(crate) fn is_toolchain_lib(dir: &Path) -> bool {
    dir.join("Std").join("Meadow.toml").is_file()
        && only(dir, |n, t| {
            (t.is_dir() && (n == "Std" || n.contains('-'))) || (t.is_file() && n == "Std.mwstd")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A home as an install and some use of meadow leave it.
    fn meadow_home(home: &Path) {
        mark(home).unwrap();
        let bin = bin_dir(home);
        for f in [exe("meadow"), rust_name(), host_name().to_string()] {
            write(&bin.join(f), "x");
        }
        write(&bin.join(up_name()), "meadowup");
        write(&bin.join("lib/Std/Meadow.toml"), "[package]\n");
        write(&bin.join("lib/Std/src/Prelude.mw"), "x");
        write(&bin.join("lib/Std.mwstd"), "x");
        write(&bin.join("lib/aarch64-linux-android/libmeadow_silo.a"), "x");
        write(&bin.join(exe("idyll")), "idyll");
        write(&bin.join("idyll.meadow"), "/x/meadow\n");
        write(
            &home
                .join("toolchains/meadow/stable-0.4.0")
                .join(exe("meadow")),
            "x",
        );
        write(&home.join("toolchains/meadow/default"), "stable-0.4.0\n");
        write(&home.join("channel"), "stable\n# Written by meadowup\n");
        crate::record(home, &crate::Provenance::Release("v0.4.0".into())).unwrap();
        write(
            &home.join("lib/meadow_glade_0123abcd/libmeadow_glade.a"),
            "x",
        );
        write(&home.join("lib/meadow_silo_0123abcd/.used"), "");
        write(&home.join("lib/std/f00d/Std-debug.mstd"), "x");
        write(&home.join("lib/.pruned"), "");
        write(&home.join("std/0.4.0/Std/Prelude.mw"), "x");
        write(&home.join("git/db/json-0123456789abcdef/HEAD"), "x");
        write(&home.join("git/db/json-0123456789abcdef.lock"), "");
        write(
            &home.join("git/checkouts/json-0123456789abcdef/abc/Meadow.toml"),
            "x",
        );
        std::fs::create_dir_all(
            home.join(SCRATCH)
                .join(format!("meadowup-install-{}", crate::unique())),
        )
        .unwrap();
    }

    #[test]
    fn a_home_meadow_made_is_taken_away_whole() {
        let home = crate::scratch_dir("meadowup-clear-all").unwrap();
        meadow_home(&home);
        assert!(is_meadow_home(&home));
        let cleared = clear(&home).unwrap();
        assert!(cleared.left.is_empty(), "{cleared:?}");
        assert!(cleared.kept.is_empty(), "{cleared:?}");
    }

    #[test]
    fn a_directory_meadow_did_not_make_is_not_a_home_to_take_away() {
        let home = crate::scratch_dir("meadowup-not-home").unwrap();
        write(&home.join("git/myrepo/README"), "mine");
        write(&home.join("bin/myscript.sh"), "mine");
        write(&home.join("lib/python/mod.py"), "mine");
        write(&home.join("notes.txt"), "mine");
        assert!(!is_meadow_home(&home));
        // A record alone, or meadowup alone, is not enough.
        crate::record(&home, &crate::Provenance::Local).unwrap();
        assert!(!is_meadow_home(&home));
        write(&home.join("bin").join(up_name()), "meadowup");
        assert!(is_meadow_home(&home));
    }

    #[test]
    fn what_is_not_meadows_in_a_home_meadow_shares_is_left() {
        // A home in `~/.local`: other programs keep their own `bin`, `lib`
        // and `git` there.
        let home = crate::scratch_dir("meadowup-shared").unwrap();
        meadow_home(&home);
        write(&home.join("bin/other-tool"), "mine");
        write(&home.join("lib/python3.12/site-packages/x.py"), "mine");
        write(&home.join("git/myrepo/README"), "mine");
        write(&home.join("std/notes.txt"), "mine");
        write(&home.join("src/main.rs"), "mine");
        write(&home.join("env"), "export SOMETHING=1\n");
        write(&home.join("notes.txt"), "mine");
        let cleared = clear(&home).unwrap();
        for kept in [
            "bin/other-tool",
            "lib/python3.12/site-packages/x.py",
            "git/myrepo/README",
            "std/notes.txt",
            "src/main.rs",
            "env",
            "notes.txt",
        ] {
            assert!(home.join(kept).is_file(), "{kept} was taken away");
        }
        // And meadow's own in them went.
        let bin = bin_dir(&home);
        for gone in [
            bin.join(up_name()),
            bin.join(exe("meadow")),
            bin.join("idyll.meadow"),
            bin.join("lib"),
            home.join("toolchains"),
            home.join("channel"),
            home.join(RECORD),
            home.join(SCRATCH),
            home.join(MARKER),
        ] {
            assert!(!gone.exists(), "{} was left", gone.display());
        }
        assert!(home.join("lib/meadow_glade_0123abcd").exists());
        assert_eq!(
            cleared.left,
            ["bin", "env", "git", "lib", "notes.txt", "src", "std"]
        );
        let said = cleared.kept.join("\n");
        assert!(said.contains("bin is left"), "{said}");
        assert!(said.contains("other-tool"), "{said}");
        assert!(said.contains("lib is left"), "{said}");
        assert!(said.contains("git is left"), "{said}");
    }

    #[test]
    fn the_clone_install_sh_makes_goes_and_another_does_not() {
        let home = crate::scratch_dir("meadowup-src").unwrap();
        mark(&home).unwrap();
        let src = home.join("src");
        write(&src.join("installer/Cargo.toml"), "");
        write(&src.join("buildtools/Cargo.toml"), "");
        write(
            &src.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/someone/else.git\n",
        );
        clear(&home).unwrap();
        assert!(src.exists(), "a clone of another repository was taken away");
        write(
            &src.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/meadow-lang/meadow.git\n",
        );
        let cleared = clear(&home).unwrap();
        assert!(!src.exists());
        assert!(cleared.left.is_empty(), "{cleared:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_a_home_is_unlinked_and_what_it_points_to_left() {
        let home = crate::scratch_dir("meadowup-links").unwrap();
        let elsewhere = crate::scratch_dir("meadowup-links-target").unwrap();
        write(&elsewhere.join("repo/README"), "mine");
        write(&elsewhere.join(exe("meadow")), "mine");
        mark(&home).unwrap();
        for name in ["git", "toolchains", "bin"] {
            std::os::unix::fs::symlink(&*elsewhere, home.join(name)).unwrap();
        }
        let cleared = clear(&home).unwrap();
        for name in ["git", "toolchains", "bin"] {
            assert!(std::fs::symlink_metadata(home.join(name)).is_err());
            assert!(
                cleared
                    .kept
                    .iter()
                    .any(|k| k.starts_with(&format!("{name} was a link")))
            );
        }
        assert!(elsewhere.join("repo/README").is_file());
        assert!(elsewhere.join(exe("meadow")).is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_in_a_home_is_unlinked_and_what_it_points_to_left() {
        let home = crate::scratch_dir("meadowup-junction").unwrap();
        let elsewhere = crate::scratch_dir("meadowup-junction-target").unwrap();
        write(&elsewhere.join("repo/README"), "mine");
        write(&elsewhere.join(exe("meadow")), "mine");
        mark(&home).unwrap();
        for name in ["git", "bin"] {
            let made = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(home.join(name))
                .arg(&*elsewhere)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        let cleared = clear(&home).unwrap();
        for name in ["git", "bin"] {
            assert!(std::fs::symlink_metadata(home.join(name)).is_err());
            assert!(
                cleared
                    .kept
                    .iter()
                    .any(|k| k.starts_with(&format!("{name} was a link")))
            );
        }
        assert!(elsewhere.join("repo/README").is_file());
        assert!(elsewhere.join(exe("meadow")).is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_meadowup_running_from_bin_is_put_aside_and_named() {
        let home = crate::scratch_dir("meadowup-running").unwrap();
        mark(&home).unwrap();
        let bin = bin_dir(&home);
        std::fs::create_dir_all(&bin).unwrap();
        // A program running from bin, as `meadowup uninstall` run from the
        // installed copy is.
        let system = crate::release::tool("curl").unwrap();
        let ping = system.with_file_name("PING.EXE");
        std::fs::copy(&ping, bin.join(up_name())).unwrap();
        let mut running = std::process::Command::new(bin.join(up_name()))
            .args(["-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let cleared = clear(&home);
        let _ = running.kill();
        let _ = running.wait();
        let cleared = cleared.unwrap();
        let said = cleared.kept.join("\n");
        assert!(said.contains(&format!("{}.old", up_name())), "{said}");
        assert!(!said.contains(".old.old"), "{said}");
        // The mark stays while anything of meadow's does, so that the next
        // uninstall still knows the home for meadow's.
        assert_eq!(cleared.left, [MARKER, "bin"]);
        assert!(is_meadow_home(&home));
        // Once it has stopped, the next uninstall takes it.
        let cleared = clear(&home).unwrap();
        assert!(cleared.left.is_empty(), "{cleared:?}");
    }
    #[test]
    fn a_home_left_holding_only_a_meadowup_put_aside_is_meadows() {
        let home = crate::scratch_dir("meadowup-aside-home").unwrap();
        let bin = bin_dir(&home);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(format!("{}.old", up_name())), "old").unwrap();
        std::fs::write(home.join(LOCK), "").unwrap();
        std::fs::create_dir_all(home.join(SCRATCH)).unwrap();
        assert!(is_meadow_home(&home));
        // Anything else in bin, or in the home, and it is someone's.
        std::fs::write(bin.join("myscript.old"), "mine").unwrap();
        assert!(!is_meadow_home(&home));
        std::fs::remove_file(bin.join("myscript.old")).unwrap();
        std::fs::write(home.join("notes.txt"), "mine").unwrap();
        assert!(!is_meadow_home(&home));
    }

    #[test]
    fn a_users_own_build_beside_its_old_copy_is_not_a_meadow_home() {
        // A directory of the user's own: their build of meadow in bin, the
        // copy before it, a tool, and a project.
        let home = crate::scratch_dir("meadowup-userbin").unwrap();
        let bin = bin_dir(&home);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(exe("meadow")), "mine").unwrap();
        std::fs::write(bin.join(format!("{}.old", exe("meadow"))), "mine").unwrap();
        std::fs::write(bin.join(exe("tool")), "mine").unwrap();
        std::fs::create_dir_all(home.join("projects")).unwrap();
        std::fs::write(home.join("projects/a.txt"), "mine").unwrap();
        assert!(!is_meadow_home(&home));
    }
}
