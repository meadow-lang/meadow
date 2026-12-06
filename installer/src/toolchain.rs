//! What a release archive holds, and how it is laid out in `bin`.
//!
//! An archive is one of two things.
//!
//! * **The Rust `meadow` alone**, with `meadowup` beside it: every release
//!   before MeadowBoot shipped as `meadow`, and still the build for the
//!   targets MeadowBoot has none for (ARM Windows, Android). One
//!   self-contained file, the standard library built into it.
//! * **A MeadowBoot toolchain**: MeadowBoot, the compiler written in Meadow;
//!   `meadow-host`, the Rust back end as a library MeadowBoot loads into its
//!   own process; the Rust `meadow`, as the fallback front end; and `lib/`,
//!   the standard library's sources, MeadowBoot's precompiled `Std.mwstd`,
//!   and Silo's runtime for each phone. MeadowBoot finds all of it beside
//!   its own executable, so all of it is installed together.
//!
//! In the archive MeadowBoot is `MeadowBoot` and the Rust compiler is
//! `meadow`, so that a `meadowup` older than this module, which installs
//! only the file called `meadow`, is handed the Rust compiler -- one file
//! that works on its own -- rather than MeadowBoot without what it needs.
//! Installed, MeadowBoot becomes `meadow` and the Rust compiler
//! `meadow-rust`, which MeadowBoot looks for beside itself (and runs only
//! for what it hands on): `meadow` on the `PATH` is MeadowBoot's own
//! executable, not a shim in front of it.
//!
//! The toolchain goes in `bin` itself, the directory already on the `PATH`,
//! as `bin/lib/...` beside the executables. Not `~/.meadow/lib`, where the
//! Rust `meadow` keeps the standard library and runtime libraries it
//! extracts and compiles, which a toolchain replaced wholesale on every
//! update must not touch; and not a directory of its own, which would have
//! to join the `PATH` -- or be reached through a link, which macOS reports
//! as the program's own path, and MeadowBoot would look beside the link for
//! its library.
//!
//! That is the default toolchain. Others are kept beside it under
//! `~/.meadow/toolchains/meadow/<name>`, each laid out as `bin` is, and the
//! one made the default is copied into `bin` ([`Archive::Installed`]); see
//! [`crate::toolchains`].

use std::path::{Path, PathBuf};

/// An executable's file name on this system.
fn exe(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

/// MeadowBoot's name in an archive.
pub fn boot_name() -> String {
    exe("MeadowBoot")
}

/// The Rust compiler's name in an archive, and MeadowBoot's once installed.
pub fn meadow_name() -> String {
    exe("meadow")
}

/// The Rust compiler's name installed beside MeadowBoot, as the fallback
/// front end it hands to.
pub fn rust_name() -> String {
    exe("meadow-rust")
}

/// `meadow-host`, the Rust back end as a library, as this system names one.
pub fn host_name() -> &'static str {
    if cfg!(windows) {
        "meadow_host.dll"
    } else if cfg!(target_os = "macos") {
        "libmeadow_host.dylib"
    } else {
        "libmeadow_host.so"
    }
}

/// The directory of the standard library and the phone runtimes, beside the
/// executables.
pub const LIB: &str = "lib";

/// What an unpacked archive holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Archive {
    /// The Rust `meadow` alone, at this path.
    Single(PathBuf),
    /// A MeadowBoot toolchain, whose files are in this directory.
    Toolchain(PathBuf),
    /// A toolchain already installed in this directory, laid out as `bin`
    /// is: MeadowBoot as `meadow`, the Rust compiler as `meadow-rust`. What
    /// `~/.meadow/toolchains/meadow/<name>` holds, and what is copied from
    /// there into `bin` when it becomes the default.
    Installed(PathBuf),
}

impl Archive {
    /// What is unpacked under `dir`: a toolchain wherever MeadowBoot is, and
    /// otherwise the Rust `meadow` alone, if there is one.
    pub fn read(dir: &Path) -> Option<Archive> {
        if let Some(boot) = crate::release::find(dir, &boot_name()) {
            return boot.parent().map(|d| Archive::Toolchain(d.to_path_buf()));
        }
        crate::release::find(dir, &meadow_name()).map(Archive::Single)
    }

    /// The toolchain installed in `dir`, if there is one.
    pub fn installed(dir: &Path) -> Option<Archive> {
        dir.join(meadow_name())
            .is_file()
            .then(|| Archive::Installed(dir.to_path_buf()))
    }
}

