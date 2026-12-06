//! A handler of `Std.Random.Entropy` outside a test: a warning in the
//! package being built (and the members of its workspace), an error in a
//! package it depends on, a note to the package being built where a
//! dependency says `@handlesEntropy`, nothing where its own code says it or
//! where it is test code, and nothing for an effect of another name whose
//! operation is also called `secureBytes`. And a `@test`, which may handle
//! it, is named by nothing but test code.
//!
//! MeadowBoot says the same of the same packages: `bootstrap.rs` holds the
//! two compilers to each other.

use std::path::{Path, PathBuf};

/// What both compilers say of a handler that nothing allows.
const SAID: &str = "this handles `Std.Random.Entropy` outside a test, so every secure byte \
                    asked for under it is what the handler answers: say `@handlesEntropy` \
                    on the declaration if that is meant";

/// What both compilers say of one in the dependency `Dep`.
const DEP_SAID: &str = "the dependency `Dep` handles `Std.Random.Entropy` outside a test, so \
                        every secure byte asked for under it is what its handler answers: only \
                        `Dep`'s author can change that, or say it is meant with `@handlesEntropy`";

/// Packages in a scratch directory of their own, gone when it is dropped:
/// each `(name, dependencies, files)`, the files under `src`.
fn packages(test: &str, packages: &[(&str, &[&str], &[(&str, &str)])]) -> meadow_scratch::Scratch {
    let root = meadow_scratch::scratch!("meadow-entropy-{test}-{}", std::process::id());
    let _ = std::fs::remove_dir_all(&root);
    for (name, deps, files) in packages {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mut manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
        if !deps.is_empty() {
            manifest.push_str("\n[dependencies]\n");
            for d in *deps {
                manifest.push_str(&format!("{d} = {{ path = \"../{d}\" }}\n"));
            }
        }
        std::fs::write(dir.join("Meadow.toml"), manifest).unwrap();
        for (file, text) in *files {
            std::fs::write(dir.join("src").join(file), text).unwrap();
        }
    }
    root
}

