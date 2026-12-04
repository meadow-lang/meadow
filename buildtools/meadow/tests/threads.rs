//! Green threads, as the type checker sees them.
//!
//! What they do at run time is in `glade/tests/differential.rs`, where both
//! schedulers are held to the same answers.

mod common;
use common::{errors, errors_std_with, eval_main_std, run_main_std, schemes_std};

#[test]
fn the_thread_api_has_the_thread_effect_in_its_types() {
    let out =
        schemes_std("use Std.Thread as T\ndef s = T.spawn\ndef a = T.await\ndef r = T.receive\n");
    assert!(
        out.contains("s : forall a e. (() -> a ! Eff) -> Task a ! { Thread | e }"),
        "{out}"
    );
    assert!(
        out.contains("a : forall a e. Task a -> a ! { Thread | e }"),
        "{out}"
    );
    assert!(
        out.contains("r : forall a e. Channel a -> a ! { Thread | e }"),
        "{out}"
    );
}

#[test]
fn a_thread_may_not_perform_an_effect_only_its_spawner_handles() {
    // A spawned thread starts with no handlers; `Log` would have nobody to
    // answer it.
    let src = "effect Log { log : String -> () }\n\
               def result = threadAwait (threadSpawn (\\() -> log \"hello\"))\n";
    assert_eq!(
        errors(src),
        "type mismatch: the effect `Log` is not allowed here"
    );
}

#[test]
fn a_thread_may_perform_what_the_runtime_answers() {
    let src = "use Std.Thread as T\n\
               def result = T.await (T.spawn (\\() -> let _ = println \"hi\" in toInt 1))\n";
    assert_eq!(
        errors_std_with(src, meadow::Options::debug().entry("result")),
        ""
    );
}

#[test]
fn a_thread_may_handle_its_own_effects() {
    let src = "effect Log { log : String -> () }\n\
               def result = threadAwait (threadSpawn (\\() -> handle (let _ = log \"x\" in toInt 1) with { log m k -> toInt 3 }))\n";
    assert_eq!(errors(src), "");
}

#[test]
fn the_thread_effect_can_be_written_in_an_annotation() {
    let src = "fun spawnIt (f : () -> Int ! { Thread }) = f ()\ndef result = 0\n";
    assert_eq!(errors(src), "");
    let src = "fun cell (f : () -> Int ! { Mut }) = f ()\ndef result = 0\n";
    assert_eq!(errors(src), "");
}

#[test]
fn a_program_with_threads_runs_through_the_front_door() {
    let src = "use Std.Thread as T\n\
               fun fib (n : Int) = if n < 2 then n else fib (n - 1) + fib (n - 2)\n\
               def result = T.parMap (\\n -> fib n) [10, 15, 20]\n";
    assert_eq!(eval_main_std(src), "[55, 610, 6765]");
}

// --- cancellation ------------------------------------------------------------
//
// What the schedulers do with a cancel is in `glade/tests/differential.rs`;
// these are the parts that need the standard library's effects: an
// operation the runtime answers is where a cancelled thread stops, as a thread
// operation is.

const ENGINES: [meadow::Engine; 3] = [meadow::Engine::Vm, meadow::Engine::Jit, meadow::Engine::Cek];

#[test]
fn the_cancel_api_has_the_thread_effect_in_its_types() {
    let out = schemes_std("use Std.Thread as T\ndef c = T.cancel\ndef d = T.cancelled\n");
    assert!(
        out.contains("c : forall a e. Task a -> () ! { Thread | e }"),
        "{out}"
    );
    assert!(
        out.contains("d : forall e. () -> Bool ! { Thread | e }"),
        "{out}"
    );
}

