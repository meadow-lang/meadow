//! The `meadow-fmt` binary: that it formats files in place, that `--check`
//! writes nothing and says by its status whether anything would change, and
//! that whatever it is asked, it answers as `meadow fmt` does.
//!
//! The last needs a `meadow` built beside it, as `cargo test --workspace`
//! (what `scripts/check.sh` runs) and `cargo build` both leave one.

use meadow_scratch::scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A source the formatter changes: indents off, blank lines doubled, spaces
/// run together, and a line far longer than 100 columns.
const MESSY: &str = "-- A sample.\n\
fun   add (x : Int) (y : Int) : Int =\n\
      x + y\n\
\n\
\n\
fun main () =\n\
  let total = add 1 2 in println (show (total + add 3 4 + add 5 6 + add 7 8 + add 9 10 + add 11 12 + add 13 14 + add 15 16))\n";

fn fmt_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_meadow-fmt"))
}

/// The `meadow` beside this `meadow-fmt`, in the same target directory.
fn meadow_exe() -> PathBuf {
    let fmt = fmt_exe();
    let dir = fmt.parent().expect("meadow-fmt is in a directory");
    let exe = dir.join(format!("meadow{}", std::env::consts::EXE_SUFFIX));
    assert!(
        exe.is_file(),
        "no `meadow` beside `meadow-fmt` at {}: build it with `cargo build -p meadow` \
         (or run these tests with `cargo test --workspace`), so that the two can be compared",
        exe.display()
    );
    exe
}

/// `exe` run in `dir` with `args`, and a home of its own beside it.
fn run(exe: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(exe)
        .args(args)
        .current_dir(dir)
        .env("MEADOW_HOME", dir.join(".home"))
        .env_remove("MEADOW_FMT_WHY")
        .output()
        .unwrap_or_else(|e| panic!("{} could not be run: {e}", exe.display()))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn write(dir: &Path, name: &str, src: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, src).unwrap();
    path
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn formatted(src: &str) -> String {
    meadow_fmt::format_within(src, meadow_fmt::WIDTH)
}

#[test]
fn it_formats_a_file_in_place() {
    let dir = scratch!("meadow-fmt-bin-formats-{}", std::process::id());
    let file = write(dir.path(), "Main.mw", MESSY);
    assert_ne!(formatted(MESSY), MESSY, "the sample must need formatting");

    let out = run(&fmt_exe(), dir.path(), &["Main.mw"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    assert_eq!(read(&file), formatted(MESSY));
    assert!(text(&out.stdout).contains("reformatted Main.mw"));

    // And again: there is nothing left to do.
    let out = run(&fmt_exe(), dir.path(), &["Main.mw"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(read(&file), formatted(MESSY));
    assert!(text(&out.stdout).contains("1 file(s) already formatted"));
}

#[test]
fn check_fails_on_a_file_that_is_not_formatted_and_writes_nothing() {
    let dir = scratch!("meadow-fmt-bin-check-messy-{}", std::process::id());
    let file = write(dir.path(), "Main.mw", MESSY);

    let out = run(&fmt_exe(), dir.path(), &["Main.mw", "--check"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", text(&out.stderr));
    assert_eq!(read(&file), MESSY);
    assert!(text(&out.stdout).contains("would reformat Main.mw"));
}

#[test]
fn check_passes_on_a_formatted_file_and_writes_nothing() {
    let dir = scratch!("meadow-fmt-bin-check-tidy-{}", std::process::id());
    let tidy = formatted(MESSY);
    let file = write(dir.path(), "Main.mw", &tidy);
    let before = std::fs::metadata(&file).unwrap().modified().unwrap();

    let out = run(&fmt_exe(), dir.path(), &["--check", "Main.mw"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    assert_eq!(read(&file), tidy);
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        before
    );
}

#[test]
fn help_says_what_it_takes() {
    let dir = scratch!("meadow-fmt-bin-help-{}", std::process::id());
    let out = run(&fmt_exe(), dir.path(), &["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = text(&out.stdout);
    for flag in ["--check", "--stdout", "--width", "PATHS"] {
        assert!(
            help.contains(flag),
            "--help does not mention {flag}:\n{help}"
        );
    }
}

/// The files a comparison formats: two packages' worth, one file already
/// formatted, one that is not a `.mw` file and is left alone.
fn tree(dir: &Path) {
    write(dir, "Main.mw", MESSY);
    write(dir, "src/Lib.mw", "fun   id x =\n      x\n");
    write(dir, "src/Tidy.mw", &formatted("fun one () = 1\n"));
    write(dir, "src/notes.txt", "fun   not meadow =\n   x\n");
    write(dir, "empty/readme.txt", "nothing to format here\n");
}

/// Every file under `dir` but the homes, with what it holds.
fn contents(dir: &Path) -> Vec<(String, String)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.file_name().is_some_and(|n| n == ".home") {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                out.push((name, read(&path)));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn it_answers_as_meadow_fmt_does() {
    let meadow = meadow_exe();
    let cases: &[&[&str]] = &[
        &[],
        &["Main.mw"],
        &["Main.mw", "--check"],
        &["--check", "."],
        &["src"],
        &["src", "Main.mw", "src/Lib.mw"],
        &["--stdout", "Main.mw", "src/Lib.mw"],
        &["--width", "40", "Main.mw"],
        &["--width=0", "--check", "src"],
        &["--width", "0", "Main.mw"],
        &["empty"],
        &["missing.mw"],
        &["src/notes.txt"],
        &["--width", "wide", "Main.mw"],
        &["--no-such-flag"],
    ];
    for (i, args) in cases.iter().enumerate() {
        let ours = scratch!("meadow-fmt-bin-same-{}-{i}-fmt", std::process::id());
        let theirs = scratch!("meadow-fmt-bin-same-{}-{i}-meadow", std::process::id());
        tree(ours.path());
        tree(theirs.path());

        let a = run(&fmt_exe(), ours.path(), args);
        let mut with_fmt = vec!["fmt"];
        with_fmt.extend_from_slice(args);
        let b = run(&meadow, theirs.path(), &with_fmt);

        let say = |what: &str| format!("`meadow-fmt {}` and `meadow fmt`: {what}", args.join(" "));
        assert_eq!(a.status.code(), b.status.code(), "{}", say("exit status"));
        assert_eq!(text(&a.stdout), text(&b.stdout), "{}", say("stdout"));
        // clap names the program in a usage error: `meadow-fmt` is `meadow fmt`.
        let usage = |s: String| {
            s.replace("meadow.exe fmt", "meadow fmt")
                .replace("meadow-fmt.exe", "meadow fmt")
                .replace("meadow-fmt", "meadow fmt")
        };
        assert_eq!(
            usage(text(&a.stderr)),
            usage(text(&b.stderr)),
            "{}",
            say("stderr")
        );
        assert_eq!(
            contents(ours.path()),
            contents(theirs.path()),
            "{}",
            say("the files they leave")
        );
    }
}
