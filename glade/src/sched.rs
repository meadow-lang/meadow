//! The scheduler: green threads, each with a heap of its own, run M:N on a pool
//! of OS threads.
//!
//! # What a green thread is
//!
//! A [`Vm`]: a register file, a program counter and a heap.
//! Its call stack is the frame stack, which is chunks of that heap and not the
//! OS thread's stack, so that is all of it -- a thread that is not
//! running is a value that can be put in a queue, and any OS thread can pick
//! it up and carry on. The OS threads are workers and nothing else; a program
//! never sees one.
//!
//! # The rule: a heap belongs to one thread
//!
//! Only the OS thread currently running a green thread touches that thread's
//! heap. Values reach another thread in three ways -- the function it is
//! spawned with, a message on a channel, the result `await` returns -- and each
//! is exported to a [`Parcel`] by the thread that has the value, and imported by
//! the thread that receives it, when it next runs. A parcel waiting in a channel
//! belongs to no heap at all. So there is no shared mutable memory between
//! threads, no locking in the machine, and each heap is collected on its own
//! with nothing else stopping.
//!
//! # Work stealing
//!
//! Every worker has a run queue of its own. A thread it spawns, a thread it
//! wakes -- by sending to a channel someone waits on, or by finishing a thread
//! someone awaits -- and a thread of its own that used up its slice all go on
//! *its* queue, so a thread keeps to the core it is on and its heap stays in
//! that core's cache. A worker with nothing to do takes half of another
//! worker's queue: work spreads to idle cores, and only to idle cores.
//!
//! A thread woken by a message or a result goes one better: into the worker's
//! *next* slot, which is not stealable and runs as soon as the current thread
//! stops. A send and the receive it answers then happen on one core, back to
//! back, the way a pipeline wants -- where waking a sleeping core to carry every
//! message across would cost more than the message. A worker is woken to steal
//! only when a queue holds more than its owner will run next.
//!
//! One shared queue remains for fairness: a worker looks at it first every
//! [`GLOBAL_EVERY`] turns. The locks are per queue, per channel and per thread
//! handle, so workers that are not touching the same things do not wait on each
//! other.
//!
//! # How a thread operation happens
//!
//! A primitive cannot carry one out: the channels and the other threads are
//! here. It leaves a [`Request`] in the machine and returns, and the worker
//! running the machine does what was asked, then either carries on with the
//! same thread -- a send, a spawn, a new channel -- or parks it with whatever
//! it is waiting for: a receive on an empty channel, an `await` on a thread
//! still running. Whoever wakes it attaches the answer as a [`Wake`], and it is
//! delivered into the thread's registers when it runs again.
//!
//! # Cancellation
//!
//! A thread asked to stop (see `meadow_core::thread`) fails at its next
//! operation the runtime answers: a thread operation, which is a request, so
//! [`Worker::settle`] looks at the thread's [`Ctl`] before it does what was
//! asked -- and again under the lock of the channel or the thread a receive or
//! an `await` takes its answer from, since an answer that came after the
//! cancel must not reach it; or one of the world's, where the machine looks itself
//! (`Vm::cancel`). One that makes neither is ended when it is preempted the
//! second time after the cancel -- a slice's grace -- unless it has asked and
//! been told. A thread already waiting has to be found and woken. It said
//! where it waits in its `Ctl` when it parked, then looked at the flag, under
//! the lock of what it waits on; the canceller sets the flag and then reads
//! where. So either the canceller finds it there -- taking the same lock to
//! take it out -- or the thread saw the flag and did not wait at all. The
//! place is only a hint: a thread woken some other way leaves it behind, and
//! a canceller that looks there finds nobody, which is right, since that
//! thread is running and will see the flag itself.
//!
//! # Sleeping
//!
//! A `Time.sleep` is a request too ([`Request::Sleep`]): the thread is filed
//! on the run's timer ([`Timers`]), and the worker runs another. One timer
//! thread, started with the first sleep, wakes each sleeper when its time
//! comes onto the shared queue. A sleeper counts with the calls into the world
//! as pending -- a thread that will wake -- from before it is filed until
//! whoever takes it out (the timer, or a canceller, who finds it by its
//! `Ctl` as any waiting thread) has made it active again.
//!
//! # Releases on the way out
//!
//! A thread's code that halts or fails is not the end of the thread while
//! its release stack (`Vm::exits`) holds anything: [`Worker::settle`] keeps
//! how it ended in [`Fiber::ending`] and starts the newest release in the
//! same machine, under no handlers ([`Vm::start_release`]), and each release
//! that halts or fails brings it back for the next, until the stack is empty
//! and the thread completes with what its code answered -- or with the first
//! failure, if a release failed where the code had not. From the first of
//! them, its `Ctl` counts it as held off for good: no cancel check stops it
//! and no canceller wakes it, and a release still running at its
//! [`RELEASE_GRACE`]th preemption point in a cancelled thread is ended there,
//! as one more failure. See `docs/CANCELLATION.md`.
//!
//! # Fairness, deadlock and the end
//!
//! A thread runs for [`SLICE`] instructions and then goes to the back of its
//! worker's queue, so a loop that never waits cannot starve the others. The
//! program ends when its first thread -- `main` -- does, as in Go; threads still
//! running then are dropped.
//!
//! Only a running thread can wake a waiting one, or a call into the world or
//! a sleep coming to its end. So the scheduler counts the threads that are
//! running or queued and the calls and sleeps under way, both in one word
//! ([`Live`]), and if that word reaches zero with `main` unfinished, every
//! thread is waiting on another and none ever will stop: a deadlock,
//! reported as an error. (A finished `main` is never counted out, so the word
//! stays above zero from then on.) Whatever takes it to zero reports it: most
//! often the last thread to wait, as it is counted out, but it can be a call
//! ending -- one whose thread a cancel took out of it while it was being
//! made, and which nobody else was waiting on. A call that never ends, such
//! as an `accept` nobody connects to, keeps the word above zero, and the
//! threads waiting then wait for as long as it does.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use meadow_bytecode::{Pc, Program, Reg};

use crate::heap::{Heap, Kind, Parcel, THREAD_INITIAL};
use crate::vm::{Error, Request, Vm};

/// Instructions a thread runs before another gets a turn.
pub const SLICE: u64 = 2048;

/// A worker looks at the shared queue before its own every this many turns, so
/// what is there is never starved by a busy local queue.
pub const GLOBAL_EVERY: u64 = 61;

/// How a run ended, and what the collectors did along the way.
pub struct Outcome {
    /// The main thread's result, rendered, or why it failed.
    pub result: Result<String, Error>,
    /// The main thread's answer itself, where it is not an object: what a C
    /// function a library exports answers (see [`run_export`]).
    pub answer: Option<crate::value::Value>,
    pub stats: Stats,
    /// Every thread's samples, merged. `None` unless the run was sampled.
    pub profile: Option<crate::profile::Profile>,
}

/// The collectors' work, summed over every thread that finished.
#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub threads: u64,
    pub collections: u64,
    pub allocated: u64,
    pub copied: u64,
    pub gc_nanos: u64,
    /// The main thread's heap and regions when it finished.
    pub heap_slots: usize,
    pub region_slots: usize,
    /// Threads taken from another worker's queue.
    pub stolen: u64,
    pub pauses: crate::pauses::Pauses,
    /// What each instruction allocated, summed over every thread. Only under
    /// `--features profile-alloc` -- see [`crate::profile::Sites`].
    #[cfg(feature = "profile-alloc")]
    pub sites: crate::profile::Sites,
    /// How many of each instruction the run retired.
    #[cfg(feature = "profile-alloc")]
    pub ops: crate::profile::Ops,
    /// Where each `invoke` went and which way each tag test did.
    #[cfg(feature = "profile-alloc")]
    pub feedback: crate::profile::Feedback,
    /// Slots promoted to old generations, marking cycles, and time spent
    /// marking on any thread.
    pub promoted: u64,
    pub cycles: u64,
    pub mark_nanos: u64,
    /// Slots and blocks evacuated out of sparse old blocks.
    pub evacuated: u64,
    pub evacuated_blocks: u64,
    /// The main thread's old generation when it finished: slots in its blocks,
    /// and slots its last marking cycle found alive. The difference is what
    /// fragmentation and the headroom before the next cycle cost.
    pub old_slots: usize,
    pub old_live: usize,
}

