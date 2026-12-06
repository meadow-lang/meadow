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

/// Say, where whoever runs the tests sees it even with the output of passing
/// tests hidden, that a test checked nothing: what it needs cannot be made
/// here (`why`).
#[cfg(unix)]
fn skipped(why: &str) {
    use std::io::Write;
    let test = std::thread::current()
        .name()
        .unwrap_or("a test")
        .to_string();
    let _ = writeln!(std::io::stderr(), "note: {test} checked nothing: {why}");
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
        // Which profiles are made follows the login shell.
        .env("SHELL", "/bin/sh")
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
fn uninstall_run_from_the_installed_meadowup_names_it_and_deletes_nothing_later() {
    let base = meadowup::scratch_dir("meadowup-self").unwrap();
    let home = base.join("home");
    let bin = meadowup::bin_dir(&home);
    std::fs::create_dir_all(&bin).unwrap();
    let installed = bin.join(meadowup::up_name());
    std::fs::copy(env!("CARGO_BIN_EXE_meadowup"), &installed).unwrap();
    meadowup::uninstall::mark(&home).unwrap();
    // Someone's files, which a junction put where meadowup.exe.old was
    // will point at.
    let victim = base.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("precious.txt"), "mine").unwrap();
    // Its output to a file, not a pipe: waiting for a pipe to close would
    // wait for anything it left running too.
    let log = base.join("said.txt");
    let status = Command::new(&installed)
        .args(["uninstall", "--no-modify-path"])
        .env("MEADOW_HOME", &home)
        .current_dir(&base)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(Stdio::from(
            std::fs::OpenOptions::new().append(true).open(&log).unwrap(),
        ))
        .status()
        .unwrap();
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(status.success(), "{said}");
    let aside = bin.join(format!("{}.old", meadowup::up_name()));
    assert!(
        said.contains(&aside.display().to_string()),
        "the file left is not named: {said}"
    );
    // Replaced by a junction while anything left to delete it could be
    // waiting.
    std::fs::remove_file(&aside).unwrap();
    let made = Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&aside)
        .arg(&victim)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    std::thread::sleep(std::time::Duration::from_secs(10));
    assert!(
        victim.join("precious.txt").is_file(),
        "the junction was followed"
    );
    assert!(
        home.join(meadowup::uninstall::MARKER).is_file(),
        "the home's mark was taken while it was left"
    );
    // With the junction gone, a second uninstall finishes the first.
    std::fs::remove_dir(&aside).unwrap();
    std::fs::write(&aside, "old").unwrap();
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
    assert!(!home.exists());
}

#[test]
fn a_failed_install_into_a_home_meadow_already_marked_leaves_it_as_it_was() {
    let base = meadowup::scratch_dir("meadowup-marked-fail").unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    meadowup::uninstall::mark(&home).unwrap();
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
    // A home that is meadow's keeps what a run put in it, the lock file
    // among them: only what a run made of a home that was not is undone.
    assert!(home.join(meadowup::uninstall::MARKER).is_file());
    assert!(home.join(meadowup::LOCK).is_file());
}

