//! `Std.Json` at depths no stack holds a call per level for, on the engines
//! that run programs: Glade and Silo. `Std.Json`'s own tests try the same
//! shapes shallowly, since every engine runs them -- the reference machines
//! too, whose recursion is the Rust stack's, and which the depths here
//! overflowed.
//!
//! The work is done on a spawned thread: on Silo a thread's stack is 256 MiB,
//! a quarter of `main`'s, and two million levels of arrays rendered, or half
//! a million unclosed `[` explained by the grammar, overflowed it when each
//! level was a call.

use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(who: &str) -> meadow_scratch::Scratch {
    meadow_scratch::scratch!("meadow-json-depth-{}-{who}", std::process::id())
}

/// A package at `dir/name` whose `main` is `main`.
fn package(dir: &Path, name: &str, main: &str) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Meadow.toml"),
        format!(
            "[package]\nname = \"{}\"\n",
            meadow::package::as_package_name(name)
        ),
    )
    .unwrap();
    std::fs::write(root.join("src/Main.mw"), main).unwrap();
    root
}

const DEEP: &str = r#"use Std.Json as J
use Std.String as S
use Std.Thread as Thread

fun deep () : [String] =
  let arrays = S.concat (S.repeat "[" 2000000) (S.repeat "]" 2000000) in
  let objects = S.concat (S.repeat "{\"a\":" 200000) (S.concat "1" (S.repeat "}" 200000)) in
  let unclosed = S.repeat "[" 500000 in
  let indented = S.concat (S.repeat "[" 2000) (S.repeat "]" 2000) in
  let vt = charsToString #[charFromCode 11] in
  let body = S.concatAll [S.concat "[" (S.repeat "1, " 300000), "1", vt, "]"] in
  [
    show (match J.parse arrays with | Ok v -> J.render v == arrays | Err _ -> False),
    show (match J.parse objects with | Ok v -> J.render v == objects | Err _ -> False),
    (match J.parse unclosed with | Ok _ -> "parsed" | Err e -> e),
    (match J.parseSpanned unclosed with | Ok _ -> "parsed" | Err (at, _) -> show at),
    (match J.parse indented with
     | Ok v -> show (S.byteLength (J.renderIndented v))
     | Err e -> e),
    (match J.parse body with | Ok _ -> "parsed" | Err e -> e),
  ]

fun main () : () ! Eff = println (S.join "\n" (Thread.await (Thread.spawn (\() -> deep ()))))
"#;

/// What `DEEP` prints, a line for each of its cases: each round trips, the
/// unclosed text is refused where the scanner stopped, two thousand levels
/// indented are 2 x 2000^2 bytes, and a vertical tab after nine hundred
/// thousand bytes is refused there without the grammar reading up to it.
const WANT: &[&str] = &[
    "True",
    "True",
    "at offset 500000: not JSON, and nested more than 10000 deep, where only JSON is read",
    "(500000, 500000)",
    "8000000",
    "at offset 900002: unexpected vertical tab: JSON's white space is a space, a tab, a line \
     feed or a carriage return",
];

fn runs_deep(args: &[&str]) {
    let dir = scratch(&args.join("-").replace("--", ""));
    let root = package(&dir, "deep", DEEP);
    let out = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(&root)
        .args(args)
        .output()
        .expect("the meadow binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {stderr}");
    let got: Vec<&str> = stdout.lines().rev().take(WANT.len()).collect::<Vec<_>>();
    let got: Vec<&str> = got.into_iter().rev().collect();
    assert_eq!(got, WANT, "{args:?}: {stderr}");
}

#[test]
fn json_nested_past_any_stack_on_glade() {
    runs_deep(&["run", "--offline", "."]);
}

#[test]
fn json_nested_past_any_stack_on_silo() {
    runs_deep(&["run", "--offline", "--runtime", "silo", "."]);
}