impl Stats {
    fn add(&mut self, heap: &Heap) {
        self.threads += 1;
        self.collections += heap.collections;
        self.allocated += heap.allocated;
        self.copied += heap.copied;
        self.gc_nanos += heap.gc_nanos;
        self.pauses.merge(&heap.pauses);
        self.promoted += heap.promoted;
        self.cycles += heap.cycles;
        self.mark_nanos += heap.mark_nanos;
        self.evacuated += heap.evacuated;
        self.evacuated_blocks += heap.evacuated_blocks;
        #[cfg(feature = "profile-alloc")]
        self.sites.merge(&heap.sites);
    }
}

/// How many OS threads run green threads: `MEADOW_THREADS` if it is set, or one
/// per core.
pub fn workers() -> usize {
    std::env::var("MEADOW_THREADS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// Run `program` from `entry` as its main thread, with [`workers`] OS threads,
/// until it finishes or `fuel` instructions have run across every thread.
pub fn run(program: &Program, entry: Pc, fuel: u64) -> Outcome {
    run_with(program, entry, fuel, workers())
}

/// [`run`], with the number of OS threads given.
pub fn run_with(program: &Program, entry: Pc, fuel: u64, workers: usize) -> Outcome {
    run_native(program, None, entry, fuel, workers)
}

/// How often to sample a run, and how deep -- see [`crate::profile`].
///
/// Every green thread gets its own [`crate::profile::Profile`], because every
/// green thread is its own machine with its own stack of continuations, and a
/// run's profile is all of them merged.
#[derive(Debug, Clone, Copy)]
pub struct Sampling {
    /// Block entries between samples for a profile of work, or `None` for a
    /// profile of time -- see [`crate::profile::When`] by way of
    /// [`crate::profile::Ticker`].
    pub every: Option<u64>,
    /// Samples a second, when `every` is `None`.
    pub hz: u64,
    pub depth: usize,
}

/// [`run_with`], with native code for some or all of the program's blocks --
/// every thread runs it where there is some, and the bytecode where not.
pub fn run_native(
    program: &Program,
    native: Option<&crate::jit::Native>,
    entry: Pc,
    fuel: u64,
    workers: usize,
) -> Outcome {
    run_sampled(program, native, entry, fuel, workers, None)
}

/// Where a run's output goes instead of the process's: what `print` writes on
/// any of its threads, a piece at a time. Shared, because every green thread
/// of the run writes to the one place.
pub type Sink = Arc<dyn Fn(&str) + Send + Sync>;

/// [`run_native`], with what the program prints handed to `sink` rather than
/// written out -- which is what lets many runs share a process without
/// sharing a terminal: a test runner running tests side by side.
pub fn run_captured(
    program: &Program,
    native: Option<&crate::jit::Native>,
    entry: Pc,
    fuel: u64,
    workers: usize,
    sink: Sink,
) -> Outcome {
    run_all(
        program,
        native,
        Wake::Entry(entry),
        fuel,
        workers,
        None,
        Some(sink),
    )
}

/// [`run_native`], sampled.
pub fn run_sampled(
    program: &Program,
    native: Option<&crate::jit::Native>,
    entry: Pc,
    fuel: u64,
    workers: usize,
    sampling: Option<Sampling>,
) -> Outcome {
    run_all(
        program,
        native,
        Wake::Entry(entry),
        fuel,
        workers,
        sampling,
        None,
    )
}

/// Run the definition at `entry` with `args`, as a call C made into a library
/// does: a run of its own, whose main thread is the call, which answers what
/// the definition answers -- a number, a `Bool`, a `Char` or `()` -- or why
/// it failed.
pub fn run_export(
    program: &Program,
    native: Option<&crate::jit::Native>,
    entry: Pc,
    args: Vec<crate::value::Value>,
) -> Result<crate::value::Value, Error> {
    let outcome = run_all(
        program,
        native,
        Wake::Call(entry, args),
        u64::MAX,
        workers(),
        None,
        None,
    );
    outcome.result?;
    outcome.answer.ok_or_else(|| Error {
        msg: "the call answered an object, which C cannot take".into(),
    })
}

/// A machine's output, sent to `sink`.
fn capture(vm: &mut Vm, sink: &Option<Sink>) {
    if let Some(sink) = sink {
        let sink = sink.clone();
        vm.io.output = Some(Box::new(move |s| sink(s)));
    }
}

fn run_all(
    program: &Program,
    native: Option<&crate::jit::Native>,
    start: Wake,
    fuel: u64,
    workers: usize,
    sampling: Option<Sampling>,
    sink: Option<Sink>,
) -> Outcome {
    let workers = workers.max(1);
    // One clock for the run. Every machine samples on it, so a thread that is
    // running contributes a sample per tick and a thread that is waiting
    // contributes none -- which is what makes the counts come out proportional
    // to processor time.
    let ticker = sampling
        .filter(|s| s.every.is_none())
        .map(|s| crate::profile::Ticker::at(s.hz));
    let world = Arc::new(crate::stm::World::default());
    // A call into a library starts small, as a spawned thread does: most
    // make little, and every call makes its heap anew.
    let vm = match start {
        Wake::Call(..) => Vm::with_heap(program, Heap::with_capacity(THREAD_INITIAL)),
        _ => Vm::new(program),
    };
    let mut main = Fiber::new(vm, 0, start);
    let main_ctl = main.ctl.clone();
    main.vm.scheduled = true;
    main.vm.world = Some(world.clone());
    main.vm.use_native(native);
    capture(&mut main.vm, &sink);
    if let Some(s) = sampling {
        main.vm.profile = Some(Box::new(match (&ticker, s.every) {
            (Some(t), _) => t.profile(s.depth),
            (None, every) => crate::profile::Profile::new(every.unwrap_or(1), s.depth),
        }));
    }
    let shared = Shared {
        program,
        native,
        fuel,
        steps: AtomicU64::new(0),
        locals: (0..workers).map(|_| Mutex::new(VecDeque::new())).collect(),
        global: Mutex::new(VecDeque::new()),
        channels: RwLock::new(Vec::new()),
        tasks: RwLock::new(vec![Arc::new(Mutex::new(Task {
            ctl: main_ctl,
            ..Task::default()
        }))]),
        world,
        stm_waiters: Mutex::new(std::collections::HashMap::new()),
        live: Live::main(),
        sleeping: AtomicUsize::new(0),
        sleep: Mutex::new(()),
        wake: Condvar::new(),
        done: AtomicBool::new(false),
        finished: Mutex::new(None),
        answer: Mutex::new(None),
        started: AtomicBool::new(false),
        stats: Mutex::new(Stats::default()),
        sampling,
        ticker,
        profile: Mutex::new(None),
        sink,
        waits: Arc::new(meadow_rt::net::Waits::default()),
        io: Mutex::new(IoQueue::default()),
        io_ready: Condvar::new(),
        timers: Mutex::new(Timers::default()),
        timer_ready: Condvar::new(),
        timing: AtomicBool::new(false),
    };
    lock(&shared.locals[0]).push_back(main);
    // The calling thread is worker 0. The others start with the first `spawn`,
    // so a program that never spawns never makes an OS thread.
    std::thread::scope(|scope| Worker::new(0, &shared).run(scope));
    let result = lock(&shared.finished).take().unwrap_or_else(|| {
        Err(Error {
            msg: "the scheduler stopped".into(),
        })
    });
    let stats = lock(&shared.stats).clone();
    let profile = lock(&shared.profile).take();
    let answer = lock(&shared.answer).take();
    Outcome {
        result,
        answer,
        stats,
        profile,
    }
}

/// A green thread, and what it gets when it next runs.
struct Fiber<'p> {
    vm: Vm<'p>,
    /// Its number, which is where `await` finds its result. `0` is `main`.
    task: u32,
    wake: Wake,
    /// Whether it has been asked to stop, and where it waits: shared with
    /// its [`Task`], where a canceller finds it.
    ctl: Arc<Ctl<'p>>,
    /// It asked whether it had been cancelled, and was told so: it stops of
    /// its own accord, and is not ended at a preemption point.
    seen: bool,
    /// Times it has been preempted since it was cancelled, or since the
    /// release it runs began: at [`GRACE`] -- [`RELEASE_GRACE`] for a
    /// release -- it is ended there.
    strikes: u32,
    /// How its own code ended, once it has, while the releases left on its
    /// stack run: what it then answers -- unless a release fails where it
    /// had succeeded. See `docs/CANCELLATION.md`.
    ending: Option<Result<Answer, Error>>,
}

/// What a thread's code answered, kept while its releases run.
enum Answer {
    /// `main`'s, rendered, and itself where it is not an object.
    Main {
        shown: String,
        answer: Option<crate::value::Value>,
    },
    /// Another thread's, exported for whoever awaits it.
    Parcel(Parcel),
}

/// Preemption points a cancelled thread gets, to stop of its own accord,
/// before it is ended at one.
const GRACE: u32 = 2;

/// The same for each release a cancelled thread runs: it has work it must
/// finish, but must not keep the thread for ever. See `docs/CANCELLATION.md`.
const RELEASE_GRACE: u32 = 16;

impl<'p> Fiber<'p> {
    fn new(vm: Vm<'p>, task: u32, wake: Wake) -> Box<Fiber<'p>> {
        let ctl: Arc<Ctl> = Arc::default();
        let mut f = Box::new(Fiber {
            vm,
            task,
            wake,
            ctl,
            seen: false,
            strikes: 0,
            ending: None,
        });
        f.vm.cancel = Some(f.ctl.cancelled.clone());
        f.vm.held_off = f.ctl.held_off.clone();
        f.vm.owner = meadow_rt::net::new_owner();
        f
    }
}

/// A thread's cancellation: see the module docs.
#[derive(Default)]
struct Ctl<'p> {
    /// Its machine reads it too, at every operation the runtime answers.
    cancelled: Arc<AtomicBool>,
    /// Releases it runs, and its way out: a cancel is held off while there
    /// are any. Its machine counts them.
    held_off: Arc<std::sync::atomic::AtomicU32>,
    parked: Mutex<Parked<'p>>,
}

/// Where a thread last waited -- a hint, since nothing clears it when the
/// thread is woken.
#[derive(Default)]
enum Parked<'p> {
    #[default]
    Nowhere,
    /// On the thread with this number, in `await`.
    Await(u32),
    /// On the channel with this number.
    Receive(u32),
    /// In `retry`. Weak, or a thread left waiting when the run ends would
    /// hold itself, through its `Ctl`, and its heap would never be let go.
    Stm(std::sync::Weak<Mutex<Option<(Box<Fiber<'p>>, Reg)>>>),
    /// On a call into the world, which an I/O thread makes.
    Io(std::sync::Weak<Mutex<Option<(Box<Fiber<'p>>, Reg)>>>),
    /// In `Time.sleep`, on the timer.
    Sleep(std::sync::Weak<Mutex<Option<(Box<Fiber<'p>>, Reg)>>>),
}

impl<'p> Ctl<'p> {
    /// The thread is about to wait `at`: say so, then answer whether it has
    /// been cancelled, in which case it must not wait. Called with what it
    /// waits on locked.
    fn park(&self, at: Parked<'p>) -> bool {
        *lock(&self.parked) = at;
        self.stops()
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn held_off(&self) -> bool {
        self.held_off.load(Ordering::SeqCst) > 0
    }

    /// Does a cancel stop it at an operation, or wake it from a wait? Not
    /// while it is held off.
    fn stops(&self) -> bool {
        self.cancelled() && !self.held_off()
    }
}

/// What a thread is given when it runs again.
enum Wake {
    /// Nothing: carry on from where it stopped.
    Go,
    /// Start at a definition -- the main thread.
    Entry(Pc),
    /// Start at a definition with these arguments -- the main thread of a
    /// call C made into a library.
    Call(Pc, Vec<crate::value::Value>),
    /// Start by calling a function with `()` -- a spawned thread.
    Start(Parcel, meadow_rt::desc::Desc),
    /// The answer to what it was waiting for, into a register.
    Deliver(Reg, Parcel),
    /// A new channel or thread handle, into a register.
    Handle(Reg, Kind, u32),
    /// What a call into the world answered, into a register.
    Built(Reg, crate::native::Build),
    /// An immediate -- a commit's `Bool`, a wait's `()` -- into a register.
    Set(Reg, crate::value::Value),
    /// What it was waiting for failed, with this message: the thread it
    /// awaited did.
    Fail(String),
}

#[derive(Default)]
struct Task<'p> {
    /// Its result exported for whoever awaits it -- any number of times, so
    /// kept -- or the message it failed with.
    outcome: Option<Result<Parcel, String>>,
    waiters: Vec<(Box<Fiber<'p>>, Reg)>,
    /// The thread's, while it runs: see [`Fiber::ctl`].
    ctl: Arc<Ctl<'p>>,
}

#[derive(Default)]
struct Channel<'p> {
    messages: VecDeque<Parcel>,
    receivers: VecDeque<(Box<Fiber<'p>>, Reg)>,
}

type Queue<'p> = Mutex<VecDeque<Box<Fiber<'p>>>>;

/// A thread parked by `retry`: shared between every `TVar` it waits on, and
/// taken out by whichever is written first.
type WaitSlot<'p> = Arc<Mutex<Option<(Box<Fiber<'p>>, Reg)>>>;

struct Shared<'p> {
    /// Where the run's output goes, if not to the process's -- see [`Sink`].
    sink: Option<Sink>,
    program: &'p Program,
    native: Option<&'p crate::jit::Native<'p>>,
    fuel: u64,
    steps: AtomicU64,
    /// One run queue per worker, stealable by the others.
    locals: Vec<Queue<'p>>,
    /// The queue every worker looks at now and then.
    global: Queue<'p>,
    channels: RwLock<Vec<Arc<Mutex<Channel<'p>>>>>,
    tasks: RwLock<Vec<Arc<Mutex<Task<'p>>>>>,
    /// Every `TVar`, and the threads waiting on each. A commit publishes its
    /// writes first and then looks here; a thread checks nothing it read has
    /// changed and parks itself, under this same lock -- so no write can fall
    /// between the check and the parking.
    world: Arc<crate::stm::World>,
    stm_waiters: Mutex<std::collections::HashMap<u32, Vec<WaitSlot<'p>>>>,
    /// Threads running or queued, and calls into the world and sleeps under
    /// way -- see [`Live`] and the module docs on deadlock.
    live: Live,
    /// Workers asleep, and what wakes them.
    sleeping: AtomicUsize,
    sleep: Mutex<()>,
    wake: Condvar,
    done: AtomicBool,
    finished: Mutex<Option<Result<String, Error>>>,
    /// The main thread's answer, where it is not an object: see
    /// [`Outcome::answer`].
    answer: Mutex<Option<crate::value::Value>>,
    /// Have the workers past the first been started?
    started: AtomicBool,
    stats: Mutex<Stats>,
    /// What a new thread's machine is given, and where every finished thread's
    /// samples are added up.
    sampling: Option<Sampling>,
    /// The run's clock, when it is being profiled for time. Held here so it
    /// outlives every thread that samples on it, and stops when the run does.
    ticker: Option<crate::profile::Ticker>,
    profile: Mutex<Option<crate::profile::Profile>>,
    /// The socket calls the run's threads are waiting in, stopped when it ends.
    waits: Arc<meadow_rt::net::Waits>,
    /// Threads waiting on a call into the world (`Request::Block`), each for
    /// an I/O thread to make it.
    io: Mutex<IoQueue<'p>>,
    io_ready: Condvar,
    /// Threads in `Time.sleep`, by when each wakes, for [`timer_thread`].
    timers: Mutex<Timers<'p>>,
    timer_ready: Condvar,
    /// Has the timer thread been started? With the first sleep.
    timing: AtomicBool,
}

/// The sleeping threads, soonest first.
#[derive(Default)]
struct Timers<'p> {
    due: std::collections::BinaryHeap<Due<'p>>,
    /// Breaks ties between threads that wake at the same moment: in the
    /// order they went to sleep.
    next: u64,
}

/// A thread asleep until `until` -- unless a cancel takes it out of its slot
/// first, and the timer finds the slot empty.
struct Due<'p> {
    until: std::time::Instant,
    seq: u64,
    slot: WaitSlot<'p>,
}

impl PartialEq for Due<'_> {
    fn eq(&self, other: &Self) -> bool {
        (self.until, self.seq) == (other.until, other.seq)
    }
}

impl Eq for Due<'_> {}

impl PartialOrd for Due<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Due<'_> {
    /// Reversed, so that the heap's greatest is the soonest.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (other.until, other.seq).cmp(&(self.until, self.seq))
    }
}