/// Where each part of a toolchain is to be copied from.
struct Parts {
    /// What becomes `meadow`.
    meadow: PathBuf,
    /// What becomes `meadow-rust`, if anything does.
    rust: Option<PathBuf>,
    /// `meadow-host` and `lib/`, for a MeadowBoot toolchain.
    host_lib: Option<(PathBuf, PathBuf)>,
}

impl Parts {
    fn of(archive: &Archive) -> Result<Parts, String> {
        let toolchain = |root: &Path, boot: PathBuf, rust: PathBuf| {
            let host = root.join(host_name());
            let lib = root.join(LIB);
            for (what, there) in [("MeadowBoot", &boot), ("meadow-host", &host)] {
                if !there.is_file() {
                    return Err(format!("{} holds no {what}", root.display()));
                }
            }
            if !lib.join("Std").is_dir() {
                return Err(format!(
                    "{} holds no standard library (lib/Std)",
                    root.display()
                ));
            }
            Ok(Parts {
                meadow: boot,
                rust: rust.is_file().then_some(rust),
                host_lib: Some((host, lib)),
            })
        };
        match archive {
            Archive::Single(meadow) => Ok(Parts {
                meadow: meadow.clone(),
                rust: None,
                host_lib: None,
            }),
            Archive::Toolchain(root) => {
                toolchain(root, root.join(boot_name()), root.join(meadow_name()))
            }
            // Installed, a toolchain is told from the Rust `meadow` alone by
            // the back end beside it.
            Archive::Installed(dir) if dir.join(host_name()).is_file() => {
                toolchain(dir, dir.join(meadow_name()), dir.join(rust_name()))
            }
            Archive::Installed(dir) => Ok(Parts {
                meadow: dir.join(meadow_name()),
                rust: None,
                host_lib: None,
            }),
        }
    }
}

/// One component as it was put in place: its name and its size.
pub type Placed = (String, u64);

/// Put what `archive` holds in `bin`: MeadowBoot as `meadow` and everything
/// beside it, or the Rust `meadow` alone. Whatever a toolchain put there
/// before and this one does not have is taken away, so that an archive of
/// the Rust compiler alone leaves no MeadowBoot's library beside it. What
/// was installed is answered, in order, for saying.
///
/// `bin` is `~/.meadow/bin` or a directory under `~/.meadow/toolchains`:
/// the layout is the same in both.
pub fn install(archive: &Archive, bin: &Path) -> Result<Vec<Placed>, String> {
    // Everything is checked before anything is touched.
    let parts = Parts::of(archive)?;
    std::fs::create_dir_all(bin).map_err(|e| format!("could not make {}: {e}", bin.display()))?;
    let mut placed = Vec::new();
    match &parts.host_lib {
        None => {
            placed.push((
                "meadow".to_string(),
                place(&parts.meadow, &bin.join(meadow_name()))?,
            ));
            // A toolchain's, from an install before this one: unused by this
            // meadow, so one that cannot be taken away does no harm.
            let _ = remove(&bin.join(rust_name()));
            let _ = remove(&bin.join(host_name()));
            remove_dir(&bin.join(LIB))?;
        }
        Some((host, lib)) => {
            // The library first: a MeadowBoot put in place before it would
            // run, if it were run, with the last toolchain's library.
            placed.push(("lib".to_string(), replace_dir(lib, &bin.join(LIB))?));
            placed.push((
                "meadow-host".to_string(),
                place(host, &bin.join(host_name()))?,
            ));
            match &parts.rust {
                Some(rust) => placed.push((
                    "meadow-rust".to_string(),
                    place(rust, &bin.join(rust_name()))?,
                )),
                // A Rust front end an earlier release left is unused by this
                // one, and one that cannot be taken away does no harm.
                None => {
                    let _ = remove(&bin.join(rust_name()));
                }
            }
            placed.push((
                "meadow".to_string(),
                place(&parts.meadow, &bin.join(meadow_name()))?,
            ));
        }
    }
    Ok(placed)
}

/// Copy `from` to `dest`, and mark it runnable. Its size.
///
/// The copy is made beside `dest` first and renamed into place only once it
/// is whole, so that a copy that fails part way -- a full disk, a process
/// stopped -- leaves what was at `dest` where it was: replacing meadowup,
/// a broken copy would leave no meadowup to put it right with. On Windows,
/// where a running program's image, or a library one has loaded, cannot be
/// replaced but can be renamed, what was there is moved aside first, and put
/// back if the rename fails ([`swap_in`]).
pub fn place(from: &Path, dest: &Path) -> Result<u64, String> {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staged = dest.with_file_name(format!(".{name}.new"));
    let _ = std::fs::remove_file(&staged);
    if let Err(e) = std::fs::copy(from, &staged) {
        let _ = std::fs::remove_file(&staged);
        return Err(format!("could not write {}: {e}", dest.display()));
    }
    make_runnable(&staged);
    swap_in(&staged, dest).map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        format!("could not write {}: {e}", dest.display())
    })?;
    Ok(std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0))
}

