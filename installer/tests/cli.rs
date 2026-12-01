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

#[test]
fn a_command_that_installs_nothing_makes_no_home_and_a_failed_install_leaves_none() {
    let base = meadowup::scratch_dir("meadowup-no-home").unwrap();
    let mistyped = base.join("mistyped");
    let home = mistyped.to_str().unwrap();
    for args in [
        &["remove", "idyll", "x"][..],
        &["default", "nightly"],
        &["default", "meadow", "stable-0.4.0"],
        &["uninstall", "--no-modify-path"],
        &["list"],
        &["show"],
    ] {
        meadowup(&base, home, args);
        assert!(!mistyped.exists(), "{args:?} made {home}");
    }
    let out = meadowup(
        &base,
        home,
        &[
            "install",
            "--no-modify-path",
            "--from",
            base.join("nothing-here").to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    assert!(!mistyped.exists(), "a failed install left {home}");
}

#[cfg(unix)]
#[test]
fn the_init_script_hands_curl_the_token_on_its_input_and_not_its_command_line() {
    use std::os::unix::fs::PermissionsExt;
    let dir = meadowup::scratch_dir("meadowup-init-sh").unwrap();
    let fake = dir.join("bin");
    std::fs::create_dir_all(&fake).unwrap();
    // A `curl` that says what it was given, and fails.
    let curl = fake.join("curl");
    std::fs::write(
        &curl,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$OUT/argv\"\ncat > \"$OUT/stdin\"\nexit 22\n",
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("scripts")
        .join("meadowup-init.sh");
    let token = "ghp_not-a-real-token-0123456789";
    let out = Command::new("sh")
        .arg(&script)
        .env("PATH", format!("{}:/usr/bin:/bin", fake.display()))
        .env("GITHUB_TOKEN", token)
        .env("OUT", &*dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let argv = std::fs::read_to_string(dir.join("argv")).unwrap();
    assert!(
        !argv.contains(token),
        "the token is on curl's command line: {argv}"
    );
    assert_eq!(argv.lines().next(), Some("-q"), "{argv}");
    assert!(argv.lines().any(|l| l == "@-"), "{argv}");
    assert!(argv.lines().any(|l| l == "=https"), "{argv}");
    let stdin = std::fs::read_to_string(dir.join("stdin")).unwrap();
    assert_eq!(stdin, format!("Authorization: Bearer {token}\n"));
}