#[derive(Default)]
struct IoQueue<'p> {
    /// Each call, and the thread waiting on it -- which a cancel may take out
    /// first, leaving the slot empty.
    calls: VecDeque<(WaitSlot<'p>, crate::vm::Work)>,
    /// I/O threads waiting for a call.
    idle: usize,
}

/// What could still wake a waiting thread: threads running or queued
/// (active), and calls into the world made or to be made and threads asleep
/// on the timer (pending) -- a thread waiting on one of those is not
/// deadlocked, whatever else is waiting.
///
/// The two counts share one word, active in the low half and pending in the
/// high, so that the thread counted out last sees both at the same instant.
/// Kept apart, the last thread to wait would take active to zero and then
/// read pending, and an I/O thread answering a call in between -- counting
/// its thread active, then the call done -- would leave it reading no call
/// and no thread: a deadlock reported in a program with one thread that is
/// running. A program that only reads and writes sockets, on one thread,
/// did that now and then on a busy machine.
///
/// Whatever counts a thread active is counted itself as it does -- a running
/// thread, or a call or sleep not yet over -- so a word at zero stays there,
/// and both ways down to it, [`Live::release`] and [`Live::unpend`], say
/// when they took it there.
struct Live(AtomicU64);

impl Live {
    const ACTIVE: u64 = 1;
    const PENDING: u64 = 1 << 32;