/// Rename `staged` over `dest`. On Unix that one rename is the whole of it,
/// and atomic: a running program keeps the file it was started from.
#[cfg(unix)]
fn swap_in(staged: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::rename(staged, dest)
}

/// Rename `staged` over `dest`. Windows will not replace a running
/// program's image, but will rename it: what is at `dest` is moved aside
/// first, and put back if the rename fails.
#[cfg(not(unix))]
fn swap_in(staged: &Path, dest: &Path) -> std::io::Result<()> {
    let backup = crate::displace(dest);
    if let Err(e) = std::fs::rename(staged, dest) {
        if let Some(backup) = &backup {
            let _ = std::fs::rename(backup, dest);
        }
        return Err(e);
    }
    // The displaced image may still be locked by a running process, in
    // which case leaving it is right and the next install clears it.
    if let Some(backup) = backup {
        let _ = std::fs::remove_file(backup);
    }
    Ok(())
}

/// Take `file` away, or move it aside where it is in use.
///
/// Moving it aside fails where what was moved aside before is still there
/// and cannot be replaced -- on Windows, the image of a program still
/// running from it. Then `file` itself is not that program, and is deleted
/// where it is. What cannot be taken away either way is the error.
pub fn remove(file: &Path) -> Result<(), String> {
    match crate::displace(file) {
        Some(backup) => {
            let _ = std::fs::remove_file(backup);
        }
        None if std::fs::symlink_metadata(file).is_ok() => {
            std::fs::remove_file(file)
                .map_err(|e| format!("could not remove {}: {e}", file.display()))?;
        }
        None => {}
    }
    Ok(())
}

/// What the name of a directory moved aside to be removed has in it, after
/// a leading `.` and the name it had.
const ASIDE: &str = ".old-";

/// Where a directory being taken away is moved first: beside it, under a
/// name of its own that no toolchain can have -- it starts with a `.`, which
/// [`crate::toolchains::valid_name`] refuses -- so that what is left of it
/// is never listed as a toolchain, nor taken for one.
fn aside(dir: &Path) -> PathBuf {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    dir.with_file_name(format!(".{name}{ASIDE}{}", crate::unique()))
}

