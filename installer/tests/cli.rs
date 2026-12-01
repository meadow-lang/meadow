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

/// `meadowup <args>` with `MEADOW_HOME` set to `home` and the user's home
/// directory, where shell profiles are, set to `user`.
#[cfg(unix)]
fn meadowup_as(user: &std::path::Path, home: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_meadowup"))
        .args(args)
        .current_dir(user)
        .env("MEADOW_HOME", home)
        .env("HOME", user)
        .env("USERPROFILE", user)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// A directory of binaries `install --from` takes: this meadowup, as both
/// `meadow` and `meadowup`.
#[cfg(unix)]
fn from_dir(base: &std::path::Path) -> std::path::PathBuf {
    let from = base.join("from");
    std::fs::create_dir_all(&from).unwrap();
    let me = env!("CARGO_BIN_EXE_meadowup");
    std::fs::copy(me, from.join(meadowup::exe_name())).unwrap();
    std::fs::copy(me, from.join(meadowup::up_name())).unwrap();
    from
}

#[test]
fn a_home_left_with_only_a_meadowup_put_aside_is_still_uninstalled() {
    // What an uninstall run from bin/meadowup.exe on Windows left, when it
    // took the mark away first: the running image moved aside, and no mark.
    let base = meadowup::scratch_dir("meadowup-stranded").unwrap();
    let home = base.join("home");
    let bin = meadowup::bin_dir(&home);
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join(format!("{}.old", meadowup::up_name())), "old").unwrap();
    let out = meadowup(
        &base,
        home.to_str().unwrap(),
        &["uninstall", "--no-modify-path"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!home.exists(), "the home was left");
}

#[cfg(windows)]
#[test]
fn uninstall_run_from_the_installed_meadowup_takes_everything_once_it_exits() {
    let base = meadowup::scratch_dir("meadowup-self").unwrap();
    let home = base.join("home");
    let bin = meadowup::bin_dir(&home);
    std::fs::create_dir_all(&bin).unwrap();
    let installed = bin.join(meadowup::up_name());
    std::fs::copy(env!("CARGO_BIN_EXE_meadowup"), &installed).unwrap();
    meadowup::uninstall::mark(&home).unwrap();
    let out = Command::new(&installed)
        .args(["uninstall", "--no-modify-path"])
        .env("MEADOW_HOME", &home)
        .current_dir(&base)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The running image is taken once it has exited, by a helper left to
    // wait for it.
    let begun = std::time::Instant::now();
    while home.exists() && begun.elapsed() < std::time::Duration::from_secs(30) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let left: Vec<String> = std::fs::read_dir(&bin)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(!home.exists(), "the home was left, holding bin: {left:?}");
}

#[test]
fn a_failed_install_into_an_empty_directory_leaves_it_empty() {
    let base = meadowup::scratch_dir("meadowup-empty-home").unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = meadowup(
        &base,
        home.to_str().unwrap(),
        &[
            "install",
            "--no-modify-path",
            "--from",
            base.join("nothing-here").to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    let left: Vec<_> = std::fs::read_dir(&home)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "left in the home: {left:?}");
}

#[cfg(unix)]
#[test]
fn a_home_that_is_a_link_named_with_a_trailing_slash_is_uninstalled() {
    let base = meadowup::scratch_dir("meadowup-link-slash").unwrap();
    let real = base.join("real");
    std::fs::create_dir_all(meadowup::bin_dir(&real)).unwrap();
    std::fs::write(meadowup::bin_dir(&real).join("meadow"), "meadow").unwrap();
    meadowup::uninstall::mark(&real).unwrap();
    let link = base.join("link2");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let home = format!("{}/", link.display());
    let out = meadowup(&base, &home, &["uninstall", "--no-modify-path"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        std::fs::symlink_metadata(&link).is_err(),
        "the link was left"
    );
    assert!(!real.exists());
}

#[cfg(unix)]
#[test]
fn an_env_meadowup_did_not_write_is_neither_sourced_nor_unsourced() {
    let base = meadowup::scratch_dir("meadowup-own-env").unwrap();
    let user = base.join("user");
    std::fs::create_dir_all(&user).unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    // The user's own `env` in a home they share, sourced from their own
    // profile line.
    let env = home.join("env");
    std::fs::write(&env, "export MYVAR=1\n").unwrap();
    let profile = format!("# mine\n. \"{}\"\n", env.display());
    std::fs::write(user.join(".profile"), &profile).unwrap();
    let from = from_dir(&base);
    let out = meadowup_as(
        &user,
        home.to_str().unwrap(),
        &["install", "--from", from.to_str().unwrap()],
    );
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !said.contains(". \""),
        "told to source an env meadowup did not write: {said}"
    );
    assert!(said.contains("Add this to your PATH"), "{said}");
    assert_eq!(
        std::fs::read_to_string(user.join(".profile")).unwrap(),
        profile
    );

    let out = meadowup_as(&user, home.to_str().unwrap(), &["uninstall"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(user.join(".profile")).unwrap(),
        profile,
        "uninstall took the user's own line"
    );
    assert_eq!(std::fs::read_to_string(&env).unwrap(), "export MYVAR=1\n");
}