#[cfg(unix)]
#[test]
fn an_env_a_profile_still_sources_is_kept_by_uninstall() {
    use std::os::unix::fs::PermissionsExt;
    let base = meadowup::scratch_dir("meadowup-ro-profile").unwrap();
    let user = base.join("user");
    std::fs::create_dir_all(&user).unwrap();
    for p in [".profile", ".bashrc"] {
        std::fs::write(user.join(p), "# mine\n").unwrap();
    }
    let home = base.join("home");
    let from = from_dir(&base);
    let out = meadowup_as(
        &user,
        home.to_str().unwrap(),
        &["install", "--from", from.to_str().unwrap()],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env = home.join("env");
    assert!(
        std::fs::read_to_string(user.join(".profile"))
            .unwrap()
            .contains(&env.display().to_string())
    );
    // A profile that cannot be written.
    std::fs::set_permissions(
        user.join(".profile"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    if std::fs::OpenOptions::new()
        .append(true)
        .open(user.join(".profile"))
        .is_ok()
    {
        skipped("no permission stops what runs as root");
        return;
    }
    let out = meadowup_as(&user, home.to_str().unwrap(), &["uninstall"]);
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(said.contains(".profile"), "{said}");
    assert!(
        env.is_file(),
        "env was taken while .profile still sources it"
    );
    assert!(
        !std::fs::read_to_string(user.join(".bashrc"))
            .unwrap()
            .contains(&env.display().to_string()),
        "the next profile was left as it was"
    );
    // Once the profile can be written, the next uninstall finishes: the home
    // is still known for meadow's.
    std::fs::set_permissions(
        user.join(".profile"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let out = meadowup_as(&user, home.to_str().unwrap(), &["uninstall"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !home.exists(),
        "the home was left after the second uninstall"
    );
    assert!(
        !std::fs::read_to_string(user.join(".profile"))
            .unwrap()
            .contains(&env.display().to_string()),
        "the second uninstall left meadow in .profile"
    );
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
        !said.contains("run:  . "),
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

/// A directory of binaries `install idyll --from` takes: this meadowup as
/// `idyll`, which says its version as an Idyll would, and no `requires`, so
/// that no meadow is needed -- Idyll is all that is installed.
fn idyll_from(base: &std::path::Path) -> std::path::PathBuf {
    let from = base.join("idyll-from");
    std::fs::create_dir_all(&from).unwrap();
    std::fs::copy(
        env!("CARGO_BIN_EXE_meadowup"),
        from.join(meadowup::lang::exe("idyll")),
    )
    .unwrap();
    from
}

#[test]
fn idyll_installed_alone_is_in_bin_and_runs_and_uninstall_takes_it() {
    let base = meadowup::scratch_dir("meadowup-idyll-alone").unwrap();
    let home = base.join("home");
    let home_s = home.to_str().unwrap();
    let from = idyll_from(&base);
    let out = meadowup(
        &base,
        home_s,
        &[
            "install",
            "idyll",
            "--no-modify-path",
            "--from",
            from.to_str().unwrap(),
        ],
    );
    let said = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bin = meadowup::bin_dir(&home);
    let idyll = bin.join(meadowup::lang::exe("idyll"));
    assert!(idyll.is_file(), "no idyll in bin");
    assert!(!bin.join(meadowup::exe_name()).exists());
    let ran = Command::new(&idyll)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(ran.status.success(), "bin/idyll did not run");
    assert!(
        said.contains(&format!("Add this to your PATH: {}", bin.display())),
        "{said}"
    );

    let out = meadowup(&base, home_s, &["which", "idyll"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        idyll.display().to_string()
    );

    let out = meadowup(&base, home_s, &["uninstall", "--no-modify-path"]);
    let said = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.contains("idyll uninstalled"), "{said}");
    assert!(!home.exists(), "the home was left");
}

#[cfg(unix)]
#[test]
fn idyll_installed_alone_is_on_a_new_login_shells_path_until_uninstalled() {
    let base = meadowup::scratch_dir("meadowup-idyll-path").unwrap();
    let user = base.join("user");
    std::fs::create_dir_all(&user).unwrap();
    // Only `.bashrc`, which no login shell reads.
    std::fs::write(user.join(".bashrc"), "# mine\n").unwrap();
    let home = base.join("home");
    let home_s = home.to_str().unwrap();
    let from = idyll_from(&base);
    let out = meadowup_as(
        &user,
        home_s,
        &["install", "idyll", "--from", from.to_str().unwrap()],
    );
    let said = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env = home.join("env");
    assert!(
        said.contains(&format!("Open a new shell, or run:  . '{}'", env.display())),
        "{said}"
    );
    let idyll = meadowup::bin_dir(&home).join("idyll");
    let login = |user: &std::path::Path| {
        Command::new("sh")
            .args(["-lc", "command -v idyll"])
            .env_clear()
            .env("HOME", user)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let found = login(&user);
    assert_eq!(
        String::from_utf8_lossy(&found.stdout).trim(),
        idyll.display().to_string(),
        "{}",
        String::from_utf8_lossy(&found.stderr)
    );
    for p in [".bashrc", ".profile"] {
        let text = std::fs::read_to_string(user.join(p)).unwrap();
        assert!(text.contains(&env.display().to_string()), "{p}: {text}");
    }

    let out = meadowup_as(&user, home_s, &["uninstall"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!home.exists(), "the home was left");
    assert!(!login(&user).status.success(), "idyll is still found");
    // `.bashrc` is as it was, and the `.profile` meadowup made is gone.
    assert_eq!(
        std::fs::read_to_string(user.join(".bashrc")).unwrap(),
        "# mine\n"
    );
    assert!(
        std::fs::symlink_metadata(user.join(".profile")).is_err(),
        "the .profile meadowup made was left"
    );
}

/// `meadowup tui` with its output a pipe, and `vars` set: what it printed,
/// and what it said on stderr.
fn tui_piped(vars: &[(&str, &str)]) -> (std::process::ExitStatus, String, String) {
    let base = meadowup::scratch_dir("meadowup-cli-tui").unwrap();
    let home = base.join("home");
    let mut command = Command::new(env!("CARGO_BIN_EXE_meadowup"));
    command
        .arg("tui")
        .current_dir(&*base)
        .env("MEADOW_HOME", &home)
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CLICOLOR")
        .stdin(Stdio::null());
    for (k, v) in vars {
        command.env(k, v);
    }
    let out = command.output().unwrap();
    // Looking, and printing, makes no home.
    assert!(!home.exists(), "`meadowup tui` made {}", home.display());
    (
        out.status,
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn tui_into_a_pipe_prints_every_tool_plainly_instead_of_drawing() {
    let (status, out, err) = tui_piped(&[]);
    assert!(status.success(), "{err}");
    for tool in ["meadow", "meadowup", "meadow-fmt", "idyll", "idyll-fmt"] {
        assert!(out.contains(tool), "{tool} is not listed:\n{out}");
    }
    assert!(out.contains("everything at once"), "{out}");
    assert!(out.contains("not yet available"), "{out}");
    // Not a terminal: no escape of any kind, on either stream.
    assert!(!out.contains('\x1b'), "{out:?}");
    assert!(!err.contains('\x1b'), "{err:?}");
    assert!(err.contains("only on a terminal"), "{err}");
}

#[test]
fn a_dumb_terminal_and_no_color_get_no_escapes_and_clicolor_force_does() {
    let (_, out, err) = tui_piped(&[("TERM", "dumb")]);
    assert!(
        !out.contains('\x1b') && !err.contains('\x1b'),
        "{out:?}{err:?}"
    );
    // Forced, the line on stderr is coloured though it is a pipe...
    let (_, out, err) = tui_piped(&[("CLICOLOR_FORCE", "1")]);
    assert!(err.contains("\x1b["), "{err:?}");
    // ...but the list printed never is.
    assert!(!out.contains('\x1b'), "{out:?}");
    // And NO_COLOR wins over it.
    let (_, _, err) = tui_piped(&[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")]);
    assert!(!err.contains('\x1b'), "{err:?}");
}

/// What the init script does, given `args`: its `curl` and `uname`
/// stand-ins say this is x86-64 Linux, and the meadowup it "downloads"
/// is `meadowup`. The arguments meadowup was run with, or what the script
/// said as it failed.
#[cfg(unix)]
fn init_with(args: &[&str], meadowup: Fake) -> Result<Vec<String>, String> {
    use std::os::unix::fs::PermissionsExt;
    let dir = meadowup::scratch_dir("meadowup-init-args").unwrap();
    let fake = dir.join("bin");
    std::fs::create_dir_all(&fake).unwrap();
    let help = match meadowup {
        Fake::KnowsBundle => "  install bundle",
        Fake::FromBefore => "  install      put the latest Meadow on this machine",
        Fake::Broken => "",
    };
    let meadowup = match meadowup {
        // An error page saved in its place: no program at all.
        Fake::Broken => "<html>rate limited</html>\n".to_string(),
        _ => [
            "#!/bin/sh".to_string(),
            format!("if [ \"$1\" = help ]; then echo '{help}'; exit 0; fi"),
            "[ \"$1\" = --version ] && { echo 'meadowup 0.5.0'; exit 0; }".to_string(),
            "for a in \"$@\"; do echo \"$a\"; done > \"$OUT/args\"".to_string(),
            String::new(),
        ]
        .join("\n"),
    };
    let curl = [
        "#!/bin/sh",
        "while [ $# -gt 0 ]; do",
        "  if [ \"$1\" = -o ]; then out=\"$2\"; fi",
        "  shift",
        "done",
        "cp \"$OUT/meadowup\" \"$out\"",
        "",
    ]
    .join("\n");
    let uname = [
        "#!/bin/sh",
        "case \"$1\" in -s) echo Linux ;; -m) echo x86_64 ;; *) echo GNU/Linux ;; esac",
        "",
    ]
    .join("\n");
    for (path, text) in [
        (dir.join("meadowup"), meadowup),
        (fake.join("curl"), curl),
        (fake.join("uname"), uname),
    ] {
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("scripts")
        .join("meadowup-init.sh");
    let out = Command::new("sh")
        .arg(&script)
        .args(args)
        .env("PATH", format!("{}:/usr/bin:/bin", fake.display()))
        .env_remove("GITHUB_TOKEN")
        .env("OUT", &*dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(std::fs::read_to_string(dir.join("args"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect())
}

/// The meadowup the init script's stand-in `curl` hands it.
#[cfg(unix)]
enum Fake {
    /// One that knows the bundle.
    KnowsBundle,
    /// One from before the bundle, as 0.4.0's is.
    FromBefore,
    /// Not a program that runs.
    Broken,
}

#[cfg(unix)]
#[test]
fn the_init_script_installs_the_bundle_when_asked() {
    let run = |args: &[&str]| init_with(args, Fake::KnowsBundle).unwrap();
    assert_eq!(run(&[]), ["install"]);
    assert_eq!(run(&["--bundle"]), ["install", "bundle"]);
    assert_eq!(
        run(&["--bundle", "nightly", "--no-modify-path"]),
        ["install", "bundle", "nightly", "--no-modify-path"]
    );
    assert_eq!(
        run(&["--version", "v0.5.0", "--bundle"]),
        ["install", "bundle", "--version", "v0.5.0"]
    );
}

#[cfg(unix)]
#[test]
fn the_init_script_refuses_the_bundle_with_a_meadowup_from_before_it() {
    let said = init_with(&["--bundle"], Fake::FromBefore).unwrap_err();
    assert!(
        said.contains("--bundle needs meadowup 0.5.0 or later"),
        "{said}"
    );
    assert!(said.contains("--version nightly --bundle"), "{said}");
    // Without --bundle, the older meadowup is run as it always was.
    assert_eq!(init_with(&[], Fake::FromBefore).unwrap(), ["install"]);
}

#[cfg(unix)]
#[test]
fn the_init_script_says_when_the_meadowup_it_downloaded_does_not_run() {
    for args in [&[][..], &["--bundle"]] {
        let said = init_with(args, Fake::Broken).unwrap_err();
        assert!(said.contains("does not run here"), "{said}");
        assert!(!said.contains("0.5.0 or later"), "{said}");
    }
}

#[cfg(unix)]
#[test]
fn the_init_script_refuses_a_bundles_channel_with_a_version() {
    let said = init_with(
        &["--bundle", "nightly", "--version", "v0.5.0"],
        Fake::KnowsBundle,
    )
    .unwrap_err();
    assert!(said.contains("give one of them"), "{said}");
}