    /// `main`, running.
    fn main() -> Self {
        Live(AtomicU64::new(Self::ACTIVE))
    }

    /// A thread is running or queued.
    fn activate(&self) {
        self.0.fetch_add(Self::ACTIVE, Ordering::SeqCst);
    }

    /// A thread stopped running or being queued. Is that the last thing that
    /// could wake anyone -- no thread active and nothing pending?
    #[must_use]
    fn release(&self) -> bool {
        let old = self.0.fetch_sub(Self::ACTIVE, Ordering::SeqCst);
        debug_assert!(old & 0xFFFF_FFFF != 0, "a thread counted out twice");
        old == Self::ACTIVE
    }

    /// A call into the world, or a sleep, is under way. Counted before its
    /// thread is counted out, so the two never both read zero.
    fn pend(&self) {
        self.0.fetch_add(Self::PENDING, Ordering::SeqCst);
    }

    /// A call or a sleep is over. Its thread, if it is to run, is counted
    /// active first. Was that the last thing that could wake anyone? It can
    /// be: a cancel takes a thread out of its call while the call is being
    /// made, and everything else may have stopped by the time it ends.
    #[must_use]
    fn unpend(&self) -> bool {
        let old = self.0.fetch_sub(Self::PENDING, Ordering::SeqCst);
        debug_assert!(old >> 32 != 0, "a call counted over twice");
        old == Self::PENDING
    }
}

/// A lock, carrying on past a panic elsewhere: the data behind these locks is
/// queues and counters, which a panicking worker leaves consistent.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl<'p> Shared<'p> {
    fn channel(&self, id: u32) -> Option<Arc<Mutex<Channel<'p>>>> {
        self.channels
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id as usize)
            .cloned()
    }

    fn task(&self, id: u32) -> Option<Arc<Mutex<Task<'p>>>> {
        self.tasks
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id as usize)
            .cloned()
    }

    /// End the run with `result`, unless something already has.
    fn finish(&self, result: Result<String, Error>) {
        let mut finished = lock(&self.finished);
        if finished.is_none() {
            *finished = Some(result);
        }
        drop(finished);
        self.done.store(true, Ordering::SeqCst);
        // A thread waiting on a socket -- a server's, accepting -- would keep
        // its worker, and so the run, from ever ending.
        self.waits.stop();
        {
            let _io = lock(&self.io);
            self.io_ready.notify_all();
        }
        {
            let _timers = lock(&self.timers);
            self.timer_ready.notify_all();
        }
        let _guard = lock(&self.sleep);
        self.wake.notify_all();
    }

    /// A thread stopped counting as active: it finished, or it is waiting now.
    /// Called with whatever it waits on still locked, so nothing can wake it
    /// before it is counted out.
    fn release(&self) {
        if self.live.release() {
            self.deadlock();
        }
    }

    /// A call into the world or a sleep is over: see [`Live::unpend`]. Not
    /// called holding a lock [`Shared::finish`] takes.
    fn unpend(&self) {
        if self.live.unpend() {
            self.deadlock();
        }
    }

    /// Nothing running, nothing queued and nothing pending: nobody is left
    /// who could wake a waiting thread, or start anything that could.
    fn deadlock(&self) {
        self.finish(Err(Error {
            msg: meadow_rt::thread::DEADLOCK.into(),
        }));
    }

    /// Wake a sleeping worker, if there is one, to look for work.
    fn nudge(&self) {
        if self.sleeping.load(Ordering::SeqCst) > 0 {
            let _guard = lock(&self.sleep);
            self.wake.notify_one();
        }
    }

    /// Is there anything in any queue?
    fn any_work(&self) -> bool {
        !lock(&self.global).is_empty() || self.locals.iter().any(|q| !lock(q).is_empty())
    }
}

/// Ends the run if the worker holding it panics.
///
/// A panic is the runtime's own bug -- a program's failures are `Err`s -- but it
/// must not hang the run. The panicking worker's thread dies with it, still
/// counted as active, so without this the other workers would wait for it
/// forever and the scope would wait for them. Stopping everyone lets the scope
/// finish, and it passes the panic on.
struct StopOnPanic<'s, 'p>(&'s Shared<'p>);