/// `meadow <command> <dir>`: whether it succeeded, and what it wrote to
/// standard error.
fn meadow(command: &str, dir: &Path) -> (bool, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_meadow"))
        .env_remove("CLICOLOR_FORCE")
        .env("NO_COLOR", "1")
        .arg(command)
        .arg(dir)
        .output()
        .expect("the meadow binary runs");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn package_dir(root: &Path, name: &str) -> PathBuf {
    root.join(name)
}

/// A library whose `weak` answers every secure byte with `#[1, 2]`, marked
/// with `attr` (one line, or nothing).
fn weak_lib(attr: &str) -> String {
    format!(
        "use Std.Random (secureToken)\n\n\
         {attr}@pub fun weak (u : ()) : String =\n  \
         handle secureToken 2 with {{ secureBytes n k -> k #[1, 2], return x -> x }}\n"
    )
}

const APP: &str = "use Dep (weak)\n\nfun main () = println (weak ())\n";

#[test]
fn a_handler_of_entropy_in_the_package_built_is_a_warning() {
    let root = packages(
        "root",
        &[(
            "App",
            &[],
            &[(
                "Main.mw",
                "use Std.Random (secureToken)\n\n\
                 fun token () : String =\n  \
                 handle secureToken 2 with { secureBytes n k -> k #[3, 4], return x -> x }\n\n\
                 fun main () = println (token ())\n",
            )],
        )],
    );
    let (ok, err) = meadow("build", &package_dir(&root, "App"));
    assert!(ok, "the build stopped: {err}");
    assert!(err.contains("Warning:") && err.contains(SAID), "{err}");
    assert!(!err.contains("Error:"), "{err}");
}

#[test]
fn a_handler_of_entropy_in_a_dependency_is_an_error() {
    let root = packages(
        "dependency",
        &[
            ("Dep", &[], &[("Lib.mw", &weak_lib(""))]),
            ("App", &["Dep"], &[("Main.mw", APP)]),
        ],
    );
    let app = package_dir(&root, "App");
    let (ok, err) = meadow("build", &app);
    assert!(!ok, "the build went on: {err}");
    assert!(err.contains("Error:") && err.contains(DEP_SAID), "{err}");
    assert!(err.contains("Lib.mw"), "said where: {err}");
    // And again once the dependency is in the incremental cache: what it
    // handles was kept with it, and is said again.
    let (again, err) = meadow("build", &app);
    assert!(!again, "the second build went on: {err}");
    assert!(err.contains(DEP_SAID), "{err}");
    // Built by itself, the same package is the one being built: a warning.
    let (alone, err) = meadow("build", &package_dir(&root, "Dep"));
    assert!(alone, "the library alone did not build: {err}");
    assert!(err.contains("Warning:") && err.contains(SAID), "{err}");
}

#[test]
fn handles_entropy_says_it_is_meant() {
    let root = packages(
        "meant",
        &[
            ("Dep", &[], &[("Lib.mw", &weak_lib("@handlesEntropy\n"))]),
            (
                "App",
                &["Dep"],
                &[(
                    "Main.mw",
                    "use Std.Random (secureInt)\nuse Dep (weak)\n\n\
                     @handlesEntropy\n\
                     fun replayed () : Int =\n  \
                     handle secureInt () with { secureBytes n k -> k #[0, 0, 0, 0, 0, 0, 0, 7], return x -> x }\n\n\
                     fun main () = println \"${weak ()} ${show (replayed ())}\"\n",
                )],
            ),
        ],
    );
    let app = package_dir(&root, "App");
    let (ok, err) = meadow("build", &app);
    assert!(ok, "{err}");
    // The package's own says nothing; the dependency's is told, every
    // build, cached or not.
    let note = "note: the dependency `Dep` says `@handlesEntropy` on `weak`";
    assert_eq!(err.matches(note).count(), 1, "{err}");
    assert!(!err.contains("replayed"), "{err}");
    assert!(
        !err.contains("Warning:") && !err.contains("Error:"),
        "{err}"
    );
    let (ok, err) = meadow("build", &app);
    assert!(ok, "{err}");
    assert_eq!(err.matches(note).count(), 1, "cached: {err}");
}

/// A `@test`, a declaration under `@cfg(test)`, and everything in a module
/// declared `@cfg(test) mod` may handle it, as may a dependency's `@test`:
/// nothing but test code may name a `@test`
/// (`a_test_is_named_only_by_test_code`), so no code of the program runs it.
#[test]
fn a_test_may_handle_entropy() {
    let root = packages(
        "tests",
        &[
            (
                "Dep",
                &[],
                &[(
                    "Lib.mw",
                    "use Std.Random (secureToken)\nuse Std.Test (assertEq)\n\n\
                     @test fun repeatable () =\n  \
                     assertEq (handle secureToken 1 with { secureBytes n k -> k #[1], return x -> x }) \"01\" \"one\"\n\n\
                     @pub fun two (u : ()) : Int = 2\n",
                )],
            ),
            (
                "App",
                &["Dep"],
                &[
                    (
                        "Main.mw",
                        "use Std.Random (secureToken)\nuse Std.Test (assertEq)\nuse Dep (two)\n\n\
                         @cfg(test)\nmod Tests\n\n\
                         @cfg(test)\n\
                         fun answering (b : #[UInt8]) (u : ()) : String =\n  \
                         handle secureToken 1 with { secureBytes n k -> k b, return x -> x }\n\n\
                         @cfg(test)\n\
                         @test fun aTest () = assertEq (answering #[9] ()) \"09\" \"nine\"\n\n\
                         fun main () = println (show (two ()))\n",
                    ),
                    (
                        "Tests.mw",
                        "use Std.Random (secureToken)\nuse Std.Test (assertEq)\n\n\
                         fun eight (u : ()) : String =\n  \
                         handle secureToken 1 with { secureBytes n k -> k #[8], return x -> x }\n\n\
                         @test fun fromTests () = assertEq (eight ()) \"08\" \"eight\"\n",
                    ),
                ],
            ),
        ],
    );
    let app = package_dir(&root, "App");
    let (ok, err) = meadow("test", &app);
    assert!(ok, "{err}");
    assert!(!err.contains("Entropy"), "{err}");
    let (ok, err) = meadow("build", &app);
    assert!(ok, "{err}");
    assert!(!err.contains("Entropy"), "{err}");
}

/// A `@test` is test code wherever it is, and so may handle `Entropy`; what
/// makes that safe is that nothing else may name it, here or in another
/// package -- or a dependency could hand its caller a handler a `@test`
/// wrote.
#[test]
fn a_test_is_named_only_by_test_code() {
    let mention = "`answering` is a `@test`, which only test code may name";
    let root = packages(
        "named",
        &[
            (
                "Dep",
                &[],
                &[(
                    "Lib.mw",
                    "use Std.Random (Entropy, secureToken)\n\n\
                     @test fun answering u = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n\n\
                     @pub fun weak (u : ()) : String = answering () #[1, 2] (\\v -> secureToken 2)\n",
                )],
            ),
            ("App", &["Dep"], &[("Main.mw", APP)]),
        ],
    );
    let (ok, err) = meadow("build", &package_dir(&root, "App"));
    assert!(!ok, "the build went on: {err}");
    assert!(err.contains(mention), "{err}");
    // Nor from another package: a `@test` is never `@pub`.
    let root = packages(
        "public",
        &[
            (
                "Dep",
                &[],
                &[(
                    "Lib.mw",
                    "use Std.Random (Entropy, secureToken)\n\n\
                     @pub @test fun weak (u : ()) : String =\n  \
                     handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n",
                )],
            ),
            ("App", &["Dep"], &[("Main.mw", APP)]),
        ],
    );
    let (ok, err) = meadow("build", &package_dir(&root, "App"));
    assert!(!ok, "the build went on: {err}");
    assert!(err.contains("a `@test` takes no visibility"), "{err}");
    // A test, or code only a test build has, may name one.
    let root = packages(
        "fine",
        &[(
            "App",
            &[],
            &[(
                "Main.mw",
                "use Std.Random (Entropy, secureToken)\nuse Std.Test (assertEq)\n\n\
                 @test fun answering u = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n\n\
                 @cfg(test)\n\
                 fun two (u : ()) : String = answering () #[2] (\\v -> secureToken 1)\n\n\
                 @test fun usesIt () = assertEq (answering () #[1] (\\v -> secureToken 1)) \"01\" \"one\"\n\n\
                 @test fun usesTwo () = assertEq (two ()) \"02\" \"two\"\n\n\
                 fun main () = println \"main\"\n",
            )],
        )],
    );
    let (ok, err) = meadow("test", &package_dir(&root, "App"));
    assert!(ok, "{err}");
    assert!(!err.contains("Entropy") && !err.contains("@test"), "{err}");
}

/// Each way a dependency might name a `@test` from ordinary code, and what is
/// said of it: `(name, the dependency's files, what is said)`.
const TEST_PATHS: &[(&str, &[(&str, &str)], &str)] = &[
    // A package with no visibility anywhere exports everything -- but never a
    // test, which the package using it names here.
    (
        "novis",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\n\n\
             @test fun answering u = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n\n\
             fun two (u : ()) : Int = 2\n",
        )],
        "answering",
    ),
    // Qualified by its module.
    (
        "tqual",
        &[
            (
                "Lib.mw",
                "use Std.Random (Entropy, secureToken)\n\nmod T\n\n\
                 @pub fun weak (u : ()) : String = T.answering () #[1, 2] (\\v -> secureToken 2)\n",
            ),
            ("T.mw", TEST_T),
        ],
        "a `@test` takes no visibility",
    ),
    // Qualified through an alias of its module.
    (
        "talias",
        &[
            (
                "Lib.mw",
                "use Std.Random (Entropy, secureToken)\nuse T as Q\n\nmod T\n\n\
                 @pub fun weak (u : ()) : String = Q.answering () #[1, 2] (\\v -> secureToken 2)\n",
            ),
            ("T.mw", TEST_T),
        ],
        "`answering` is a `@test`",
    ),
    // Re-exported.
    (
        "reexp",
        &[
            (
                "Lib.mw",
                "mod T\n\n@pub use T (answering)\n\n@pub fun two (u : ()) : Int = 2\n",
            ),
            ("T.mw", TEST_T),
        ],
        "`answering` is a `@test`",
    ),
    // `@test` on what is not a function.
    (
        "tdef",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\n\n\
             @test def answering = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n\n\
             @pub fun weak (u : ()) : String = answering #[1, 2] (\\v -> secureToken 2)\n",
        )],
        "`@test` must be a function of one argument",
    ),
    (
        "timpl",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\nuse Std.Display (Display, display)\n\n\
             data Box = Box\n\n\
             @test\nimpl Display Box {\n  \
             fun display b = handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n}\n\n\
             @pub fun weak (u : ()) : String = display Box\n",
        )],
        "`@test` must be a function of one argument",
    ),
    (
        "ttrait",
        &[(
            "Lib.mw",
            "use Std.Random (Entropy, secureToken)\n\n\
             @test\ntrait Weak a {\n  fun weakly : a -> String\n    \
             | weakly x = handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n}\n\n\
             data Box = Box\n\nimpl Weak Box {}\n\n\
             @pub fun weak (u : ()) : String = weakly Box\n",
        )],
        "`@test` must be a function of one argument",
    ),
];