/// Whether `name` is one [`aside`] gave a directory called `of`, or with
/// `None`, a directory of any name: `.<name>.old-<32 hexadecimal digits>`,
/// exactly. Nothing else is ever taken for one.
fn is_aside_name(name: &str, of: Option<&str>) -> bool {
    let Some((before, suffix)) = name.rsplit_once(ASIDE) else {
        return false;
    };
    let Some(was) = before.strip_prefix('.') else {
        return false;
    };
    !was.is_empty()
        && of.is_none_or(|of| of == was)
        && suffix.len() == 32
        && suffix
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Whether `name` is that of the directory `of`, moved aside to be removed
/// by [`remove_dir`].
pub fn is_aside_of(name: &str, of: &str) -> bool {
    is_aside_name(name, Some(of))
}

/// Remove the directories in `parent` that were moved aside to be removed
/// and could not be then -- on Windows, because a program in one was
/// running -- where they can be now. What still cannot be is left for
/// another time.
///
/// Only [`aside`]'s names are taken for them, and what `legacy` says a
/// meadowup before this one left there: `bin/lib.old`, or a toolchain's
/// `<name>.old`. `parent` is not looked in when it is a link, nor is
/// anything in it that is one: what a link points to is not meadowup's.
pub fn sweep(parent: &Path, legacy: impl Fn(&str) -> bool) {
    let is_real_dir = |p: &Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
    };
    if !is_real_dir(parent) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for e in entries.flatten() {
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink());
        let ours = e
            .file_name()
            .to_str()
            .is_some_and(|n| is_aside_name(n, None) || legacy(n));
        if is_dir && ours {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Take the directory `dir` away: moved aside, then removed. Answers where
/// what could not be removed was left, if anything was: on Windows the files
/// of a program that is running cannot be deleted until it stops, and then
/// a later run removes them (see [`sweep`]).
pub fn remove_dir(dir: &Path) -> Result<Option<PathBuf>, String> {
    if let Some(parent) = dir.parent() {
        sweep(parent, |_| false);
    }
    if std::fs::symlink_metadata(dir).is_err() {
        return Ok(None);
    }
    let old = aside(dir);
    std::fs::rename(dir, &old).map_err(|e| {
        format!(
            "could not move {} aside ({e}): close any program of it that is running, \
             and try again",
            dir.display()
        )
    })?;
    match std::fs::remove_dir_all(&old) {
        Ok(()) => Ok(None),
        Err(_) => Ok(Some(old)),
    }
}

/// Make `dest` a copy of the directory `from`, with nothing of what was
/// there before left in it: a source file the last standard library had and
/// this one does not would otherwise be compiled as part of it. Its size.
fn replace_dir(from: &Path, dest: &Path) -> Result<u64, String> {
    remove_dir(dest)?;
    copy_dir(from, dest)
}

/// Copy the directory `from` to `dest`, which is made if need be. Its size.
pub fn copy_dir(from: &Path, dest: &Path) -> Result<u64, String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("could not make {}: {e}", dest.display()))?;
    let entries =
        std::fs::read_dir(from).map_err(|e| format!("could not read {}: {e}", from.display()))?;
    let mut size = 0;
    for entry in entries {
        let entry = entry.map_err(|e| format!("could not read {}: {e}", from.display()))?;
        let path = entry.path();
        let to = dest.join(entry.file_name());
        // A pipe or a device is not copied: reading one would block, or read
        // what is not a file. (An archive has no links either, which
        // `crate::release::contained` sees to; binaries handed over with
        // `--from` are the person's own, and a link among them is followed.)
        let kind = std::fs::metadata(&path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?
            .file_type();
        if kind.is_dir() {
            size += copy_dir(&path, &to)?;
        } else if kind.is_file() {
            size += std::fs::copy(&path, &to)
                .map_err(|e| format!("could not write {}: {e}", to.display()))?;
        } else {
            return Err(format!(
                "{} is neither a file nor a directory, and is not copied",
                path.display()
            ));
        }
    }
    Ok(size)
}

/// Mark a freshly written binary executable, which matters everywhere but
/// Windows.
#[cfg(unix)]
pub fn make_runnable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o755);
        let _ = std::fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