impl Drop for StopOnPanic<'_, '_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.finish(Err(Error {
                msg: "the runtime panicked".into(),
            }));
        }
    }
}

/// The worker's socket calls as the run's (`meadow_rt::net::Waits`), until
/// it stops.
struct JoinWaits;

impl JoinWaits {
    fn new(waits: &Arc<meadow_rt::net::Waits>) -> Self {
        meadow_rt::net::join(waits);
        JoinWaits
    }
}

impl Drop for JoinWaits {
    fn drop(&mut self) {
        meadow_rt::net::leave();
    }
}

/// One OS thread's view of the scheduler.
struct Worker<'s, 'p> {
    index: usize,
    shared: &'s Shared<'p>,
    /// The thread to run as soon as the current one stops: the last one this
    /// worker woke. Only this worker sees it, so it cannot be stolen.
    next: Option<Box<Fiber<'p>>>,
    turns: u64,
    /// Where the next search for a victim starts, varied so that idle workers
    /// do not all pile onto the same one.
    rng: u64,
}

/// Why a thread stopped running.
enum Stop {
    Halted(crate::value::Value),
    Failed(Error),
    Requested(Request),
    Preempted,
    OutOfFuel,
}

impl<'s, 'p: 's> Worker<'s, 'p> {
    fn new(index: usize, shared: &'s Shared<'p>) -> Self {
        Worker {
            index,
            shared,
            next: None,
            turns: 0,
            rng: 0x9E37_79B9_7F4A_7C15 ^ (index as u64 + 1),
        }
    }

    /// Take a thread, run it until it stops, deal with why, repeat.
    fn run(mut self, scope: &'s std::thread::Scope<'s, '_>) {
        let sh = self.shared;
        let _stop_everyone = StopOnPanic(sh);
        let _waits = JoinWaits::new(&sh.waits);
        loop {
            if sh.done.load(Ordering::SeqCst) {
                return;
            }
            let Some(mut fiber) = self.find() else {
                self.idle();
                continue;
            };
            // Run it for as long as it keeps going. A request that does not make
            // it wait comes straight back here.
            loop {
                let stop = run_slice(sh, &mut fiber);
                match self.settle(scope, fiber, stop) {
                    Some(f) => fiber = f,
                    None => break,
                }
            }
        }
    }

    /// The next thread to run: this worker's own, the shared queue's, or
    /// another worker's.
    fn find(&mut self) -> Option<Box<Fiber<'p>>> {
        let sh = self.shared;
        self.turns += 1;
        if let Some(f) = self.next.take() {
            return Some(f);
        }
        if self.turns % GLOBAL_EVERY == 0 {
            if let Some(f) = lock(&sh.global).pop_front() {
                return Some(f);
            }
        }
        if let Some(f) = lock(&sh.locals[self.index]).pop_front() {
            return Some(f);
        }
        if let Some(f) = lock(&sh.global).pop_front() {
            return Some(f);
        }
        self.steal()
    }

    /// Take half of some other worker's queue, from the end it runs last.
    fn steal(&mut self) -> Option<Box<Fiber<'p>>> {
        let sh = self.shared;
        let n = sh.locals.len();
        if n == 1 {
            return None;
        }
        // xorshift: enough to spread the victims, and no dependency.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let start = (self.rng % n as u64) as usize;
        for k in 0..n {
            let victim = (start + k) % n;
            if victim == self.index {
                continue;
            }
            let mut taken = {
                let mut q = lock(&sh.locals[victim]);
                let half = q.len().div_ceil(2);
                let at = q.len() - half;
                q.split_off(at)
            };
            if let Some(first) = taken.pop_front() {
                if !taken.is_empty() {
                    lock(&sh.locals[self.index]).extend(taken);
                }
                lock(&sh.stats).stolen += 1;
                return Some(first);
            }
        }
        None
    }

    /// Nothing to do: sleep until woken, or briefly, in case.
    fn idle(&self) {
        let sh = self.shared;
        let guard = lock(&sh.sleep);
        // Counted as asleep *before* the last look, so a thread queued after
        // that look finds `sleeping` set and wakes this worker.
        sh.sleeping.fetch_add(1, Ordering::SeqCst);
        if !sh.done.load(Ordering::SeqCst) && !sh.any_work() {
            let _ = sh.wake.wait_timeout(guard, Duration::from_millis(50));
        }
        sh.sleeping.fetch_sub(1, Ordering::SeqCst);
    }

    /// Put a new thread on this worker's queue, counted as active, where an
    /// idle worker may take it.
    fn schedule(&self, fiber: Box<Fiber<'p>>) {
        self.shared.live.activate();
        self.requeue(fiber);
    }

    /// Run a thread this worker just woke as soon as the current one stops,
    /// counted as active. Whatever held the slot before goes on the queue.
    fn schedule_next(&mut self, fiber: Box<Fiber<'p>>) {
        self.shared.live.activate();
        if let Some(bumped) = self.next.replace(fiber) {
            self.requeue(bumped);
        }
    }

    /// Put an already active thread back on this worker's queue, and wake a
    /// worker to take it if this one has more than it can run.
    fn requeue(&self, fiber: Box<Fiber<'p>>) {
        let waiting = {
            let mut q = lock(&self.shared.locals[self.index]);
            q.push_back(fiber);
            q.len()
        };
        if waiting > 1 || self.next.is_some() {
            self.shared.nudge();
        }
    }

    /// Start the other workers, the first time a thread is spawned.
    fn start_workers(&self, scope: &'s std::thread::Scope<'s, '_>) {
        let sh = self.shared;
        if sh.started.swap(true, Ordering::SeqCst) {
            return;
        }
        for index in 1..sh.locals.len() {
            scope.spawn(move || Worker::new(index, sh).run(scope));
        }
    }

    /// Take a finished thread's samples into the run's.
    ///
    /// Every thread that stops for good, not only `main`: a green thread is its
    /// own machine with its own chain of continuations, so a run's profile is
    /// all of them. Missing this is how a profile of a program that does its
    /// work on spawned threads comes back empty.
    fn collect(sh: &Shared<'p>, fiber: &mut Fiber<'p>) {
        #[cfg(feature = "profile-alloc")]
        {
            let mut stats = lock(&sh.stats);
            stats.ops.merge(&fiber.vm.ops);
            stats.feedback.merge(&fiber.vm.feedback);
        }
        let Some(p) = fiber.vm.profile.take() else {
            return;
        };
        let mut into = lock(&sh.profile);
        match &mut *into {
            Some(all) => all.merge(&p),
            None => *into = Some(*p),
        }
    }

    /// Act on why a thread stopped. `Some` hands it back to keep running.
    fn settle(
        &mut self,
        scope: &'s std::thread::Scope<'s, '_>,
        mut fiber: Box<Fiber<'p>>,
        stop: Stop,
    ) -> Option<Box<Fiber<'p>>> {
        let sh = self.shared;
        match stop {
            Stop::Preempted => {
                // A release taken back to run in place: its own grace. A
                // thread that has taken the cancel on itself keeps it so.
                if fiber.vm.release_began {
                    fiber.vm.release_began = false;
                    fiber.strikes = 0;
                }
                // A cancelled thread that makes no operation is ended at its
                // second preemption point after the cancel, unless it asked:
                // at least a slice's grace to stop of its own accord. A
                // release it runs is given longer, and only it is ended.
                if fiber.ctl.cancelled() && !fiber.seen && fiber.task != 0 {
                    fiber.strikes += 1;
                    let grace = if fiber.ctl.held_off() {
                        RELEASE_GRACE
                    } else {
                        GRACE
                    };
                    if fiber.strikes >= grace {
                        let msg = meadow_rt::thread::CANCELLED.into();
                        return self.settle(scope, fiber, Stop::Failed(Error { msg }));
                    }
                }
                self.requeue(fiber);
                None
            }
            Stop::OutOfFuel => {
                sh.finish(Err(Error {
                    msg: format!("ran for {} instructions without finishing", sh.fuel),
                }));
                None
            }
            // The thread's own code is over -- or a release it runs on the
            // way out is: run the next, or end it.
            Stop::Halted(v) => {
                if fiber.ending.is_none() {
                    let out = if fiber.task == 0 {
                        let answer = (!matches!(v, crate::value::Value::Obj(_))).then_some(v);
                        Ok(Answer::Main {
                            shown: fiber.vm.show(v),
                            answer,
                        })
                    } else {
                        // Exported with the thread's own heap, which goes away with it.
                        fiber
                            .vm
                            .heap
                            .export(v)
                            .map(Answer::Parcel)
                            .map_err(|why| Error {
                                msg: meadow_rt::thread::unsendable(why.describe()),
                            })
                    };
                    Self::ended(&mut fiber, out);
                }
                self.wind_down(fiber)
            }
            Stop::Failed(e) => {
                Self::ended(&mut fiber, Err(e));
                self.wind_down(fiber)
            }
            Stop::Requested(request) if request.notices_cancel() && fiber.ctl.stops() => {
                fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                Some(fiber)
            }
            Stop::Requested(request) => match request {
                Request::Cancel { task } => {
                    let Some(slot) = sh.task(task) else {
                        fiber.wake = Wake::Fail(format!("cancel: there is no thread {task}"));
                        return Some(fiber);
                    };
                    let ctl = {
                        let t = lock(&slot);
                        t.outcome.is_none().then(|| t.ctl.clone())
                    };
                    // Finished, or asked already: nothing to do.
                    // Held off -- running a release -- it is not woken: it
                    // stops at its first operation once it is not.
                    if let Some(ctl) = ctl
                        .filter(|c| !c.cancelled.swap(true, Ordering::SeqCst))
                        .filter(|c| !c.held_off())
                    {
                        let at = std::mem::take(&mut *lock(&ctl.parked));
                        let sleeping = matches!(at, Parked::Sleep(_));
                        if let Some(mut w) = self.unpark(task, at) {
                            w.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                            self.schedule_next(w);
                            // Taken from the timer, which now finds it gone:
                            // counted off here, once it is active again.
                            if sleeping {
                                sh.unpend();
                            }
                        }
                    }
                    Some(fiber)
                }
                Request::Cancelled { dst } => {
                    let cancelled = fiber.ctl.cancelled();
                    fiber.seen |= cancelled;
                    fiber.wake = Wake::Set(dst, crate::value::Value::Bool(cancelled));
                    Some(fiber)
                }
                Request::Block { job, dst } => {
                    let slot: WaitSlot<'p> = Arc::new(Mutex::new(Some((fiber, dst))));
                    let cancelled = {
                        let held = lock(&slot);
                        let (f, _) = held.as_ref().expect("just put there");
                        f.ctl.park(Parked::Io(Arc::downgrade(&slot)))
                    };
                    if cancelled {
                        // A canceller whose flag came between the place and
                        // the look has taken it out, and counts it active as
                        // it wakes it to fail: this worker only counts it
                        // out. The canceller is running, so that never takes
                        // the count to zero.
                        let Some((mut fiber, _)) = lock(&slot).take() else {
                            sh.release();
                            return None;
                        };
                        fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                        return Some(fiber);
                    }
                    // Counted as pending before the thread is counted out --
                    // see [`Live`].
                    sh.live.pend();
                    let more = {
                        let mut io = lock(&sh.io);
                        io.calls.push_back((slot, job.0));
                        io.calls.len() > io.idle
                    };
                    if more {
                        // Every I/O thread is busy waiting on a call of its own.
                        scope.spawn(move || io_thread(sh));
                    } else {
                        sh.io_ready.notify_one();
                    }
                    sh.release();
                    None
                }
                Request::Sleep { until, dst } => {
                    // Pending before it is filed where a canceller can take it
                    // out, since whoever takes it out counts it off.
                    sh.live.pend();
                    let slot: WaitSlot<'p> = Arc::new(Mutex::new(Some((fiber, dst))));
                    let cancelled = {
                        let held = lock(&slot);
                        let (f, _) = held.as_ref().expect("just put there");
                        f.ctl.park(Parked::Sleep(Arc::downgrade(&slot)))
                    };
                    if cancelled {
                        // Taken out already, as a call is above -- and the
                        // canceller, finding it asleep, has counted the sleep
                        // over too.
                        let Some((mut fiber, _)) = lock(&slot).take() else {
                            sh.release();
                            return None;
                        };
                        sh.unpend();
                        fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                        return Some(fiber);
                    }
                    {
                        let mut timers = lock(&sh.timers);
                        let seq = timers.next;
                        timers.next += 1;
                        timers.due.push(Due { until, seq, slot });
                        sh.timer_ready.notify_one();
                    }
                    if !sh.timing.swap(true, Ordering::SeqCst) {
                        scope.spawn(move || timer_thread(sh));
                    }
                    sh.release();
                    None
                }
                Request::Spawn { body, answer, dst } => {
                    let mut child = Fiber::new(
                        Vm::with_heap(sh.program, Heap::with_capacity(THREAD_INITIAL)),
                        0,
                        Wake::Start(body, answer),
                    );
                    child.vm.scheduled = true;
                    child.vm.use_native(sh.native);
                    child.vm.world = Some(sh.world.clone());
                    capture(&mut child.vm, &sh.sink);
                    if let Some(s) = sh.sampling {
                        child.vm.profile = Some(Box::new(match (&sh.ticker, s.every) {
                            (Some(t), _) => t.profile(s.depth),
                            (None, every) => {
                                crate::profile::Profile::new(every.unwrap_or(1), s.depth)
                            }
                        }));
                    }
                    let id = {
                        let mut tasks = sh.tasks.write().unwrap_or_else(|p| p.into_inner());
                        tasks.push(Arc::new(Mutex::new(Task {
                            ctl: child.ctl.clone(),
                            ..Task::default()
                        })));
                        (tasks.len() - 1) as u32
                    };
                    child.task = id;
                    self.start_workers(scope);
                    self.schedule(child);
                    fiber.wake = Wake::Handle(dst, Kind::Task, id);
                    Some(fiber)
                }
                Request::Await { task, dst } => {
                    let Some(slot) = sh.task(task) else {
                        fiber.wake = Wake::Fail(format!("await: there is no thread {task}"));
                        return Some(fiber);
                    };
                    let mut t = lock(&slot);
                    // Looked at again under the lock: see `Request::Receive`.
                    if fiber.ctl.stops() {
                        fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                        return Some(fiber);
                    }
                    match &t.outcome {
                        Some(Ok(p)) => {
                            fiber.wake = Wake::Deliver(dst, p.clone());
                            Some(fiber)
                        }
                        Some(Err(msg)) => {
                            fiber.wake = Wake::Fail(msg.clone());
                            Some(fiber)
                        }
                        None if fiber.ctl.park(Parked::Await(task)) => {
                            fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                            Some(fiber)
                        }
                        None => {
                            t.waiters.push((fiber, dst));
                            sh.release();
                            None
                        }
                    }
                }
                Request::Yield => {
                    self.requeue(fiber);
                    None
                }
                Request::NewChannel { dst } => {
                    let id = {
                        let mut channels = sh.channels.write().unwrap_or_else(|p| p.into_inner());
                        channels.push(Arc::new(Mutex::new(Channel::default())));
                        (channels.len() - 1) as u32
                    };
                    fiber.wake = Wake::Handle(dst, Kind::Channel, id);
                    Some(fiber)
                }
                Request::Send { channel, message } => {
                    let Some(slot) = sh.channel(channel) else {
                        fiber.wake = Wake::Fail(format!("send: there is no channel {channel}"));
                        return Some(fiber);
                    };
                    let receiver = {
                        let mut ch = lock(&slot);
                        match ch.receivers.pop_front() {
                            Some(r) => Some((r, message)),
                            None => {
                                ch.messages.push_back(message);
                                None
                            }
                        }
                    };
                    if let Some(((mut r, dst), message)) = receiver {
                        r.wake = Wake::Deliver(dst, message);
                        self.schedule_next(r);
                    }
                    Some(fiber)
                }
                Request::StmWake { written, dst } => {
                    let mut woken = Vec::new();
                    {
                        let mut waiters = lock(&sh.stm_waiters);
                        for id in written {
                            for slot in waiters.remove(&id).unwrap_or_default() {
                                if let Some(w) = lock(&slot).take() {
                                    sh.world.wait_ends();
                                    woken.push(w);
                                }
                            }
                        }
                    }
                    for (mut w, wdst) in woken {
                        w.wake = Wake::Set(wdst, crate::value::Value::Unit);
                        self.schedule_next(w);
                    }
                    fiber.wake = Wake::Set(dst, crate::value::Value::Bool(true));
                    Some(fiber)
                }
                Request::StmWait { dst } => {
                    let Some(txn) = fiber.vm.txn.take() else {
                        fiber.wake = Wake::Fail(meadow_rt::stm::outside("retry"));
                        return Some(fiber);
                    };
                    // Counted before the check -- see `World::wait_begins`.
                    sh.world.wait_begins();
                    let mut waiters = lock(&sh.stm_waiters);
                    if sh.world.changed(&txn.reads) {
                        drop(waiters);
                        sh.world.wait_ends();
                        fiber.wake = Wake::Set(dst, crate::value::Value::Unit);
                        return Some(fiber);
                    }
                    let slot: WaitSlot<'p> = Arc::new(Mutex::new(Some((fiber, dst))));
                    let cancelled = {
                        let held = lock(&slot);
                        let (f, _) = held.as_ref().expect("just put there");
                        f.ctl.park(Parked::Stm(Arc::downgrade(&slot)))
                    };
                    if cancelled {
                        // Taken back before the lock goes: a canceller takes
                        // a thread out of `retry` under it too, so none can
                        // have, and none can after.
                        let (mut fiber, _) = lock(&slot).take().expect("not filed yet");
                        drop(waiters);
                        sh.world.wait_ends();
                        fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                        return Some(fiber);
                    }
                    for (id, _) in &txn.reads {
                        let list = waiters.entry(*id).or_default();
                        list.retain(|w| lock(w).is_some());
                        list.push(slot.clone());
                    }
                    // Counted out while still holding the lock a commit needs
                    // to wake it -- see `Shared::release`.
                    sh.release();
                    None
                }
                Request::Receive { channel, dst } => {
                    let Some(slot) = sh.channel(channel) else {
                        fiber.wake = Wake::Fail(format!("receive: there is no channel {channel}"));
                        return Some(fiber);
                    };
                    let mut ch = lock(&slot);
                    // The look before the request was made without this lock,
                    // so a cancel, and then the send of the message here, can
                    // both have come since: taking it would be receiving after
                    // the cancel. A cancel made before that send is seen here.
                    if fiber.ctl.stops() {
                        fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                        return Some(fiber);
                    }
                    match ch.messages.pop_front() {
                        Some(message) => {
                            fiber.wake = Wake::Deliver(dst, message);
                            Some(fiber)
                        }
                        None if fiber.ctl.park(Parked::Receive(channel)) => {
                            fiber.wake = Wake::Fail(meadow_rt::thread::CANCELLED.into());
                            Some(fiber)
                        }
                        None => {
                            ch.receivers.push_back((fiber, dst));
                            sh.release();
                            None
                        }
                    }
                }
            },
        }
    }

    /// Take thread `task` out of where it waits, `at`, if it is still there.
    fn unpark(&self, task: u32, at: Parked<'p>) -> Option<Box<Fiber<'p>>> {
        let sh = self.shared;
        match at {
            Parked::Nowhere => None,
            Parked::Await(on) => {
                let slot = sh.task(on)?;
                let mut t = lock(&slot);
                let i = t.waiters.iter().position(|(f, _)| f.task == task)?;
                Some(t.waiters.remove(i).0)
            }
            Parked::Receive(on) => {
                let slot = sh.channel(on)?;
                let mut ch = lock(&slot);
                let i = ch.receivers.iter().position(|(f, _)| f.task == task)?;
                ch.receivers.remove(i).map(|(f, _)| f)
            }
            Parked::Stm(slot) => {
                // Under the lock a commit wakes waiters with, as `StmWake`
                // takes them; the empty slot it leaves is dropped from the
                // lists the next time one is filed.
                let _waiters = lock(&sh.stm_waiters);
                let slot = slot.upgrade()?;
                let (f, _) = lock(&slot).take()?;
                sh.world.wait_ends();
                Some(f)
            }
            // The call is still made, or being made, on its I/O thread, and
            // still counted as pending until it is; what it answers is dropped.
            Parked::Io(slot) => {
                let slot = slot.upgrade()?;
                let (f, _) = lock(&slot).take()?;
                Some(f)
            }
            // Left on the timer, which wakes nobody when it comes due.
            Parked::Sleep(slot) => {
                let slot = slot.upgrade()?;
                let (f, _) = lock(&slot).take()?;
                Some(f)
            }
        }
    }

    /// The thread's own code ended with `out` -- or a release it ran on the
    /// way out did. It answers how its own code ended, unless a release
    /// failed where it had succeeded: the first failure, then.
    fn ended(fiber: &mut Fiber<'p>, out: Result<Answer, Error>) {
        match (&fiber.ending, out) {
            (None, out) => {
                // On its way out: a cancel is held off for good.
                fiber.ctl.held_off.fetch_add(1, Ordering::SeqCst);
                fiber.ending = Some(out);
            }
            (Some(Ok(_)), Err(e)) => fiber.ending = Some(Err(e)),
            _ => {}
        }
    }

    /// Run the newest release left on the thread's stack, handing the thread
    /// back to run it; or, with none left, end the thread with what it
    /// answers. See `docs/CANCELLATION.md`.
    fn wind_down(&mut self, mut fiber: Box<Fiber<'p>>) -> Option<Box<Fiber<'p>>> {
        let sh = self.shared;
        while let Some((_, f)) = fiber.vm.exits.pop() {
            fiber.strikes = 0;
            fiber.seen = false;
            fiber.wake = Wake::Go;
            match fiber.vm.start_release(f) {
                Ok(()) => return Some(fiber),
                Err(e) => Self::ended(&mut fiber, Err(e)),
            }
        }
        Self::collect(sh, &mut fiber);
        // What it answered has been handed on as it was exported; the sockets
        // it still holds go with it.
        meadow_rt::net::close_owned(fiber.vm.owner);
        let out = fiber.ending.take().expect("the thread has ended");
        if fiber.task == 0 {
            let mut stats = lock(&sh.stats);
            stats.add(&fiber.vm.heap);
            let result = match out {
                Ok(Answer::Main { shown, answer }) => {
                    if let Some(v) = answer {
                        *lock(&sh.answer) = Some(v);
                    }
                    stats.heap_slots = fiber.vm.heap.capacity();
                    stats.region_slots = fiber.vm.heap.region_slots();
                    stats.old_slots = fiber.vm.heap.old_slots();
                    stats.old_live = fiber.vm.heap.old_live();
                    Ok(shown)
                }
                Ok(Answer::Parcel(_)) => unreachable!("main answers as main"),
                Err(e) => Err(e),
            };
            drop(stats);
            sh.finish(result);
        } else {
            lock(&sh.stats).add(&fiber.vm.heap);
            let outcome = match out {
                Ok(Answer::Parcel(p)) => Ok(p),
                Ok(Answer::Main { .. }) => unreachable!("a thread answers as a thread"),
                Err(e) => Err(e.msg),
            };
            self.complete(fiber.task, outcome);
            sh.release();
        }
        None
    }

    /// Record a spawned thread's result, and put whoever awaits it on this
    /// worker's queue.
    fn complete(&mut self, task: u32, outcome: Result<Parcel, String>) {
        let Some(slot) = self.shared.task(task) else {
            return;
        };
        let waiters = {
            let mut t = lock(&slot);
            t.outcome = Some(outcome.clone());
            std::mem::take(&mut t.waiters)
        };
        for (mut w, dst) in waiters {
            w.wake = match &outcome {
                Ok(p) => Wake::Deliver(dst, p.clone()),
                Err(msg) => Wake::Fail(msg.clone()),
            };
            self.schedule_next(w);
        }
    }
}

/// Make the calls into the world that threads wait on, one at a time, each
/// thread's answer handed back to the workers to run it again; until the run
/// ends. One is started whenever a call finds none of them waiting for one,
/// so a thread never waits for another's call.
fn io_thread(sh: &Shared) {
    let _waits = JoinWaits::new(&sh.waits);
    loop {
        let (slot, work) = {
            let mut io = lock(&sh.io);
            loop {
                if sh.done.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(call) = io.calls.pop_front() {
                    break call;
                }
                io.idle += 1;
                io = sh.io_ready.wait(io).unwrap_or_else(|p| p.into_inner());
                io.idle -= 1;
            }
        };
        // A thread cancelled before its call was made: not made at all; and
        // one cancelled while it was being made does not get what it answered.
        let built = if lock(&slot).is_some() {
            Some(work())
        } else {
            None
        };
        let fiber = built.and_then(|b| {
            let (mut f, dst) = lock(&slot).take()?;
            f.wake = Wake::Built(dst, b);
            Some(f)
        });
        if let Some(fiber) = fiber {
            sh.live.activate();
            lock(&sh.global).push_back(fiber);
        }
        // With no thread to hand back, this call may be the last thing
        // anyone was waiting on: its thread was cancelled out of it, and every
        // other thread may be waiting by now.
        sh.unpend();
        sh.nudge();
    }
}

/// Wake each sleeping thread when its time comes, handing it back to the
/// workers on the shared queue; until the run ends. One for the run, started
/// by the first `Time.sleep`.
fn timer_thread(sh: &Shared) {
    let mut timers = lock(&sh.timers);
    loop {
        if sh.done.load(Ordering::SeqCst) {
            return;
        }
        let now = std::time::Instant::now();
        let until = match timers.due.peek() {
            None => None,
            Some(d) if d.until > now => Some(d.until - now),
            Some(_) => {
                let due = timers.due.pop().expect("just peeked");
                // A thread cancelled in its sleep has been taken out already,
                // and counted off by whoever took it.
                if let Some((mut f, dst)) = lock(&due.slot).take() {
                    f.wake = Wake::Set(dst, crate::value::Value::Unit);
                    // Active again before it stops counting as pending -- see
                    // [`Live`] -- so this is never the last: no deadlock to
                    // look for, which `Shared::finish` could not do here, as
                    // it takes the timer's lock.
                    sh.live.activate();
                    lock(&sh.global).push_back(f);
                    let last = sh.live.unpend();
                    debug_assert!(!last, "a woken sleeper not counted");
                    sh.nudge();
                }
                continue;
            }
        };
        timers = match until {
            None => sh
                .timer_ready
                .wait(timers)
                .unwrap_or_else(|p| p.into_inner()),
            Some(d) => {
                sh.timer_ready
                    .wait_timeout(timers, d)
                    .unwrap_or_else(|p| p.into_inner())
                    .0
            }
        };
    }
}

/// Deliver what the thread was woken with, then run it for a slice.
fn run_slice(sh: &Shared, fiber: &mut Fiber) -> Stop {
    let vm = &mut fiber.vm;
    match std::mem::replace(&mut fiber.wake, Wake::Go) {
        Wake::Go => {}
        Wake::Entry(pc) => vm.start(pc),
        Wake::Call(pc, args) => vm.start_with(pc, &args),
        Wake::Start(body, answer) => {
            if let Err(e) = vm.start_call(&body, answer) {
                return Stop::Failed(e);
            }
        }
        Wake::Deliver(dst, parcel) => vm.deliver_parcel(dst, &parcel),
        Wake::Handle(dst, kind, id) => vm.deliver_handle(dst, kind, id),
        Wake::Set(dst, v) => vm.set(dst, v),
        Wake::Built(dst, b) => {
            let v = vm.build(b);
            vm.set(dst, v);
        }
        Wake::Fail(msg) => return Stop::Failed(Error { msg }),
    }
    for n in 0..SLICE {
        match vm.advance() {
            Err(e) => return Stop::Failed(e),
            Ok(Some(v)) => return Stop::Halted(v),
            Ok(None) => {
                if let Some(r) = vm.request.take() {
                    sh.steps.fetch_add(n + 1, Ordering::Relaxed);
                    return Stop::Requested(r);
                }
            }
        }
    }
    if sh.steps.fetch_add(SLICE, Ordering::Relaxed) + SLICE > sh.fuel {
        return Stop::OutOfFuel;
    }
    Stop::Preempted
}

#[cfg(test)]
mod tests {
    use super::Live;

    #[test]
    fn the_last_thread_out_sees_a_call_under_way() {
        // `main` makes a call and waits on it: not a deadlock.
        let live = Live::main();
        live.pend();
        assert!(!live.release(), "a call is under way");
        // The call ends, its thread counted active first.
        live.activate();
        assert!(!live.unpend(), "its thread runs");
        // And then waits on something nobody will send.
        assert!(live.release(), "nothing is left");
    }

    #[test]
    fn a_call_whose_thread_went_is_the_last_thing_out() {
        // A thread waits on a call, a cancel takes it out to fail, and it
        // ends; `main` waits on a channel. Only the call is left.
        let live = Live::main();
        live.activate();
        live.pend();
        assert!(!live.release(), "the thread waits on its call");
        live.activate();
        assert!(!live.release(), "the cancelled thread ends");
        assert!(!live.release(), "main waits while the call is made");
        assert!(live.unpend(), "the call ends, and nothing is left");
    }

    #[test]
    fn many_calls_are_counted_apart_from_threads() {
        let live = Live::main();
        for _ in 0..3 {
            live.pend();
        }
        assert!(!live.release());
        assert!(!live.unpend());
        assert!(!live.unpend());
        assert!(live.unpend(), "the third call was the last");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a call counted over twice")]
    fn a_call_is_not_counted_over_twice() {
        let live = Live::main();
        let _ = live.unpend();
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a thread counted out twice")]
    fn a_thread_is_not_counted_out_twice() {
        let live = Live::main();
        live.pend();
        let _ = live.release();
        let _ = live.release();
    }
}
