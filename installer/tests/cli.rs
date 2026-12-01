//! `meadowup` itself, run as a program.

use std::process::{Command, Stdio};

/// `meadowup <args>` with `MEADOW_HOME` set to `home`, run in `dir`.
fn meadowup(dir: &std::path::Path, home: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_meadowup"))
        .args(args)
        .current_dir(dir)
        .env("MEADOW_HOME", home)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn an_empty_or_relative_meadow_home_touches_nothing_in_the_current_directory() {
    let dir = meadowup::scratch_dir("meadowup-cwd").unwrap();
    std::fs::write(dir.join("mine.txt"), "keep").unwrap();
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    for home in ["", ".", "relative"] {
        for args in [
            &["uninstall", "--no-modify-path"][..],
            &["remove", "idyll", "x"],
            &["list"],
        ] {
            let out = meadowup(&dir, home, args);
            assert!(!out.status.success(), "MEADOW_HOME={home:?} {args:?}");
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(said.contains("MEADOW_HOME"), "{said}");
        }
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("mine.txt")).unwrap(),
        "keep"
    );
    assert!(dir.join("bin").is_dir());
    assert!(!dir.join(meadowup::LOCK).exists());
    assert!(!dir.join("relative").exists());

    // `help` still works, and says what is wrong.
    let out = meadowup(&dir, "", &["help"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("MEADOW_HOME is set, but empty"));
}
