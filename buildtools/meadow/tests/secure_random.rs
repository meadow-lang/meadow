//! `Std.Random.secureBytes`: the operating system's secure generator, as
//! every engine answers it -- Glade's VM, JIT and native code, the CEK
//! machine, and Silo -- each from code of its own in a process of its own.
//!
//! What a single run can say is in `Std.Random`'s own tests; these add what
//! only separate processes and engines can: that two runs do not agree, and
//! that a count the runtime refuses stops the program on each.

/// Every way the Rust `meadow` runs a program.
const ENGINES: [&[&str]; 5] = [
    &["--backend", "vm"],
    &["--backend", "jit"],
    &["--backend", "aot"],
    &["--cek"],
    &["--runtime", "silo"],
];

/// A program that checks what holds of every draw, then prints one token:
/// its first line is the same on every run, its second never is.
const DRAWS: &str = r#"use Std.Random (secureBytes, secureToken, secureInt, withSeed, nextInt)

fun main () =
  let a = secureBytes 16 in
  let b = secureBytes 16 in
  let big = secureBytes 1048576 in
  let seeded1 = withSeed 42 (\u -> (nextInt (), secureToken 32)) in
  let seeded2 = withSeed 42 (\u -> (nextInt (), secureToken 32)) in
  let sameSeeded = match (seeded1, seeded2) with | ((n1, t1), (n2, t2)) -> (n1 == n2, t1 == t2) in
  let u =
    println
      "${arrayLen a} ${arrayLen (secureBytes 0)} ${arrayLen big} ${bytesToHex a == bytesToHex b} ${sameSeeded:?} ${stringByteLength (secureToken 16)} ${secureInt () == secureInt ()}"
  in
  println (secureToken 32)
"#;

/// What [`DRAWS`]'s first line says: 16 bytes, none, a mebibyte; two draws
/// that differ; under one seed twice, the seeded draw the same and the
/// secure one not; 32 hex digits for 16 bytes; two `Int`s that differ.
const CHECKED: &str = "16 0 1048576 False (True, False) 32 False";

/// A program that asks for a negative count, between two lines.
const NEGATIVE: &str = r#"use Std.Random (secureBytes)

fun main () =
  let u = println "before" in
  let b = secureBytes (0 - 1) in
  println "after ${arrayLen b}"
"#;

/// A package of `main` in a scratch directory of its own, gone when it is
/// dropped.
fn package(name: &str, main: &str) -> meadow_scratch::Scratch {
    let dir = meadow_scratch::scratch!("meadow-secure-{name}-{}", std::process::id());
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Meadow.toml"),
        format!("[package]\nname = \"{name}\"\n"),
    )
    .unwrap();
    std::fs::write(dir.join("src/Main.mw"), main).unwrap();
    dir
}

fn run(dir: &std::path::Path, engine: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(dir)
        .arg("run")
        .args(engine)
        .arg(".")
        .output()
        .expect("the meadow binary runs")
}

#[test]
fn every_engine_answers_secure_bytes_from_the_system() {
    let dir = package("Draws", DRAWS);
    for engine in ENGINES {
        let mut tokens = Vec::new();
        for _ in 0..2 {
            let out = run(&dir, engine);
            let said = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(
                out.status.success(),
                "{engine:?}: {said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = said.lines().collect();
            assert_eq!(lines.len(), 2, "{engine:?}: {said}");
            assert_eq!(lines[0], CHECKED, "{engine:?}");
            assert_eq!(lines[1].len(), 64, "{engine:?}: {said}");
            assert!(
                lines[1].bytes().all(|c| c.is_ascii_hexdigit()),
                "{engine:?}: {said}"
            );
            tokens.push(lines[1].to_string());
        }
        // Two processes, each seeding nothing, never agree.
        assert_ne!(tokens[0], tokens[1], "{engine:?}");
    }
}

#[test]
fn every_engine_refuses_a_negative_count() {
    let dir = package("Negative", NEGATIVE);
    for engine in ENGINES {
        let out = run(&dir, engine);
        let said = String::from_utf8_lossy(&out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{engine:?} went on: {said}{err}");
        assert!(!said.contains("after"), "{engine:?} went on: {said}");
        assert!(
            err.contains("cannot be negative"),
            "{engine:?} said: {said}{err}"
        );
    }
}
