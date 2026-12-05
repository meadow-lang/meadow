//! `Std.Exn.abort`: the program stops where it is called, with the message on
//! standard error and status 1, on every engine -- each from code of its own
//! in a process of its own -- and in a thread other than the first it fails
//! that thread, as any runtime failure does.

/// Every way the Rust `meadow` runs a program, debug and release.
const ENGINES: [&[&str]; 7] = [
    &["--backend", "vm"],
    &["--backend", "jit"],
    &["--backend", "aot"],
    &["--cek"],
    &["--runtime", "silo"],
    &["--release"],
    &["--release", "--runtime", "silo"],
];

/// A package of `main` in a scratch directory of its own, gone when it is
/// dropped.
fn package(name: &str, main: &str) -> meadow_scratch::Scratch {
    let dir = meadow_scratch::scratch!("meadow-abort-{name}-{}", std::process::id());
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

/// What `meadow run` with `engine` printed, on each stream, and its status.
fn run(dir: &std::path::Path, engine: &[&str]) -> (String, String, Option<i32>) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(dir)
        .arg("run")
        .args(engine)
        .arg(".")
        .output()
        .expect("the meadow binary runs");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code(),
    )
}

#[test]
fn abort_stops_the_program_with_its_message_on_every_engine() {
    // Where a value is wanted, and of a type it has to stand for.
    let dir = package(
        "Stops",
        "use Std.Exn (abort)\n\n\
         fun main () =\n  \
         let u = println \"before\" in\n  \
         let n = 1 + abort \"stopped: on purpose\" in\n  \
         println \"after ${n}\"\n",
    );
    for engine in ENGINES {
        let (out, err, status) = run(&dir, engine);
        assert_eq!(status, Some(1), "{engine:?}: {out}{err}");
        assert_eq!(out, "before\n", "{engine:?}: {err}");
        assert!(
            err.lines().any(|l| l == "stopped: on purpose"),
            "{engine:?}: {err}"
        );
    }
}

#[test]
fn abort_in_a_thread_fails_that_thread_and_whoever_awaits_it() {
    let awaited = package(
        "Awaited",
        "use Std.Exn (abort)\nuse Std.Thread (spawn, await)\n\n\
         fun main () =\n  \
         let t = spawn (\\u -> 1 + abort \"in a thread\") in\n  \
         let u = println \"spawned\" in\n  \
         let r = await t in\n  \
         println \"after ${r}\"\n",
    );
    // Nobody awaits it: the thread fails and the program goes on, as it does
    // when a thread's `secureBytes` refuses a count -- and the message is not
    // shown, on any engine.
    let alone = package(
        "Alone",
        "use Std.Exn (abort)\nuse Std.Thread (spawn)\nuse Std.Time (sleep)\n\n\
         fun main () =\n  \
         let t = spawn (\\u -> 1 + abort \"in a thread\") in\n  \
         let w = sleep 100 in\n  \
         println \"main went on\"\n",
    );
    for engine in ENGINES {
        let (out, err, status) = run(&awaited, engine);
        assert_eq!(status, Some(1), "{engine:?}: {out}{err}");
        assert_eq!(out, "spawned\n", "{engine:?}: {err}");
        assert!(err.lines().any(|l| l == "in a thread"), "{engine:?}: {err}");
        let (out, err, status) = run(&alone, engine);
        assert_eq!(status, Some(0), "{engine:?}: {out}{err}");
        assert_eq!(out, "main went on\n", "{engine:?}: {err}");
        assert!(!err.contains("in a thread"), "{engine:?}: {err}");
    }
}

#[test]
fn no_handler_catches_abort() {
    // It performs nothing, so `toResult` -- a handler of `Exn` -- has nothing
    // to take, and the program stops inside it.
    let dir = package(
        "Uncaught",
        "use Std.Exn (abort, raise, toResult)\n\n\
         fun main () =\n  \
         println \"${toResult (\\u -> if False then raise \"caught\" else abort \"no catching this\" + 1):?}\"\n",
    );
    for engine in ENGINES {
        let (out, err, status) = run(&dir, engine);
        assert_eq!(status, Some(1), "{engine:?}: {out}{err}");
        assert_eq!(out, "", "{engine:?}: {err}");
        assert!(
            err.lines().any(|l| l == "no catching this"),
            "{engine:?}: {err}"
        );
    }
}

/// What a test of `program` says on every engine: its status, its whole
/// standard output, and the one line its standard error must have, if any.
fn says(name: &str, program: &str, status: i32, out: &str, err_line: Option<&str>) {
    let dir = package(name, program);
    for engine in ENGINES {
        let (said, err, code) = run(&dir, engine);
        assert_eq!(code, Some(status), "{engine:?}: {said}{err}");
        assert_eq!(said, out, "{engine:?}: {err}");
        if let Some(line) = err_line {
            assert!(err.lines().any(|l| l == line), "{engine:?}: {err}");
        }
    }
}

#[test]
fn abort_in_a_transaction_commits_nothing() {
    // The thread fails inside `atomically`: what it wrote is never committed,
    // and another thread still reads the `TVar` as it was.
    says(
        "Txn",
        "use Std.Exn (abort)\n\
         use Std.Stm (newTVarIO, writeTVar, readTVarIO, atomically)\n\
         use Std.Thread (spawn)\nuse Std.Time (sleep)\n\n\
         fun main () =\n  \
         let tv = newTVarIO 0 in\n  \
         let t = spawn (\\u -> atomically (\\v -> let w = writeTVar tv 1 in abort \"mid-transaction\")) in\n  \
         let s = sleep 100 in\n  \
         println \"${readTVarIO tv}\"\n",
        0,
        "0\n",
        None,
    );
}

#[test]
fn abort_in_a_release_stops_the_program_after_the_body() {
    says(
        "Released",
        "use Std.Exn (abort)\nuse Std.Thread (defer)\n\n\
         fun main () =\n  \
         let u = defer (\\v -> abort \"in a release\") in\n  \
         println \"body done\"\n",
        1,
        "body done\n",
        Some("in a release"),
    );
}

#[test]
fn a_top_level_abort_fires_when_it_is_read_and_never_if_it_is_not() {
    says(
        "Lazy",
        "use Std.Exn (abort)\n\n\
         def never : Int = abort \"never read\"\n\n\
         def once : Int = abort \"read at last\"\n\n\
         fun main () =\n  \
         let u = println \"before\" in\n  \
         println \"${once + 1}\"\n",
        1,
        "before\n",
        Some("read at last"),
    );
}
