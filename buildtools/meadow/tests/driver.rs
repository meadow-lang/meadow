//! What a program run by `meadow` gets from the command line and gives back to
//! it: its arguments, bytes written as they are, a bytecode image run or linked
//! on its own -- and nothing at all when it does not compile.

use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(who: &str) -> meadow_scratch::Scratch {
    meadow_scratch::scratch!("meadow-driver-{}-{who}", std::process::id())
}

/// A package at `dir/name` whose `main` is `main`. The directory is called
/// what this test calls it; the package is called what a package is called.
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

fn meadow(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("the meadow binary runs");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Fifty threads, each keeping a compact in a table in a `Ref` that is written
/// under a handler -- what a query's thread keeps its answers in -- and
/// ending. Found by Lingua's session, reduced from a database whose answers
/// were never let go.
const KEPT_IN_A_REF: &str = r#"use Std.Collections.Vector as V
use Std.Collections.HashMap as HashMap
use Std.Collections.HashMap (HashMap)
use Std.Compact as Compact
use Std.Thread as Thread

data Box = Box (Ref (HashMap Int (Compact [Int])))

effect Ask { ask : Int -> Int }

fun through (b : Box) (n : Int) : Int ! { Mut | e } =
  handle (ask n + 1) with {
    ask k resume ->
      (match b with
       | Box r ->
           let c = Compact.make (V.range 0 k) in
           let u = setRef r (HashMap.insert k c (getRef r)) in
           resume (V.len (Compact.get c))),
    return x -> x
  }

fun inBox (n : Int) = through (Box (newRef HashMap.empty)) n

fun main () =
  let tasks = V.map (\i -> Thread.spawn (\() -> inBox (1000 + i))) (V.range 0 50) in
  println (show (V.foldl (\a b -> a + b) 0 (Thread.awaitAll tasks)))
"#;

/// A `Ref` that has been written is a candidate for Silo's cycle collector,
/// and one that dies while it is a candidate is only marked, for the
/// collector to free when it next runs. A thread that ended first never ran
/// it: the `Ref`, the table in it and every region the table held stayed for
/// the rest of the program.
#[test]
fn what_a_thread_kept_in_a_ref_goes_when_the_thread_does() {
    let dir = scratch("kept-in-a-ref");
    let root = package(&dir, "kept-in-a-ref", KEPT_IN_A_REF);
    let out = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(&root)
        .env("MEADOW_SILO_LEAKS", "1")
        .args(["run", "--runtime", "silo", "."])
        .output()
        .expect("the meadow binary runs");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert_eq!(answer(&String::from_utf8_lossy(&out.stdout)), "51275");
    assert!(err.contains("aot: 0 regions live at exit"), "{err}");
}

/// Knots tied and let go of: what Silo's collector for cycles is there for.
const KNOTS: &str = r#"data L = Nil | Node Int (Ref L)

use L.*

fun knot (n : Int) : () ! Mut =
  let r = newRef Nil in
  setRef r (Node n r)

fun many (n : Int) : Int ! Mut = if n == 0 then 0 else let u = knot n in many (n - 1)

fun main () = println (show (many 30000))
"#;

/// How a Silo program finds its cycles is chosen when it is built: tracing
/// by default, trial deletion where a profile says `cycles = "trial"`, and
/// whichever `MEADOW_CYCLES` names over both. Each collector says what it
/// did under `MEADOW_SILO_CYCLES`, and only the one built in says anything.
#[test]
fn a_profile_or_the_environment_chooses_how_silo_finds_cycles() {
    let dir = scratch("cycles-chosen");
    let root = package(&dir, "cycles-chosen", KNOTS);
    let run = |env: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_meadow"));
        cmd.current_dir(&root)
            .env("MEADOW_SILO_CYCLES", "1")
            .env("MEADOW_SILO_LEAKS", "1")
            .env_remove("MEADOW_CYCLES")
            .args(["run", "--offline", "--runtime", "silo", "."]);
        if let Some(e) = env {
            cmd.env("MEADOW_CYCLES", e);
        }
        let out = cmd.output().expect("the meadow binary runs");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        let said = answer(&String::from_utf8_lossy(&out.stdout)).to_string();
        (out.status.success(), said, err)
    };
    let traced = |err: &str| err.contains(" traces, ") || err.contains("no trace:");
    let trial = |err: &str| err.contains("cycle collection");

    let (ok, got, err) = run(None);
    assert!(ok, "{err}");
    assert_eq!(got, "0");
    assert!(
        traced(&err) && !trial(&err),
        "the default is tracing: {err}"
    );
    assert!(err.contains("aot: 0 blocks live at exit"), "{err}");

    std::fs::write(
        root.join("Meadow.toml"),
        "[package]\nname = \"CyclesChosen\"\n\n[profile.debug]\ncycles = \"trial\"\n",
    )
    .unwrap();
    let (ok, got, err) = run(None);
    assert!(ok, "{err}");
    assert_eq!(got, "0");
    assert!(
        trial(&err) && !traced(&err),
        "the profile asked for trial deletion: {err}"
    );
    assert!(err.contains("aot: 0 blocks live at exit"), "{err}");

    let (ok, _, err) = run(Some("tracing"));
    assert!(ok, "{err}");
    assert!(traced(&err) && !trial(&err), "the environment wins: {err}");

    let (ok, _, err) = run(Some("refcount"));
    assert!(!ok, "a collector that is not one is refused");
    assert!(err.contains("MEADOW_CYCLES"), "{err}");
}

/// A hundred `TVar`s, made and read and let go of on five threads, each
/// holding a vector.
const VARS_LET_GO: &str = r#"use Std.Stm as T
use Std.Collections.Vector as V
use Std.Thread as Thread

fun round (i : Int) =
  let tv = T.newTVarIO (V.range 0 (100 + i)) in
  let u = T.atomically (\() -> T.modifyTVar tv (\xs -> V.pushBack xs i)) in
  V.len (T.readTVarIO tv)

fun go (i : Int) (acc : Int) = if i == 0 then acc else go (i - 1) (acc + round i)

fun main () =
  let tasks = V.map (\k -> Thread.spawn (\() -> go 20 0)) (V.range 0 4) in
  println (show (go 20 0 + V.foldl (\a b -> a + b) 0 (Thread.awaitAll tasks)))
"#;