#[test]
fn a_cancelled_thread_stops_at_an_operation_the_runtime_answers() {
    // It asks the time, over and over, under a handler of its own, and makes
    // no thread operation: the clock is where it stops.
    let src = "use Std.Thread as T
               use Std.Time (monotonic)
               effect Ask { ask : () -> Int }
               fun loop (n : Int) = if monotonic () < 0 then n else loop (n + ask ())
               def result =
                 let t = T.spawn (\\() -> handle loop 0 with { ask u k -> k 1 }) in
                 let _ = T.yieldNow () in
                 let _ = T.cancel t in
                 T.await t
";
    for engine in ENGINES {
        assert_eq!(run_main_std(src, engine), "cancelled", "{engine}");
    }
}

#[test]
fn a_thread_cancelled_while_it_waits_on_a_socket_is_woken() {
    // Nobody ever connects: unless the cancel wakes the thread, `await` waits
    // for ever. `main` gives it a while to get into its accept first; the
    // accept itself goes on until the run ends.
    let src = "use Std.Thread as T
               use Std.Net as Net
               use Std.Time (sleep)
               def result =
                 match Net.listen \"127.0.0.1\" 0 with
                 | Err why -> why
                 | Ok l ->
                     let t = T.spawn (\\() -> match Net.accept l with | Ok _ -> \"accepted\" | Err why -> why) in
                     let _ = T.yieldNow () in
                     let _ = sleep 50 in
                     let _ = T.cancel t in
                     T.await t
";
    for engine in ENGINES {
        assert_eq!(run_main_std(src, engine), "cancelled", "{engine}");
    }
}

#[test]
fn a_thread_that_only_waits_on_sockets_is_not_taken_for_a_deadlock() {
    // One thread, and every write and read a call an I/O thread makes. The
    // scheduler once counted the thread out and then looked for calls under
    // way, so an answer that came in between left it seeing neither, and it
    // reported a deadlock in a program that was running. A busy machine made
    // that likely, so several runs go at once, each with workers of its own.
    let src = "use Std.Net as Net
               fun spin (c : Net.Stream) (s : Net.Stream) (n : Int) : Int ! Eff =
                 if n == 0 then 0
                 else
                   (match Net.writeText c \"x\" with
                    | Err _ -> n
                    | Ok _ ->
                        (match Net.read s 1 with
                         | Err _ -> n
                         | Ok _ -> spin c s (n - 1)))
               fun talk () : Int ! Eff =
                 match Net.listen \"127.0.0.1\" 0 with
                 | Err _ -> -1
                 | Ok l ->
                     (match Net.port l with
                      | Err _ -> -2
                      | Ok p ->
                          (match Net.connect \"127.0.0.1\" p with
                           | Err _ -> -3
                           | Ok c ->
                               (match Net.accept l with
                                | Err _ -> -4
                                | Ok (s, _) -> spin c s ROUNDS)))
               def result = talk ()
";
    // How often one batch caught the old count: on Windows, sixty-four short
    // runs at once, ten times in twelve on two cores and nine in ten on four,
    // so two batches catch it about 97 times in 100. On Linux eight longer
    // runs, one time in twenty-four on two cores and seven in twenty-four on
    // four: twelve batches catch it about 98 times in 100 on four cores, and
    // only about 39 in 100 on two. More would cost CI more time than it has.
    let (rounds, at_once, batches) = if cfg!(windows) {
        (5000, 64, 2)
    } else {
        (20000, 8, 12)
    };
    let program = compiled_std(&src.replace("ROUNDS", &rounds.to_string()));
    for _ in 0..batches {
        for out in all_at_once(&program, at_once) {
            assert_eq!(out, "0");
        }
    }
}

/// `src` compiled against `Std` once, to be run many times.
fn compiled_std(src: &str) -> meadow_compiler::core::Program {
    let (program, diags) = meadow::pipeline::compile_str_with_std(
        "test",
        src,
        meadow::Options::debug().entry("result"),
    );
    let said: Vec<_> = diags.iter().map(|d| d.msg.clone()).collect();
    assert!(said.is_empty(), "compile errors:\n{}", said.join("\n"));
    meadow_compiler::core::prune::prune(&program)
}

/// `program` run on Glade `n` times at once, each run with workers of its
/// own: a busy machine is where a race in the scheduler shows.
fn all_at_once(program: &meadow_compiler::core::Program, n: usize) -> Vec<String> {
    std::thread::scope(|s| {
        let runs: Vec<_> = (0..n)
            .map(|_| {
                s.spawn(|| {
                    let opt = meadow::Options::debug().entry("result").opt;
                    meadow::runtime::run(program, meadow::Engine::Vm, opt).unwrap_or_else(|e| e)
                })
            })
            .collect();
        runs.into_iter()
            .map(|r| {
                r.join()
                    .expect("the run ends without the runtime panicking")
            })
            .collect()
    })
}

// A thread parks by saying where it waits and then looking at its cancel
// flag; a canceller sets the flag and then looks where it waits. A cancel
// that fell between the two once found the thread, took it and woke it,
// while the thread itself saw the flag, went to take itself back, found
// nothing, and the runtime panicked. Each of these makes many threads go into
// one kind of wait while `main` cancels them, at slightly different moments.

/// A program that, 2000 times, starts a thread that tells `main` it is ready
/// and then waits as `wait` does, and cancels it. Each round the thread spins
/// for up to `late` steps before it waits, and `main` for up to `early` before
/// it cancels, so that the cancel comes at a different moment of the wait's
/// beginning; how much of each a wait needs was found by trying. `closed` is a
/// closed stream, whose reads fail at once; one is made first, so that the
/// thread goes through an I/O thread and on to whichever worker is free, away
/// from `main`.
fn cancels_into(wait: &str, early: u32, late: u32) -> String {
    format!(
        "use Std.Thread as T
         use Std.Net as Net
         use Std.Stm as S
         use Std.Time (sleep)
         fun spin (n : Int) : Int = if n <= 0 then 0 else spin (n - 1)
         fun waitFor tv = if S.readTVarIO tv then () else waitFor tv
         fun reads (s : Net.Stream) : Int ! Eff = match Net.read s 1 with | _ -> reads s
         fun rounds (closed : Net.Stream) (n : Int) : Int ! Eff =
           if n == 0 then 0
           else
             let ready = S.newTVarIO False in
             let never = S.newTVarIO False in
             let t = T.spawn (\\() ->
               let _ = Net.read closed 1 in
               let _ = S.atomically (\\() -> S.writeTVar ready True) in
               let _ = spin (n % {late}) in
               {wait}) in
             let _ = waitFor ready in
             let _ = spin (n % {early}) in
             let _ = T.cancel t in
             rounds closed (n - 1)
         def result =
           match Net.listen \"127.0.0.1\" 0 with
           | Err _ -> -1
           | Ok l ->
               (match Net.port l with
                | Err _ -> -2
                | Ok p ->
                    (match Net.connect \"127.0.0.1\" p with
                     | Err _ -> -3
                     | Ok c -> let _ = Net.close c in rounds c 2000))
"
    )
}

/// `batches` batches of runs of [`cancels_into`], `at_once` runs at a time.
/// Each test's numbers were chosen so that, with the bug back, the test
/// fails on a machine limited to two cores most of the time, in little time.
fn cancels_race_a_wait(wait: &str, early: u32, late: u32, at_once: usize, batches: usize) {
    let program = compiled_std(&cancels_into(wait, early, late));
    for _ in 0..batches {
        for out in all_at_once(&program, at_once) {
            assert_eq!(out, "0", "{wait}");
        }
    }
}

#[test]
fn a_cancel_racing_a_thread_into_a_socket_call_wakes_it_once() {
    // On two cores a batch caught it six times in eight on Windows, and on
    // Linux the first batch did.
    cancels_race_a_wait("reads closed", 31, 1, 4, 2);
}

#[test]
fn a_cancel_racing_a_thread_into_a_sleep_wakes_it_once() {
    // The cancel has to come late. On two cores, Windows caught it with more
    // runs at once than cores, every batch of eight; Linux with one run at a
    // time, one batch in two -- where eight at once caught nothing, slowly.
    let (at_once, batches) = if cfg!(windows) { (8, 1) } else { (1, 16) };
    cancels_race_a_wait("let _ = sleep 3600000 in 0", 1, 400, at_once, batches);
}

#[test]
fn a_cancel_racing_a_thread_into_a_retry_wakes_it_once() {
    // On two cores a batch caught it seven times in eight on Windows, and on
    // Linux the first batch did.
    let batches = if cfg!(windows) { 2 } else { 4 };
    cancels_race_a_wait(
        "S.atomically (\\() -> let _ = S.check (S.readTVar never) in 0)",
        31,
        1,
        4,
        batches,
    );
}

#[test]
fn a_deadlock_after_a_call_whose_thread_was_cancelled_is_reported() {
    // The thread is cancelled while its read is being made, and goes; the
    // read goes on, and is still under way when `main` waits on a channel
    // nobody has. Nothing is left that could wake it once the read times
    // out -- which the scheduler once let pass, and the run hung.
    let src = "use Std.Thread as T
               use Std.Net as Net
               use Std.Time (sleep)
               fun reads (s : Net.Stream) : Int ! Eff = match Net.read s 1 with | _ -> reads s
               def result =
                 match Net.listen \"127.0.0.1\" 0 with
                 | Err why -> why
                 | Ok l ->
                     (match Net.port l with
                      | Err why -> why
                      | Ok p ->
                          (match Net.connect \"127.0.0.1\" p with
                           | Err why -> why
                           | Ok c ->
                               (match Net.accept l with
                                | Err why -> why
                                | Ok (s, _) ->
                                    (match Net.setTimeout s 300 with
                                     | Err why -> why
                                     | Ok _ ->
                                         let t = T.spawn (\\() -> reads s) in
                                         let _ = sleep 50 in
                                         let _ = T.cancel t in
                                         T.receive (T.newChannel ())))))
";
    let program = compiled_std(src);
    let (tx, rx) = std::sync::mpsc::channel();
    // Left behind if it hangs: the process ends with the tests.
    std::thread::spawn(move || {
        let opt = meadow::Options::debug().entry("result").opt;
        let _ = tx.send(meadow::runtime::run(&program, meadow::Engine::Vm, opt));
    });
    let out = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the run ends, with the deadlock reported");
    match out {
        Err(why) if why.starts_with("deadlock: ") => {}
        other => panic!("{other:?}"),
    }
}

// --- sleeping ----------------------------------------------------------------

#[test]
fn a_sleeping_thread_is_woken_by_a_cancel() {
    // An hour's `Time.sleep`, on the scheduler's timer: the cancel wakes it.
    let src = "use Std.Thread as T
               use Std.Time (sleep)
               def result =
                 let t = T.spawn (\\() -> let _ = sleep 3600000 in \"slept\") in
                 let _ = sleep 20 in
                 let _ = T.cancel t in
                 T.await t
";
    for engine in ENGINES {
        assert_eq!(run_main_std(src, engine), "cancelled", "{engine}");
    }
}

#[test]
fn many_sleepers_share_the_workers() {
    // A thousand threads asleep at once, each a tenth of a second: together
    // they take about that long, however few the workers.
    let src = "use Std.Thread as T
               use Std.Time (sleep)
               use Std.Collections.Vector as V
               def result =
                 let ts = V.map (\\i -> T.spawn (\\() -> let _ = sleep 100 in i)) (V.range (toInt 0) 1000) in
                 V.foldl (\\acc t -> acc + T.await t) 0 ts
";
    let began = std::time::Instant::now();
    for engine in ENGINES {
        assert_eq!(run_main_std(src, engine), "499500", "{engine}");
    }
    let took = began.elapsed();
    assert!(took < std::time::Duration::from_secs(120), "took {took:?}");
}

// --- releases and time limits ------------------------------------------------

#[test]
fn the_cleanup_api_holds_releases_to_what_the_runtime_answers() {
    let out = schemes_std(
        "use Std.Thread as T\ndef b = T.bracket\ndef f = T.finally\ndef d = T.defer\n\
         def r = T.race\ndef t = T.timeout\n",
    );
    for want in [
        "b : forall a e b. (() -> a ! { Thread | e }) -> (a -> () ! Eff) -> (a -> b ! { Thread | e }) -> b ! { Thread | e }",
        "f : forall a e. (() -> () ! Eff) -> (() -> a ! { Thread | e }) -> a ! { Thread | e }",
        "d : forall e. (() -> () ! Eff) -> () ! { Thread | e }",
        "r : forall a b e. (() -> a ! Eff) -> (() -> b ! Eff) -> Either a b ! { Thread | e }",
        "t : forall a e. Int -> (() -> a ! Eff) -> Maybe a ! { Thread | e }",
    ] {
        assert!(out.contains(want), "{want}\n{out}");
    }
    // A release performing an effect only the program handles would have
    // nobody to answer it on the way out of a failure.
    let src = "use Std.Thread as T\n\
               effect Note { note : String -> () }\n\
               def result = handle T.finally (\\() -> note \"done\") (\\() -> toInt 1) with { note s k -> k () }\n";
    assert_eq!(
        errors_std_with(src, meadow::Options::debug().entry("result")),
        "type mismatch: the effect `Note` is not allowed here"
    );
}

#[test]
fn releases_run_as_brackets_end_and_as_threads_do() {
    let src = "use Std.Thread as T
               fun note log (n : Int) = setRef log (getRef log * 10 + n)
               def result =
                 let log = newRef (toInt 0) in
                 let s = T.bracket (\\() -> 1) (\\n -> note log n) (\\a ->
                   T.bracket (\\() -> 2) (\\n -> note log n) (\\b -> a + b)) in
                 let told = T.newChannel () in
                 let never = T.newChannel () in
                 let failing = T.spawn (\\() -> T.finally (\\() -> T.send told \"failed\") (\\() -> toInt 1 / toInt 0)) in
                 let f = T.receive told in
                 let waiting = T.spawn (\\() -> T.finally (\\() -> T.send told \"cancelled\") (\\() -> T.receive never)) in
                 let _ = T.cancel waiting in
                 (s, getRef log, f, T.receive told)
";
    for engine in ENGINES {
        assert_eq!(
            run_main_std(src, engine),
            "(3, 21, \"failed\", \"cancelled\")",
            "{engine}"
        );
    }
}

#[test]
fn a_time_limit_answers_in_time_or_stops_what_is_slow() {
    // A slow action is cancelled where it sleeps, its release runs before
    // `timeout` returns, and nothing of it is left: the run ends.
    let src = "use Std.Thread as T
               use Std.Time (sleep)
               def result =
                 let told = T.newChannel () in
                 let fast = T.timeout 60000 (\\() -> toInt 6 * 7) in
                 let slow = T.timeout 20 (\\() -> T.finally (\\() -> T.send told \"stopped\") (\\() -> let _ = sleep 3600000 in toInt 0)) in
                 (fast, slow, T.receive told)
";
    for engine in ENGINES {
        assert_eq!(
            run_main_std(src, engine),
            "(Just(42), None, \"stopped\")",
            "{engine}"
        );
    }
    // A race fails as its first thread to end did.
    let src = "use Std.Thread as T
               def result =
                 let never = T.newChannel () in
                 T.race (\\() -> toInt 1 / toInt 0) (\\() -> T.receive never)
";
    for engine in ENGINES {
        assert_eq!(run_main_std(src, engine), "division by zero", "{engine}");
    }
}