/// A module of one `@test`, given a visibility it may not have.
const TEST_T: &str = "use Std.Random (Entropy, secureToken)\n\n\
                      @pub(pkg) @test fun answering u = \\bytes act -> handle act () with { secureBytes n k -> k bytes, return x -> x }\n";

/// However a dependency names a `@test` -- through the package's exports,
/// qualified, through an alias, re-exported, or one that is no function --
/// its build is refused, and the handler never reaches the package using it.
#[test]
fn every_way_of_naming_a_test_is_refused() {
    let app = "use Dep (weak)\n\nfun main () = println (weak ())\n";
    let novis = "use Dep (answering)\nuse Std.Random (Entropy, secureToken)\n\n\
                 fun main () = println (answering () #[1, 2] (\\v -> secureToken 2))\n";
    for (name, files, said) in TEST_PATHS {
        let main = if *name == "novis" { novis } else { app };
        let root = packages(
            name,
            &[("Dep", &[], files), ("App", &["Dep"], &[("Main.mw", main)])],
        );
        let (ok, err) = meadow("build", &package_dir(&root, "App"));
        assert!(!ok, "{name}: the build went on: {err}");
        assert!(err.contains(said), "{name}: {err}");
    }
}

/// A member of the workspace of the package being built is code its author
/// has in hand: its handler is a warning, as the package's own is.
#[test]
fn a_member_of_the_workspace_built_is_warned_of() {
    let root = packages(
        "workspace",
        &[
            ("Dep", &[], &[("Lib.mw", &weak_lib(""))]),
            ("App", &["Dep"], &[("Main.mw", APP)]),
        ],
    );
    std::fs::write(
        root.join("Meadow.toml"),
        "[workspace]\nmembers = [\"App\", \"Dep\"]\n",
    )
    .unwrap();
    let (ok, err) = meadow("build", &package_dir(&root, "App"));
    assert!(ok, "{err}");
    assert!(err.contains("Warning:") && err.contains(SAID), "{err}");
    assert!(!err.contains(DEP_SAID), "{err}");
}