/// A `TVar` keeps its value in a region of its own, and was kept for the
/// whole run: nothing said when the last handle to one had gone. A program
/// that made them as it went -- a database with one for each answer -- kept
/// every value it had ever put in one. Handles are counted now, wherever
/// they are, and a `TVar` nothing can reach lets its value go.
#[test]
fn a_tvar_nothing_can_reach_lets_its_value_go() {
    let dir = scratch("vars-let-go");
    let root = package(&dir, "vars-let-go", VARS_LET_GO);
    let out = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(&root)
        .env("MEADOW_SILO_LEAKS", "1")
        .args(["run", "--runtime", "silo", "."])
        .output()
        .expect("the meadow binary runs");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert_eq!(answer(&String::from_utf8_lossy(&out.stdout)), "11150");
    assert!(err.contains("aot: 0 regions live at exit"), "{err}");
}

/// The last line a run printed.
fn answer(stdout: &str) -> &str {
    stdout.lines().last().unwrap_or("")
}

const ARGS: &str = "use Std.Process\nuse Std.Collections.Vector as V\n\nfun main () = println \"${V.toList (argv ()):?}\"\n";

#[test]
fn a_program_gets_what_follows_the_double_dash() {
    let dir = scratch("args");
    let root = package(&dir, "args", ARGS);
    for engine in [&[][..], &["--backend", "vm"], &["--cek"]] {
        let mut args = vec!["run"];
        args.extend_from_slice(engine);
        args.extend([".", "--", "one", "two words", "--three"]);
        let (ok, out, err) = meadow(&root, &args);
        assert!(ok, "{err}");
        assert_eq!(
            answer(&out),
            r#"["one"; "two words"; "--three"]"#,
            "{engine:?}"
        );
    }
    let (ok, out, err) = meadow(&root, &["run", "."]);
    assert!(ok, "{err}");
    assert_eq!(answer(&out), "[;]", "and nothing, given nothing");
}

/// Prints, says why it gives up on standard error, and stops with status 3:
/// giving up, made of the runtime's basics.
const GIVES_UP: &str = "use Std.Process (exit)\n\nfun main () =\n  let _ = println \"before\" in\n  let _ = eprintln \"gave up: no input\" in\n  exit 3\n";

#[test]
fn a_program_gives_up_on_standard_error_on_every_engine() {
    let dir = scratch("gives-up");
    let root = package(&dir, "gives-up", GIVES_UP);
    for engine in [
        &[][..],
        &["--backend", "vm"],
        &["--cek"],
        &["--runtime", "silo"],
    ] {
        let mut args = vec!["run"];
        args.extend_from_slice(engine);
        args.push(".");
        let (ok, out, err) = meadow(&root, &args);
        assert!(!ok, "{engine:?}: exit 3 is a failure");
        assert_eq!(
            answer(&out),
            "before",
            "{engine:?}: stdout keeps what it printed"
        );
        assert!(
            err.contains("gave up: no input\n"),
            "{engine:?}: the message is on stderr: {err}"
        );
        assert!(!out.contains("gave up"), "{engine:?}: and only there");
    }
}

/// A program whose every construct prints the order its parts are evaluated
/// in -- each part numbered in the order it is written -- and whether the
/// first of two failures is the one a handler sees. See "Evaluation order"
/// in `docs/TUTORIAL.md`; `glade/tests/evaluation_order.mw` is the same
/// without the standard library, for the engines run as a library.
const EVALUATION_ORDER: &str = r#"use Std.Exn (Exn, raise, toResult)

data Pair = Pair Int Int

use Pair.*

record Point = { x : Int, y : Int }

effect Ask { ask : Int -> Int }

fun at (n : Int) v = let u = print "${n}" in v

fun check (name : String) f = let u = print "${name}: " in let v = f () in println ""

fun sub (a : Int) (b : Int) = a - b

fun named (n : Int) = at 2 n

fun both u : Int ! { Exn String | e } = raise "a" + raise "b"

fun args u : Int ! { Exn String | e } = sub (raise "first") (raise "second")

