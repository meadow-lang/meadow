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
    // when a thread's `secureBytes` refuses a count.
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
    for engine in [&["--backend", "vm"][..], &["--runtime", "silo"]] {
        let (out, err, status) = run(&dir, engine);
        assert_eq!(status, Some(1), "{engine:?}: {out}{err}");
        assert_eq!(out, "", "{engine:?}: {err}");
        assert!(
            err.lines().any(|l| l == "no catching this"),
            "{engine:?}: {err}"
        );
    }
}