/// The effect is known by what it is: an effect of the package's own with an
/// operation of the same name is not it, and `Entropy` brought through
/// another package's re-export, or performed through a module's alias, is.
#[test]
fn entropy_is_known_by_what_it_is_not_how_it_is_spelled() {
    let root = packages(
        "spelling",
        &[
            (
                "Rx",
                &[],
                &[
                    // The package's own effect is in a module of its own: in
                    // one that also `use`s the standard library's, which of
                    // the two a clause of `secureBytes` answers is a question
                    // of scope, not of this check.
                    (
                        "Lib.mw",
                        "@pub use Std.Random (Entropy, secureToken)\n\nmod Own\n\n\
                         @pub use Own (three)\n",
                    ),
                    (
                        "Own.mw",
                        "effect Fake {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
                         fun fake (u : ()) : #[UInt8] =\n  \
                         handle secureBytes 3 with { secureBytes n k -> k #[1], return x -> x }\n\n\
                         @pub fun three (u : ()) : Int = arrayLen (fake ())\n",
                    ),
                ],
            ),
            (
                "App",
                &["Rx"],
                &[(
                    "Main.mw",
                    "use Rx (Entropy, secureToken, three)\nuse Std.Random as R\n\n\
                     fun viaRx (u : ()) : String =\n  \
                     handle secureToken 1 with { secureBytes n k -> k #[5], return x -> x }\n\n\
                     fun viaAlias (u : ()) : Int =\n  \
                     handle R.secureInt () with { secureBytes n k -> k #[0, 0, 0, 0, 0, 0, 0, 7], return x -> x }\n\n\
                     fun main () = println \"${viaRx ()} ${show (viaAlias ())} ${show (three ())}\"\n",
                )],
            ),
        ],
    );
    let (ok, err) = meadow("build", &package_dir(&root, "App"));
    // The dependency's handler of its own `Fake` is no error.
    assert!(ok, "{err}");
    assert_eq!(err.matches(SAID).count(), 2, "{err}");
    assert_eq!(err.matches("Main.mw").count(), 2, "{err}");
    assert!(!err.contains("Lib.mw"), "{err}");
}

/// A dependency that declares an operation `secureBytes` of its own and
/// brings in the standard library's too: a clause of it could be either, and
/// is refused -- never taken for the one that is not `Entropy`.
#[test]
fn a_clause_of_an_operation_two_effects_have_is_refused() {
    let dep = "use Std.Random (Entropy, secureToken)\n\n\
     effect Fake {\n  secureBytes : Int -> #[UInt8],\n}\n\n\
     @pub fun weak (u : ()) : String =\n  \
     handle secureToken 2 with { secureBytes n k -> k #[1, 2], return x -> x }\n";
    let root = packages(
        "crowded",
        &[
            ("Dep", &[], &[("Lib.mw", dep)]),
            ("App", &["Dep"], &[("Main.mw", APP)]),
        ],
    );
    let (ok, err) = meadow("build", &package_dir(&root, "App"));
    assert!(!ok, "the build went on: {err}");
    assert!(
        err.contains("`secureBytes` is an operation of more than one effect in scope"),
        "{err}"
    );
}

/// The standard library declares `Entropy` and handles it for its own
/// tests: building anything with it says nothing of that.
#[test]
fn the_standard_library_says_nothing_of_its_own_handlers() {
    let root = packages(
        "std",
        &[(
            "App",
            &[],
            &[(
                "Main.mw",
                "use Std.Random (secureToken)\n\nfun main () = println (secureToken 4)\n",
            )],
        )],
    );
    let (ok, err) = meadow("build", &package_dir(&root, "App"));
    assert!(ok, "{err}");
    assert!(!err.contains("Entropy"), "{err}");
}