fun main () : () ! Eff =
  let u = println "${toResult (\() -> both ()):?} ${toResult (\() -> args ()):?}" in
  let u = check "operands" (\() -> at 1 10 - at 2 3 * at 3 2) in
  let u = check "operators" (\() -> (at 1 "a" ++ at 2 "b", at 3 1 == at 4 1, at 5 2 ^ at 6 3)) in
  let u = check "cons" (\() -> at 1 1 :: at 2 [2;]) in
  let u = check "call" (\() -> (at 1 sub) (at 2 10) (at 3 3)) in
  let u = check "body" (\() -> at 3 (sub (at 1 10) (at 2 3))) in
  let u = check "constructor" (\() -> Pair (at 1 1) (at 2 2)) in
  let u = check "tuple" (\() -> (at 1 1, at 2 2, at 3 3)) in
  let u = check "vector" (\() -> [at 1 1, at 2 2, at 3 3]) in
  let u = check "list" (\() -> [at 1 1; at 2 2; at 3 3]) in
  let u = check "array" (\() -> #[at 1 1, at 2 2]) in
  let u = check "range" (\() -> [at 1 1..at 2 3]) in
  let u = check "record" (\() -> Point { y = at 1 2, x = at 2 1 }) in
  let u = check "anonymous" (\() -> { y = at 1 2, x = at 2 1 }) in
  let u = check "update" (\() -> { (at 1 (Point { x = 0, y = 0 })) | y = at 2 5, x = at 3 4 }) in
  let u = check "extension" (\() -> { z = at 1 3 | at 2 { x = 1 } }) in
  let u = check "string" (\() -> "${at 1 1}${at 2 2}") in
  let u = check "let" (\() -> let a = at 1 1 in let b = at 2 2 in let c = at 3 3 in at 4 a) in
  let u = check "if" (\() -> if at 1 True then at 2 1 else at 9 2) in
  let u =
    check "match" (\() ->
      match at 1 3 with
      | 1 -> at 9 0
      | n if at 2 False -> at 9 0
      | n if at 3 True -> at 4 n
      | _ -> at 9 0)
  in
  let u = check "and or" (\() -> (at 1 False and at 9 True) or (at 2 True or at 9 True)) in
  let u = check "pipes" (\() -> (at 1 10 |> at 2 (\n -> n + 1), at 3 (\n -> n + 1) <| at 4 10)) in
  let u = check "pipe into a call" (\() -> at 1 10 |> (at 2 sub) (at 3 3)) in
  let u = check "pipeline" (\() -> at 1 1 |> at 2 (\n -> at 3 n) |> at 4 (\n -> at 5 n)) in
  let u = check "pipe into a name" (\() -> at 1 10 |> named) in
  let u = check "pipe into a section" (\() -> at 1 10 |> (at 2 1 + _)) in
  let u =
    check "handler" (\() ->
      handle at 1 0 + ask (at 2 1) + at 5 0 with {
        ask n k -> let a = at 3 () in let r = k (at 4 n) in let b = at 7 () in r,
        return v -> let a = at 6 () in v
      })
  in
  ()
"#;

/// What [`EVALUATION_ORDER`] prints: the same on every engine, at every
/// level, or something is evaluated out of turn somewhere.
const EVALUATED_IN_ORDER: &str = r#"Err("a") Err("first")
operands: 123
operators: 123456
cons: 12
call: 123
body: 123
constructor: 12
tuple: 123
vector: 123
list: 123
array: 12
range: 12
record: 12
anonymous: 12
update: 123
extension: 12
string: 12
let: 1234
if: 12
match: 1234
and or: 12
pipes: 1234
pipe into a call: 123
pipeline: 12345
pipe into a name: 12
pipe into a section: 12
handler: 1234567
"#;

#[test]
fn every_engine_evaluates_in_the_order_the_program_is_written() {
    let dir = scratch("evaluation-order");
    let root = package(&dir, "evaluation-order", EVALUATION_ORDER);
    for profile in [&[][..], &["--release"]] {
        for engine in [
            &[][..],
            &["--backend", "vm"],
            &["--backend", "jit"],
            &["--backend", "aot"],
            &["--cek"],
            &["--runtime", "silo"],
        ] {
            let mut args = vec!["run"];
            args.extend_from_slice(profile);
            args.extend_from_slice(engine);
            args.push(".");
            let (ok, out, err) = meadow(&root, &args);
            assert!(ok, "{args:?}: {err}");
            assert_eq!(out.replace("\r\n", "\n"), EVALUATED_IN_ORDER, "{args:?}");
        }
    }
}

#[test]
fn bytes_are_written_as_they_are() {
    let dir = scratch("bytes");
    let root = package(
        &dir,
        "bytes",
        "use Std.Fs\n\nfun main () =\n  let w = writeBytes (\"out.bin\", #[0xff, 0x00, 0x41, 0x80]) in\n  println \"${(w, readBytes \"out.bin\"):?}\"\n",
    );
    for engine in [&[][..], &["--backend", "vm"], &["--cek"]] {
        let mut args = vec!["run"];
        args.extend_from_slice(engine);
        args.push(".");
        let (ok, out, err) = meadow(&root, &args);
        assert!(ok, "{err}");
        assert_eq!(answer(&out), "(Ok(()), Ok(#[255, 0, 65, 128]))");
        assert_eq!(
            std::fs::read(root.join("out.bin")).unwrap(),
            [0xff, 0, 0x41, 0x80]
        );
        std::fs::remove_file(root.join("out.bin")).unwrap();
    }
}

#[test]
fn an_image_runs_on_its_own() {
    let dir = scratch("exec");
    let root = package(&dir, "img", ARGS);
    let (ok, _, err) = meadow(&root, &["build", "."]);
    assert!(ok, "{err}");
    let image = root.join("target/debug/bytecode/Img.mbc");
    assert!(image.is_file());
    let image = image.to_string_lossy().into_owned();
    for backend in ["jit", "vm"] {
        let (ok, out, err) = meadow(&dir, &["exec", &image, "--backend", backend, "--", "x"]);
        assert!(ok, "{err}");
        assert_eq!(answer(&out), r#"["x"]"#);
    }
    let (ok, _, err) = meadow(&dir, &["exec", &root.join("Meadow.toml").to_string_lossy()]);
    assert!(!ok);
    assert!(err.contains("not a Meadow image"), "{err}");

    // An executable from it, where there is a runtime library to link.
    let exe = dir
        .join("out")
        .join(format!("img{}", std::env::consts::EXE_SUFFIX));
    let (ok, _, err) = meadow(&dir, &["link", &image, "-o", &exe.to_string_lossy()]);
    if !ok {
        assert!(
            err.contains("runtime"),
            "a link failure other than a missing runtime: {err}"
        );
        eprintln!("skipping the executable: {err}");
    } else {
        let out = Command::new(&exe).args(["a", "b"]).output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains(r#"["a"; "b"]"#));
    }
}

#[test]
fn a_program_that_does_not_compile_is_not_run() {
    let dir = scratch("errors");
    let root = package(&dir, "broken", "fun main () = println (1 + \"one\")\n");
    let (ok, out, err) = meadow(&root, &["run", "."]);
    assert!(!ok);
    assert!(err.contains("mismatch") || err.contains("integer"), "{err}");
    assert!(
        !out.contains("=>") && !err.contains("ill-formed"),
        "{out}{err}"
    );
    let (ok, _, _) = meadow(&root, &["build", "."]);
    assert!(!ok);
    assert!(
        !root.join("target/debug/bytecode/Broken.mbc").exists(),
        "and no image is written for it"
    );
}

/// `meadow` in `dir`, with `input` on its standard input.
fn meadow_fed(dir: &Path, args: &[&str], input: &str) -> (bool, String) {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(dir)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the meadow binary runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn a_message_framed_by_its_length_is_read_whole() {
    // The Language Server Protocol's framing: a header, a blank line, and a
    // body that no newline ends -- `readLine` for the first two, `readExact`
    // for the last. The two read through one buffer, so they take turns.
    let dir = scratch("framed");
    let root = package(
        &dir,
        "framed",
        "use Std.Console (readLine, readExact)
use Std.String as S

fun loop (n : Int) =
  match readLine () with
  | None -> println \"${show n} read\"
  | Just header ->
      let blank = readLine () in
      match S.toInt (S.trim (S.drop header 15)) with
      | None -> println \"bad header\"
      | Just k -> (match readExact k with
          | Just body -> (let u = println \"[${body}]\" in loop (n + 1))
          | None -> println \"cut short\")

fun main () = loop 0
",
    );
    let input = "Content-Length: 7\r\n\r\n{\"a\":1}Content-Length: 14\r\n\r\n{\"method\":\"x\"}Content-Length: 50\r\n\r\nshort";
    for backend in ["jit", "vm"] {
        let (ok, out) = meadow_fed(&root, &["run", "--backend", backend], input);
        assert!(ok, "{backend}: {out}");
        assert!(
            out.contains("[{\"a\":1}]\n[{\"method\":\"x\"}]\ncut short\n"),
            "{backend}: {out}"
        );
    }
}

// --- deep programs ------------------------------------------------------------------
//
// The compiler walks a program recursively, and ran on a main thread whose
// stack is 1 MB on Windows: a few hundred nested `let`s, three hundred chained
// `+`s or a literal of a few hundred elements killed the process with a stack
// overflow. `meadow` now runs on a thread with room.

/// Build and run `main` with the binary, and answer what it printed last.
#[track_caller]
fn runs(who: &str, main: &str) -> String {
    let dir = scratch(who);
    let root = package(&dir, who, main);
    let (ok, stdout, stderr) = meadow(&root, &["run"]);
    assert!(ok, "{who} failed:\n{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
    answer(&stdout).to_string()
}

#[test]
fn many_nested_lets_compile() {
    let n = 600;
    let mut src = String::from("fun main () =\n");
    for i in 0..n {
        src.push_str(&format!("  let x{i} = {i} in\n"));
    }
    src.push_str(&format!("  println x{}\n", n - 1));
    assert_eq!(runs("nested_lets", &src), format!("{}", n - 1));
}

#[test]
fn a_long_chain_of_additions_compiles() {
    let n = 600;
    let terms: Vec<String> = (1..=n).map(|i| i.to_string()).collect();
    let src = format!("fun main () = println ({})\n", terms.join(" + "));
    assert_eq!(runs("long_sum", &src), format!("{}", n * (n + 1) / 2));
}

#[test]
fn a_long_literal_compiles() {
    // Past the register file: see `meadow_codegen`, "Spilling".
    let n = 800;
    let items: Vec<String> = (1..=n).map(|i| i.to_string()).collect();
    let src = format!(
        "use Std.Collections.Vector as V\n\nfun main () = println (V.len [{}])\n",
        items.join(", ")
    );
    assert_eq!(runs("long_literal", &src), format!("{n}"));
}

#[test]
fn a_macro_a_hundred_calls_deep_compiles() {
    let args: Vec<String> = (1..=120).map(|i| i.to_string()).collect();
    let src = format!(
        "macro sum\n  | ($x) -> {{ $x }}\n  | ($x, $( $r ),+) -> {{ $x + sum!($( $r ),+) }}\n\n\
         fun main () = println (sum!({}))\n",
        args.join(", ")
    );
    assert_eq!(runs("deep_macro", &src), "7260");
}

/// A program as a front end hands one to the back end: data taken apart, an
/// object called, a top-level value, a loop, text printed by the runtime as
/// it goes and a string for an answer.
const CUT: &str = r#"cut 0
entry t:Main/main
answer str

native {
  t:Main/Console.say = Console.writeOutput
}

effect t:Main/Console { say(str) -> unit }

data t:Main/Nat { Z; S(ptr) }

val t:Main/two : ptr =
  <t:Main/Nat.S(t:Main/Nat.S(t:Main/Nat.Z)) | halt>

def t:Main/count (n: ptr, acc: i64; k: ptr) =
  <n | case {
    t:Main/Nat.Z => <acc | k>;
    t:Main/Nat.S(m: ptr) => prim add(acc, 1; μ̃ a: i64. t:Main/count(m, a; k))
  }>

def t:Main/down (n: i64, acc: i64; k: ptr) =
  prim eq(n, 0;
    μ̃ u: unit. prim sub(n, 1; μ̃ m: i64. prim add(acc, 2; μ̃ a: i64. t:Main/down(m, a; k))),
    μ̃ u: unit. <acc | k>)

def t:Main/main (; k: ptr) =
  perform t:Main/Console.say("counting\n"; μ̃ u: unit.
    t:Main/count(t:Main/two, 0; μ̃ c: i64.
      <cocase { apply(x: i64; k1: ptr) => t:Main/down(100000, x; k1) } | apply(c; μ̃ r: i64.
        prim eq(r, 200002; μ̃ w: unit. <"wrong" | k>, μ̃ w: unit. <"200002" | k>))>))
"#;

/// The images kept of the programs of Cut in `dir`, by name.
fn cut_images(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir.join("target").join("cut"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    found.retain(|p: &std::path::PathBuf| p.extension().is_some_and(|x| x == "image"));
    found.sort();
    found
}

/// A program of Cut that is run again -- the one a front end builds of a
/// package's macros is run for every round of a build -- is not read and
/// lowered again: its image is kept beside it, named for its text, and that
/// is what runs. A program that changed has an image of its own, and one
/// that cannot be read is made again.
#[test]
fn a_program_of_cut_run_again_runs_the_image_kept_of_it() {
    let dir = scratch("cut-image");
    let other = scratch("cut-image-other");
    let said = "two hundred thousand and two";
    std::fs::write(dir.join("count.cut"), CUT).unwrap();
    std::fs::write(
        other.join("count.cut"),
        CUT.replace("\"200002\"", &format!("\"{said}\"")),
    )
    .unwrap();

    let (ok, out, err) = meadow(&dir, &["cut", "count.cut"]);
    assert!(ok, "{err}");
    assert_eq!(out, "counting\n200002");
    let kept = cut_images(&dir);
    assert_eq!(kept.len(), 1, "{kept:?}");
    let (_, out, _) = meadow(&dir, &["cut", "count.cut"]);
    assert_eq!(out, "counting\n200002");
    assert_eq!(cut_images(&dir), kept, "the same text has the same image");

    // It is the image that runs: with another program's in its place, the
    // other program's answer is what comes back.
    let (ok, out, err) = meadow(&other, &["cut", "count.cut"]);
    assert!(ok, "{err}");
    assert_eq!(out, format!("counting\n{said}"));
    let theirs = cut_images(&other);
    assert_eq!(theirs.len(), 1, "{theirs:?}");
    assert_ne!(
        theirs[0].file_name(),
        kept[0].file_name(),
        "named for its text"
    );
    std::fs::copy(&theirs[0], &kept[0]).unwrap();
    let (_, out, _) = meadow(&dir, &["cut", "count.cut"]);
    assert_eq!(out, format!("counting\n{said}"));

    // One that does not read is made again, and the answer is the program's.
    std::fs::write(&kept[0], b"not an image").unwrap();
    let (ok, out, err) = meadow(&dir, &["cut", "count.cut"]);
    assert!(ok, "{err}");
    assert_eq!(out, "counting\n200002");

    // A program that changed gets its own, and the one before it goes.
    std::fs::write(
        dir.join("count.cut"),
        CUT.replace("\"200002\"", &format!("\"{said}\"")),
    )
    .unwrap();
    let (_, out, _) = meadow(&dir, &["cut", "count.cut"]);
    assert_eq!(out, format!("counting\n{said}"));
    let now = cut_images(&dir);
    assert_eq!(now.len(), 1, "{now:?}");
    assert_ne!(now, kept);
}

/// A program that declares no vector -- a language without Meadow's -- gets
/// `Process.argv` as a plain array, which the array primitives take apart:
/// `docs/CUT.md`. Found by Idyll's session.
#[test]
fn a_program_with_no_vector_gets_its_arguments_as_an_array() {
    let dir = scratch("cut-argv");
    std::fs::write(
        dir.join("argv.cut"),
        "cut 0\nentry t:Main/main\nanswer str\n\n\
         native {\n  t:Main/P.argv = Process.argv\n}\n\n\
         effect t:Main/P { argv(unit) -> ptr }\n\n\
         def t:Main/main (; k: ptr) =\n  perform t:Main/P.argv(unit; μ̃ v: ptr.\n    \
         prim arrayLen(v; μ̃ n: i64.\n      prim eq(n, 2; μ̃ u: unit. <\"not two\" | k>, μ̃ u: unit.\n        \
         prim arrayGet(v, 1; μ̃ s: str. <s | k>))))\n",
    )
    .unwrap();
    for runtime in [&[][..], &["--runtime", "silo"]] {
        let mut args = vec!["cut", "argv.cut"];
        args.extend_from_slice(runtime);
        args.extend_from_slice(&["--", "first", "second"]);
        let (ok, out, err) = meadow(&dir, &args);
        assert!(ok, "{runtime:?}: {err}");
        assert_eq!(out, "second", "{runtime:?}");
    }
}

/// A val that performs does so when the program starts, in the order the
/// program writes it, and once -- read or not: `docs/CUT.md`. Found by
/// Idyll's session, whose top-level `let`s that print or set things are vals.
#[test]
fn a_val_that_performs_does_so_at_the_start_whether_or_not_it_is_read() {
    let dir = scratch("cut-val-effects");
    std::fs::write(
        dir.join("val.cut"),
        "cut 0\nentry t:Main/main\nanswer none\n\n\
         native {\n  t:Main/C.out = Console.writeOutput\n}\n\n\
         effect t:Main/C { out(str) -> unit }\n\n\
         val t:Main/unread : unit =\n  perform t:Main/C.out(\"first\\n\"; halt)\n\n\
         val t:Main/read : unit =\n  perform t:Main/C.out(\"second\\n\"; halt)\n\n\
         def t:Main/main (; k: ptr) =\n  <t:Main/read | μ̃ a: unit.\n    \
         <t:Main/read | μ̃ b: unit. perform t:Main/C.out(\"entry\\n\"; k)>>\n",
    )
    .unwrap();
    for runtime in [&[][..], &["--runtime", "silo"]] {
        let mut args = vec!["cut", "val.cut"];
        args.extend_from_slice(runtime);
        let (ok, out, err) = meadow(&dir, &args);
        assert!(ok, "{runtime:?}: {err}");
        assert_eq!(out, "first\nsecond\nentry\n", "{runtime:?}");
    }
}

/// `meadow cut --emit` prints what a program is made into -- its AxCut, the
/// LLVM IR a Silo build compiles, or its bytecode -- and runs nothing: what
/// a front end's tools show of the back end's lowering.
#[test]
fn a_program_of_cut_is_printed_as_axcut_and_as_llvm() {
    let dir = scratch("cut-emit");
    std::fs::write(dir.join("count.cut"), CUT).unwrap();
    let (ok, out, err) = meadow(&dir, &["cut", "count.cut", "--emit", "axcut"]);
    assert!(ok, "{err}");
    assert!(out.contains("-- t:Main/count"), "{out}");
    assert!(!out.contains("counting\n200002"), "nothing ran: {out}");
    let (ok, out, err) = meadow(&dir, &["cut", "count.cut", "--emit", "llvm"]);
    assert!(ok, "{err}");
    assert!(out.contains("define "), "{out}");
    assert!(!out.contains("counting\n200002"), "nothing ran: {out}");
    // The bytecode Glade runs, as `meadow dis` lists it.
    let (ok, out, err) = meadow(&dir, &["cut", "count.cut", "--emit", "bytecode"]);
    assert!(ok, "{err}");
    assert!(
        out.starts_with("; ") && out.contains(" instructions, "),
        "{out}"
    );
    assert!(!out.contains("counting\n200002"), "nothing ran: {out}");
    let (ok, _, err) = meadow(&dir, &["cut", "count.cut", "--emit", "bytes"]);
    assert!(!ok);
    assert!(
        err.contains("`axcut`, `llvm`, `bytecode`, `asm` or `image`"),
        "{err}"
    );
}

#[test]
fn a_program_of_cut_runs_on_glade_and_as_an_executable_of_silos() {
    let dir = scratch("cut");
    std::fs::write(dir.join("count.cut"), CUT).unwrap();
    for runtime in [&[][..], &["--runtime", "silo"]] {
        let mut args = vec!["cut", "count.cut"];
        args.extend_from_slice(runtime);
        let (ok, out, err) = meadow(&dir, &args);
        assert!(ok, "{runtime:?}: {err}");
        assert_eq!(out, "counting\n200002", "{runtime:?}");
    }
    // A handler, and what is not lowered yet, which is said: nothing runs.
    std::fs::write(
        dir.join("handles.cut"),
        "cut 0\nentry t:Main/main\nanswer str\n\neffect t:Main/Ask { ask(unit) -> i64 }\n\n\
         def t:Main/main (; k: ptr) =\n  handle {\n    t:Main/Ask.ask(u: unit; r: ptr, h: ptr) => <r | apply(41; h)>;\n    \
         return(x: i64; h: ptr) => prim add(x, 1; h)\n  } in μ b.\n    perform t:Main/Ask.ask(unit; b)\n  ; \
         μ̃ n: i64. prim eq(n, 42; μ̃ u: unit. <\"no\" | k>, μ̃ u: unit. <\"42\" | k>)\n",
    )
    .unwrap();
    for runtime in [&[][..], &["--runtime", "silo"]] {
        let mut args = vec!["cut", "handles.cut"];
        args.extend_from_slice(runtime);
        let (ok, out, err) = meadow(&dir, &args);
        assert!(ok, "{runtime:?}: {err}");
        assert_eq!(out, "42", "{runtime:?}");
    }
    std::fs::write(
        dir.join("generic.cut"),
        "cut 0\nentry t:Main/main\nanswer str\n\n\
         def t:Main/id <'a = d> (d: desc, x: 'a; k: ptr) =\n  <x | k>\n\n\
         def t:Main/main (; k: ptr) =\n  t:Main/id(desc(i64), 1; μ̃ n: i64. t:Main/id(desc(str), \"generic\"; k))\n",
    )
    .unwrap();
    for runtime in [&[][..], &["--runtime", "silo"]] {
        let mut args = vec!["cut", "generic.cut"];
        args.extend_from_slice(runtime);
        let (ok, out, err) = meadow(&dir, &args);
        assert!(ok, "{runtime:?}: {err}");
        assert_eq!(out, "generic", "{runtime:?}");
    }
    // A program with no answer prints what it writes and nothing after:
    // on Silo the `unit` it ended with was shown, as `<continuation>`.
    std::fs::write(
        dir.join("quiet.cut"),
        "cut 0\nentry t:Main/main\nanswer none\n\n\
         native {\n  t:Main/Console.say = Console.writeOutput\n}\n\n\
         effect t:Main/Console { say(str) -> unit }\n\n\
         def t:Main/main (; k: ptr) =\n  perform t:Main/Console.say(\"said\\n\"; μ̃ u: unit. <unit | k>)\n",
    )
    .unwrap();
    for runtime in [&[][..], &["--runtime", "silo"]] {
        let mut args = vec!["cut", "quiet.cut"];
        args.extend_from_slice(runtime);
        let (ok, out, err) = meadow(&dir, &args);
        assert!(ok, "{runtime:?}: {err}");
        assert_eq!(out, "said\n", "{runtime:?}");
    }
    std::fs::write(
        dir.join("refused.cut"),
        "cut 0\nentry t:Main/main\nanswer none\n\n\
         def t:Main/main (; k: ptr) =\n  prim add(μ j. <1 | j>, 1; k)\n",
    )
    .unwrap();
    let (ok, out, err) = meadow(&dir, &["cut", "refused.cut"]);
    assert!(!ok && out.is_empty(), "{out}");
    assert!(err.contains("`μ`"), "{err}");
}

/// A program of Cut that leaves its registers scattered where an instruction
/// wants a run of them: three values computed per element, each element a
/// tuple of its three, made at the array literal that is their one use. Each
/// tuple lands in the register of its first value and frees the other two,
/// so the 65 tuples sit in every third register with no run of 64 free
/// anywhere -- and the array's first piece and an object's method handed
/// them all want one each. MeadowBoot's own Cut has such an array, and Glade
/// refused it: "no run of 64 free registers". Silo says what it answers.
#[test]
fn a_program_of_cut_whose_registers_are_scattered_runs_on_glade() {
    const N: usize = 65;
    let mut body = String::new();
    for i in 0..N {
        body.push_str(&format!("  t:Main/name({}; μ̃ r{i}: str.\n", i % 3));
        for c in ["a", "b", "c"] {
            body.push_str(&format!(
                "  prim concatStrings([r{i}, \"{c}{i}\"]; μ̃ {c}{i}: str.\n"
            ));
        }
    }
    let closing = ")".repeat(4 * N);
    let tuples: Vec<String> = (0..N)
        .map(|i| format!("#tuple(a{i}, b{i}, c{i})"))
        .collect();
    let tuples = tuples.join(", ");
    let params: Vec<String> = (0..N).map(|i| format!("y{i}: ptr")).collect();
    let ys: Vec<String> = (0..N).map(|i| format!("y{i}")).collect();
    let text = format!(
        "cut 0\nentry t:Main/main\nanswer str\n\n\
         def t:Main/name (i: i64; k: ptr) =\n  prim eq(i, 0;\n    \
         μ̃ u: unit. prim sub(i, 1; μ̃ j: i64. t:Main/name(j; k)),\n    \
         μ̃ u: unit. <\"x\" | k>)\n\n\
         def t:Main/walk (t: ptr, i: i64, acc: str; k: ptr) =\n  \
         prim arrayLen(t; μ̃ n: i64.\n  prim eq(i, n;\n    \
         μ̃ u: unit. prim arrayGet(t, i; μ̃ e: ptr.\n      <e | case {{\n        \
         #tuple(a: str, b: str, c: str) =>\n          \
         prim concatStrings([acc, a, b, c]; μ̃ s: str.\n          \
         prim add(i, 1; μ̃ j: i64. t:Main/walk(t, j, s; k)))\n      }}>),\n    \
         μ̃ u: unit. <acc | k>))\n\n\
         val t:Main/table : ptr =\n{body}  <[{tuples}] | halt>{closing}\n\n\
         def t:Main/handed (g: ptr; k: ptr) =\n{body}  <g | apply({tuples}; k)>{closing}\n\n\
         def t:Main/main (; k: ptr) =\n  \
         t:Main/walk(t:Main/table, 0, \"\"; μ̃ s: str.\n  \
         t:Main/handed(cocase {{ apply({}; j: ptr) => <[{}] | j> }}; μ̃ t: ptr.\n  \
         t:Main/walk(t, 0, s; k)))\n",
        params.join(", "),
        ys.join(", "),
    );
    let dir = scratch("cut-scattered");
    std::fs::write(dir.join("scattered.cut"), text).unwrap();
    let once: String = (0..N).map(|i| format!("xa{i}xb{i}xc{i}")).collect();
    for runtime in [&[][..], &["--runtime", "silo"]] {
        let mut args = vec!["cut", "scattered.cut"];
        args.extend_from_slice(runtime);
        let (ok, out, err) = meadow(&dir, &args);
        assert!(ok, "{runtime:?}: {err}");
        assert_eq!(out, format!("{once}{once}"), "{runtime:?}");
    }
}

/// Programs of an operation resumed twice, on Silo, where the code no such
/// operation can reach keeps its continuations as frames (`meadow_cut::grade`):
/// a helper of frames called between `choose` and its handler, a handler of
/// another effect inside `choose`'s, and one outside it, whose operation is
/// performed by code of frames under `choose`'s handler and cut off the stack
/// from there. Each answers as the interpreter does (`meadow-cut`'s tests).
#[test]
fn an_effect_resumed_twice_runs_beside_code_of_frames_on_silo() {
    let dir = scratch("grades");
    let grades = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../compiler/meadow-cut/tests/grades"
    );
    for (name, answer) in [
        ("grade-helper", "57344"),
        ("grade-inside", "57418"),
        ("grade-outside", "128"),
    ] {
        let file = format!("{name}.cut");
        std::fs::copy(format!("{grades}/{file}"), dir.join(&file)).unwrap();
        let (ok, out, err) = meadow(&dir, &["cut", "--runtime", "silo", &file]);
        assert!(ok, "{name}: {err}");
        assert_eq!(out, answer, "{name}");
    }
}

/// A handler in a loop, whose clause resumes as its last act, on Silo, for
/// longer than a stack that grew with each operation would last. Two ways it
/// grew: Cut's `perform` held its continuation in the search's objects, so it
/// was built on the heap and what came after the `perform` ran inside the
/// resumption, a frame deeper on the body's segment each time; and the clause
/// resumed from inside the handler's `drive` frame, a `drive` frame deeper on
/// the handler's. A million operations overflowed the first; ten million, the
/// second. The clause `<r | resume(1; h)>` is now entered where `ask` is
/// performed, and resumes nothing; the same clause with its resumption named
/// again by a `let` is not, and is still resumed from its handler's segment.
#[test]
fn a_handler_in_a_loop_runs_as_long_as_the_loop_on_silo() {
    let dir = scratch("handler-loop");
    for clause in [
        "<r | resume(1; h)>",
        "let again: ptr = r in <again | resume(1; h)>",
    ] {
        std::fs::write(
            dir.join("asks.cut"),
            format!(
                "cut 0\nentry t:Main/main\nanswer str\n\n\
                 effect t:Main/Ask {{ ask(unit) -> i64 }}\n\n\
                 def t:Main/loop (n: i64, acc: i64; k: ptr) =\n  prim eq(n, 0; μ̃ done: bool.\n    \
                 prim if(done; μ̃ u: unit.\n      prim sub(n, 1; μ̃ m: i64.\n        \
                 perform t:Main/Ask.ask(unit; μ̃ v: i64.\n          prim add(acc, v; μ̃ acc2: i64.\n            \
                 t:Main/loop(m, acc2; k)))), μ̃ u2: unit.\n      <acc | k>))\n\n\
                 def t:Main/main (; k: ptr) =\n  handle {{\n    \
                 t:Main/Ask.ask(u: unit; r: ptr, h: ptr) => {clause};\n    \
                 return(x: i64; h: ptr) => <x | h>\n  }} in μ b.\n    t:Main/loop(5000000, 0; b)\n  ; \
                 μ̃ n: i64. prim eq(n, 5000000; μ̃ u: unit. <\"short\" | k>, μ̃ u: unit. <\"asked\" | k>)\n"
            ),
        )
        .unwrap();
        let (ok, out, err) = meadow(&dir, &["cut", "--runtime", "silo", "asks.cut"]);
        assert!(ok, "{clause}: {err}");
        assert_eq!(out, "asked", "{clause}");
    }
    // Meadow's own lowering resumes from the clause as Cut's does, where a
    // clause is more than `k e`.
    let root = package(
        &dir,
        "asks",
        "use Std.Console (println)\nuse Std.Process (currentPid)\n\n\
         effect Ask {\n  ask : () -> Int,\n}\n\n\
         fun sumAsks n acc = if n == 0 then acc else sumAsks (n - 1) (acc + ask ())\n\n\
         fun main () =\n  let odd = currentPid () < 0 in\n  \
         println (handle sumAsks 5000000 0 with { ask u k -> if odd then k 2 else k 1, })\n",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(&root)
        .args(["run", "--runtime", "silo", "."])
        .output()
        .expect("the meadow binary runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(answer(&String::from_utf8_lossy(&out.stdout)), "5000000");
}

/// The body of a `handle` runs on a stack segment of its own, which on Silo
/// was 256 MiB wherever it was -- a quarter of `main`'s gigabyte. So the same
/// non-tail recursion that ran unhandled overflowed once a handler was
/// wrapped around it, as one is around an entry that answers `exit`. A
/// segment is as large as its thread's stack now: these recurse about twice
/// as deep as a 256 MiB segment holds, under a handler whose clause is more
/// than `k e`, with `main` on the OS thread and, once the program spawns, on
/// the scheduler's.
#[test]
fn recursion_under_a_handler_goes_as_deep_as_without_one_on_silo() {
    let dir = scratch("handled-depth");
    let body = |n: u64| {
        format!(
            "effect Ask {{\n  ask : () -> Int,\n}}\n\n\
             fun sumTo (n : Int) : Int = if n == 0 then 0 else n + sumTo (n - 1)\n\n\
             fun deep () = handle sumTo {n} + ask () with {{ ask u k -> k 0 + 0, }}\n\n"
        )
    };
    for (name, uses, depth, main) in [
        (
            "handled",
            "",
            8_000_000u64,
            "fun main () = println (show (deep ()))\n",
        ),
        (
            "spawns",
            "use Std.Thread as Thread\n\n",
            5_000_000,
            "fun main () =\n  let t = Thread.spawn (\\() -> 0) in\n  \
             println (show (Thread.await t + deep ()))\n",
        ),
    ] {
        let root = package(&dir, name, &format!("{uses}{}{main}", body(depth)));
        let out = Command::new(env!("CARGO_BIN_EXE_meadow"))
            .current_dir(&root)
            .args(["run", "--release", "--runtime", "silo", "."])
            .output()
            .expect("the meadow binary runs");
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            answer(&String::from_utf8_lossy(&out.stdout)),
            (depth * (depth + 1) / 2).to_string(),
            "{name}"
        );
    }
}

/// A Silo program that runs out of stack on Windows says so, and which stack
/// it was: the process used to end with `0xC00000FD` and not a word, since
/// Rust's own report is installed by a Rust `main`, and a program of Silo's
/// has a C one. That silence hid for weeks that MeadowBoot compiled by itself
/// overflowed a handler's 256 MiB segment, not the main thread's gigabyte.
#[cfg(windows)]
#[test]
fn a_silo_program_that_overflows_its_stack_says_so_on_windows() {
    let dir = scratch("overflow");
    let root = package(
        &dir,
        "deep",
        "fun down (n : Int) : Int = if n == 0 then 0 else (down (n - 1) * 3) % 7 + n\n\n\
         fun main () = println (show (down 1000000000))\n",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .current_dir(&root)
        .args(["run", "--runtime", "silo", "."])
        .output()
        .expect("the meadow binary runs");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(
        err.contains("silo: the program overflowed its stack")
            && err.contains("in a stack of 1024 MiB"),
        "{err}"
    );
}

/// What the REPL prints, given `input` a line at a time.
fn repl(input: &str) -> String {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_meadow"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the meadow binary runs");
    child
        .stdin
        .take()
        .expect("a pipe")
        .write_all(input.as_bytes())
        .expect("written");
    let out = child.wait_with_output().expect("the REPL ends");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_repl_shows_a_definition_in_each_ir() {
    let defined = "fun sumTo (m : Int) : Int = let rec go n acc = if n == 0 then acc else go (n - 1) (acc + n) in go m 0\n";
    let all = repl(&format!("{defined}:ir sumTo\n:q\n"));
    // With no terminal to open the viewer on, its pages are printed, each
    // under its title, in the order a program passes through them.
    let titles: Vec<String> = ir_pages(&all).into_iter().map(|(t, _)| t).collect();
    let mut expected = vec!["Core", "Cut", "AxCut", "Bytecode"];
    if cfg!(target_arch = "x86_64") {
        expected.push("Machine code (x86-64)");
    } else if cfg!(target_arch = "aarch64") {
        expected.push("Machine code (AArch64)");
    }
    expected.push("LLVM IR");
    assert_eq!(titles, expected, "{all}");
    // A page is the definition's own, its local function's included, and
    // not the rest of the program.
    for (title, text) in ir_pages(&all) {
        match title.as_str() {
            "AxCut" => {
                assert!(text.contains("-- sumTo (L"), "{text}");
                assert!(text.contains("-- sumToLocal"), "the loop: {text}");
            }
            "Bytecode" => assert!(text.starts_with("; sumTo"), "{text}"),
            "LLVM IR" => {
                assert!(text.contains("@mw.L.repl_1.sumTo.1("), "{text}");
                assert!(!text.contains("define i32 @main"), "{text}");
            }
            _ => {}
        }
    }
    // One of them, asked for by name, with no heading: the definition's
    // value, and the definition its local function is lifted to.
    let cut = repl(&format!("{defined}:ir cut sumTo\n:q\n"));
    assert!(!cut.contains("==="), "{cut}");
    let from = cut.find("val meadow:").expect("the definition's value");
    let text = format!("cut 0\n\n{}", &cut[from..]);
    let read = meadow_cut::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(read.vals.len(), 1, "{text}");
    assert_eq!(read.defs.len(), 1, "the local function, at the top: {text}");
    // And something not defined is said to be.
    assert!(repl(":ir nope\n:q\n").contains("nothing called `nope` is defined"));
}

/// The pages `:ir` printed, by their titles.
fn ir_pages(out: &str) -> Vec<(String, String)> {
    let mut pages: Vec<(String, String)> = Vec::new();
    for line in out.lines() {
        if let Some(title) = line
            .strip_prefix("=== ")
            .and_then(|l| l.strip_suffix(" ==="))
        {
            pages.push((title.to_string(), String::new()));
        } else if let Some((_, text)) = pages.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    pages
}

#[test]
fn the_repl_shows_the_last_entry_in_each_ir_each_coloured_for_it() {
    use meadow::viewer::{Class, Notation};
    assert!(
        repl(":ir\n:q\n").contains("nothing to show yet"),
        "before any entry"
    );
    // An expression, then something with no code of its own: `:ir` is the
    // expression's still.
    let all = repl("1 + 2\ndata Pair = Pair Int Int\n:ir\n:q\n");
    let pages = ir_pages(&all);
    assert!(pages.len() >= 5, "{all}");
    for (title, text) in &pages {
        let notation = match title.as_str() {
            "Core" => Notation::Core,
            "Cut" => Notation::Cut,
            "AxCut" => Notation::AxCut,
            "Bytecode" => Notation::Bytecode,
            "LLVM IR" => Notation::Llvm,
            t if t.starts_with("Machine code") => Notation::Asm,
            t => panic!("a page called {t}"),
        };
        // Every byte of every line is in a piece, and what the pieces are
        // says what each IR is made of.
        let mut found: Vec<(Class, String)> = Vec::new();
        for line in text.lines() {
            let mut at = 0;
            for (class, range) in notation.pieces(line) {
                assert_eq!(range.start, at, "{title}: {line}");
                at = range.end;
                found.push((class, line[range].to_string()));
            }
            assert_eq!(at, line.len(), "{title}: {line}");
        }
        let has = |class: Class, piece: &str| {
            found
                .iter()
                .any(|(c, s)| *c == class && s.starts_with(piece))
        };
        let expect: &[(Class, &str)] = match notation {
            Notation::Core => &[(Class::Type, "@Int"), (Class::Number, "1")],
            Notation::Cut => &[
                (Class::Keyword, "val"),
                (Class::Global, "meadow:"),
                (Class::Type, "i64"),
                (Class::Keyword, "halt"),
            ],
            Notation::AxCut => &[
                (Class::Comment, "-- it"),
                (Class::Keyword, "extern"),
                (Class::Keyword, "invoke"),
            ],
            Notation::Bytecode => &[
                (Class::Comment, "; it"),
                (Class::Address, ""),
                (Class::Keyword, ""),
                (Class::Local, "r"),
            ],
            Notation::Asm => &[
                (Class::Global, "fn_pc"),
                (Class::Address, ""),
                (Class::Keyword, ""),
            ],
            Notation::Llvm => &[
                (Class::Keyword, "define"),
                (Class::Global, "@mw.L."),
                (Class::Local, "%a0"),
                (Class::Type, "i64"),
                (Class::Label, "entry:"),
            ],
            Notation::Text => &[],
        };
        for (class, piece) in expect {
            assert!(
                has(*class, piece),
                "{title}: no {class:?} `{piece}` in {found:?}"
            );
        }
    }
    // One IR of the last entry, printed as it is.
    let llvm = repl("1 + 2\n:ir llvm\n:q\n");
    assert!(llvm.contains("define ") && !llvm.contains("==="), "{llvm}");
    // A name that is an IR's is the definition's when one has it.
    let named = repl("def cut = 5\n:ir cut\n:q\n");
    assert!(named.contains("=== Core ==="), "{named}");
}

/// What a REPL session on `engine` answers, an entry at a time.
fn answers(engine: &str, lines: &str) -> Vec<String> {
    repl(&format!("{engine}\n{lines}:q\n"))
        .lines()
        .filter_map(|l| l.strip_prefix("= "))
        .map(str::to_string)
        .collect()
}

/// An entry is compiled as `def it = ...`, and a definition's own name is in
/// its module's scope: `it` used to be the entry itself rather than the one
/// before, which ran until the address space was gone, and the session with it.
#[test]
fn an_entry_reads_the_entries_before_it() {
    for engine in [":vm", ":jit"] {
        let says = |lines: &str, want: &[&str]| {
            assert_eq!(answers(engine, lines), want, "{engine}: {lines:?}");
        };
        says("1 + 2\nit * 10\n", &["3", "30"]);
        says("1 + 2\nit\nit + 1\n", &["3", "3", "4"]);
        says("[1, 2]\n[it, it]\n", &["[1, 2]", "[[1, 2], [1, 2]]"]);
        says("\"a\"\nit ++ \"b\"\n", &["\"a\"", "\"ab\""]);
        says("(1, 2)\nfst it + snd it\n", &["(1, 2)", "3"]);
        // A closure, called from a later entry and closing over an earlier one.
        says("\\y -> y + 1\nit 2\n", &["<closure>", "3"]);
        says("5\n\\y -> it + y\nit 4\n", &["5", "<closure>", "9"]);
        // A definition reads what its name meant before it, as a `let` does.
        says("def x = 5\nx * 2\n", &["5", "10"]);
        says("def x = 5\ndef x = x * 2\nx\n", &["5", "10", "10"]);
        // Inside a function its name is itself: that is how it can recurse.
        says(
            "def f = \\n -> if n == 0 then 1 else n * f (n - 1)\nf 5\n",
            &["<closure>", "120"],
        );
        // With nothing before it there is nothing to read, and the session
        // goes on.
        says("it\n1\n", &["1"]);
        says("def x = x + 1\n1\n", &["1"]);
    }
}