pub fn make_runnable(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch_dir;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// An unpacked toolchain archive, under a directory of the release's
    /// name as an archive may have it, whose files say which release they
    /// are from.
    fn toolchain(dir: &Path, release: &str, std_files: &[&str]) -> PathBuf {
        let root = dir.join(format!("meadow-{release}"));
        write(&root.join(boot_name()), &format!("boot {release}"));
        write(&root.join(meadow_name()), &format!("rust {release}"));
        write(&root.join(host_name()), &format!("host {release}"));
        write(&root.join("meadowup"), "meadowup");
        write(
            &root.join("lib/Std/Meadow.toml"),
            "[package]\nname = \"Std\"\n",
        );
        for f in std_files {
            write(&root.join("lib/Std/src").join(f), release);
        }
        write(&root.join("lib/Std.mwstd"), release);
        write(
            &root.join("lib/aarch64-linux-android/libmeadow_silo.a"),
            release,
        );
        dir.to_path_buf()
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn an_archive_of_the_rust_meadow_alone_is_one_file() {
        let dir = scratch_dir("meadowup-single").unwrap();
        write(&dir.join(meadow_name()), "rust");
        write(&dir.join("meadowup"), "meadowup");
        assert_eq!(
            Archive::read(&dir),
            Some(Archive::Single(dir.join(meadow_name())))
        );
    }

    #[test]
    fn an_archive_with_meadowboot_in_it_is_a_toolchain_wherever_it_is() {
        let dir = scratch_dir("meadowup-read").unwrap();
        toolchain(&dir, "a", &["Prelude.mw"]);
        assert_eq!(
            Archive::read(&dir),
            Some(Archive::Toolchain(dir.join("meadow-a")))
        );
        let empty = scratch_dir("meadowup-empty").unwrap();
        assert_eq!(Archive::read(&empty), None);
    }

    #[test]
    fn a_toolchain_is_installed_with_meadowboot_as_meadow() {
        let dir = scratch_dir("meadowup-tc").unwrap();
        let unpacked = toolchain(&dir.join("unpacked"), "a", &["Prelude.mw"]);
        let bin = dir.join("bin");
        let placed = install(&Archive::read(&unpacked).unwrap(), &bin).unwrap();
        let names: Vec<&str> = placed.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["lib", "meadow-host", "meadow-rust", "meadow"]);
        assert_eq!(read(&bin.join(meadow_name())), "boot a");
        assert_eq!(read(&bin.join(rust_name())), "rust a");
        assert_eq!(read(&bin.join(host_name())), "host a");
        assert_eq!(read(&bin.join("lib/Std/src/Prelude.mw")), "a");
        assert_eq!(read(&bin.join("lib/Std.mwstd")), "a");
        assert_eq!(
            read(&bin.join("lib/aarch64-linux-android/libmeadow_silo.a")),
            "a"
        );
        assert!(!bin.join(boot_name()).exists(), "MeadowBoot kept its name");
        // The archive is the caller's, and is left as it was.
        assert!(unpacked.join("meadow-a").join(boot_name()).is_file());
    }

    #[test]
    fn an_update_leaves_nothing_of_the_last_standard_library() {
        let dir = scratch_dir("meadowup-update").unwrap();
        let bin = dir.join("bin");
        let a = toolchain(&dir.join("a"), "a", &["Prelude.mw", "Gone.mw"]);
        install(&Archive::read(&a).unwrap(), &bin).unwrap();
        let b = toolchain(&dir.join("b"), "b", &["Prelude.mw"]);
        install(&Archive::read(&b).unwrap(), &bin).unwrap();
        assert_eq!(read(&bin.join(meadow_name())), "boot b");
        assert_eq!(read(&bin.join("lib/Std/src/Prelude.mw")), "b");
        assert!(
            !bin.join("lib/Std/src/Gone.mw").exists(),
            "a source of the last library was left"
        );
        assert!(
            !bin.join("lib.old").exists(),
            "the last library was left aside"
        );
    }

    #[test]
    fn the_rust_meadow_alone_over_a_toolchain_takes_the_toolchain_away() {
        let dir = scratch_dir("meadowup-down").unwrap();
        let bin = dir.join("bin");
        let a = toolchain(&dir.join("a"), "a", &["Prelude.mw"]);
        install(&Archive::read(&a).unwrap(), &bin).unwrap();
        let single = dir.join("single");
        write(&single.join(meadow_name()), "rust old");
        install(&Archive::read(&single).unwrap(), &bin).unwrap();
        assert_eq!(read(&bin.join(meadow_name())), "rust old");
        for gone in [rust_name(), host_name().to_string(), LIB.to_string()] {
            assert!(!bin.join(&gone).exists(), "{gone} was left");
        }
    }

    #[test]
    fn an_installed_toolchain_is_copied_into_bin_as_it_is() {
        let dir = scratch_dir("meadowup-installed").unwrap();
        let unpacked = toolchain(&dir.join("unpacked"), "a", &["Prelude.mw"]);
        let kept = dir.join("toolchains/meadow/stable-a");
        install(&Archive::read(&unpacked).unwrap(), &kept).unwrap();
        let bin = dir.join("bin");
        let placed = install(&Archive::installed(&kept).unwrap(), &bin).unwrap();
        let names: Vec<&str> = placed.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["lib", "meadow-host", "meadow-rust", "meadow"]);
        for file in [meadow_name(), rust_name(), host_name().to_string()] {
            assert_eq!(read(&bin.join(&file)), read(&kept.join(&file)), "{file}");
        }
        assert_eq!(read(&bin.join("lib/Std/src/Prelude.mw")), "a");

        // And the Rust `meadow` alone, installed, is that alone.
        let single = dir.join("toolchains/meadow/stable-old");
        write(&single.join(meadow_name()), "rust old");
        install(&Archive::installed(&single).unwrap(), &bin).unwrap();
        assert_eq!(read(&bin.join(meadow_name())), "rust old");
        assert!(!bin.join(LIB).exists());
        assert_eq!(Archive::installed(&dir.join("nowhere")), None);
    }

    #[test]
    fn a_toolchain_without_its_library_is_refused_before_anything_is_touched() {
        let dir = scratch_dir("meadowup-broken").unwrap();
        let bin = dir.join("bin");
        write(&bin.join(meadow_name()), "what was here");
        let broken = dir.join("broken");
        write(&broken.join(boot_name()), "boot");
        write(&broken.join(host_name()), "host");
        let err = install(&Archive::read(&broken).unwrap(), &bin).unwrap_err();
        assert!(err.contains("standard library"), "{err}");
        assert_eq!(read(&bin.join(meadow_name())), "what was here");
    }
}
