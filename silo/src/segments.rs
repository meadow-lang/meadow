//! **Stack segments**: how an effect handler that captures its continuation
//! works on the native stack. See `docs/SILO.md`, "Effects: stack segments".
//!
//! Effects arrive as evidence passing, and a general clause is four
//! primitives: `Enter` where a `handle` begins, `Detach` where an operation
//! takes the continuation up to its handler, `Reattach` where a resumption
//! puts it back, and the one-shot flag. The emitted code hands each of the
//! first three the code that follows it, packed as a closure of one argument,
//! and returns natively with whatever the runtime answers:
//!
//! - [`meadow_enter`] runs its code on a **new segment** -- a coroutine with a
//!   stack of its own -- and answers what that code finally returns natively.
//! - [`meadow_detach`], called on the body's segment, **suspends** it and runs
//!   its code (building the resumption, calling the clause) on the handler's.
//!   A handler further out than the innermost segment suspends every segment
//!   in between: they are all part of what the continuation is.
//! - [`meadow_reattach`] resumes the suspended segments and runs its code on
//!   the innermost -- where invoking the operation's continuation, which
//!   returns natively, returns into the frames the segment kept.
//!
//! The switching is `corosensei`'s: guard pages, and on Windows the thread
//! information block kept in step, so stack probes work on a segment as on a
//! thread's own stack.
//!
//! A continuation never resumed is discarded when its stack object is
//! erased, without unwinding. What its frames were holding across calls is
//! given up all the same, from the shadow chains its segments stopped with
//! (`crate::shadow`); and its segments' stacks are given back, the ones nested
//! inside it too: an operation that passes an inner handler on its way out
//! suspends the inner segment from a `drive` frame on the outer one's stack,
//! and that frame is never unwound, so the inner segment is kept in the
//! context ([`Suspended::nested`]) rather than in the frame.

use crate::heap::{self, Word};
use crate::value::Val;
use corosensei::stack::DefaultStack;
use corosensei::{Coroutine, CoroutineResult, Yielder};
use meadow_rt::Prim;
use meadow_rt::desc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What a segment says when it suspends: an operation wants the continuation
/// up to the handler whose target is `target`, and `then` is what runs on
/// that handler's segment, given the continuation.
pub(crate) enum Up {
    Detach {
        target: Word,
        then: Word,
    },
    /// A thread waits (`crate::sched`): every segment of it suspends, out to
    /// the scheduler.
    Park,
}

/// What a segment is given when it runs.
pub(crate) enum Down {
    Start,
    /// Resumed: run this, of one argument, there.
    Resume(Word),
    /// A waiting thread woken: what it was woken with is in its context.
    Wake,
}

pub(crate) type Segment = Coroutine<Down, Up, Word, DefaultStack>;

/// A segment, to be handed between OS threads with the thread it belongs to.
pub(crate) struct SendSegment(pub Segment);

/// A segment that is not running, and the head of its shadow chain where it
/// stopped -- what its frames hold (see `crate::shadow`) -- and where its stack
/// begins and where it stopped, which a trace scans (`crate::trace`).
pub(crate) struct Parked {
    pub segment: SendSegment,
    pub shadow: Word,
    pub level: crate::trace::Level,
}

/// A continuation's segments: the one suspended for `handler`, and those
/// suspended inside it for the same operation, innermost first -- what the
/// `drive` frames on its stack will take back, in turn, when it resumes.
pub(crate) struct Suspended {
    pub top: Parked,
    pub handler: u32,
    pub nested: Vec<Parked>,
}

/// Segments `handle` has made that have neither finished nor been discarded:
/// what the leak check reports.
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// How many segments are live: see [`LIVE`].
pub fn live() -> usize {
    LIVE.load(Ordering::Relaxed)
}

// Safety: everything on a segment's stack is the emitted code's frames and
// this runtime's, which keep nothing tied to an OS thread across a switch --
// what they keep per thread is in `crate::ctx`, read afresh after every one.
unsafe impl Send for SendSegment {}

fn cx() -> &'static mut crate::ctx::Ctx {
    // Safety: the running thread's context, used by this OS thread alone
    // while the thread runs; callers borrow one field at a time.
    unsafe { &mut *crate::ctx::get() }
}

unsafe extern "C" {
    /// Method 0 of the closure `obj`, with `arg`: defined by the emitted
    /// module, since the methods are in its calling convention.
    fn meadow_invoke1(obj: Word, arg: Word) -> Word;
}

fn run(closure: Word, arg: Word) -> Word {
    // Safety: a closure the emitted code packed, whose method takes one
    // argument; the call owns both.
    unsafe { meadow_invoke1(closure, arg) }
}

/// Suspend the segment running now, through `y`, saying `up`; answer what it
/// is resumed with -- perhaps on another OS thread.
pub(crate) fn suspend(y: *const Yielder<Down, Up>, up: Up) -> Down {
    cx().running.pop();
    let level = cx().levels.pop().unwrap_or_default();
    // Where this stack stops, for the frame it suspends to to keep with it:
    // what a trace scans of it while it waits.
    let down = crate::trace::stopped(|sp| {
        cx().stopped = Some(crate::trace::Level {
            stopped: sp,
            ..level
        });
        // Safety: the yielder of the innermost segment running, which is this
        // one.
        unsafe { &*y }.suspend(up)
    });
    cx().running.push(y as *const ());
    cx().levels.push(level);
    down
}

/// Where the segment that has just suspended stopped: see [`suspend`].
fn stopped_level() -> crate::trace::Level {
    cx().stopped.take().unwrap_or_default()
}

/// Resume `segment` with `down`, having said where the stack this runs on
/// stops while it waits for it.
pub(crate) fn resume(segment: &mut Segment, down: Down) -> CoroutineResult<Up, Word> {
    crate::trace::stopped(|sp| {
        let c = cx();
        match c.levels.last_mut() {
            Some(l) => l.stopped = sp,
            None => {
                if let Some(o) = &mut c.os_level {
                    o.stopped = sp;
                }
            }
        }
        segment.resume(down)
    })
}

pub(crate) fn innermost() -> Option<*const Yielder<Down, Up>> {
    cx().running.last().map(|y| *y as *const Yielder<Down, Up>)
}

pub(crate) fn escaped() -> ! {
    crate::fail(
        "an effect was performed after its handler had finished: the function \
         performing it escaped the `handle` that answers it",
    )
}

/// How many finished segments' stacks a thread keeps to use again.
const POOL: usize = 4;

/// A stack for a segment: one kept from a segment that has finished, or a
/// new one -- reserved, and committed as it is touched. As large as the
/// stack of the thread it is on (`Ctx::segment`): the body of a `handle`
/// around `main`'s work recursed a quarter as deep as the same work
/// unhandled, when every segment was a green thread's 256 MiB.
pub(crate) fn take_stack() -> DefaultStack {
    if let Some(s) = cx().stacks.pop() {
        return s;
    }
    DefaultStack::new(cx().segment)
        .unwrap_or_else(|e| crate::fail(&format!("could not make a stack segment: {e}")))
}

/// Keep `stack` for the next segment, if there is room.
fn give_stack(stack: DefaultStack) {
    let pool = &mut cx().stacks;
    if pool.len() < POOL {
        pool.push(stack);
    }
}

/// `handle`: run `body` -- the code after `Enter`, of one argument -- on a
/// segment of its own, for the handler whose target is the `Ref` `target`.
#[unsafe(no_mangle)]
pub extern "C" fn meadow_enter(target: Word, body: Word) -> Word {
    let handler = {
        let c = cx();
        let h = c.next_handler;
        c.next_handler += 1;
        h
    };
    set_meta(target, handler);
    // Where the value of the whole `handle` goes -- the continuation the
    // lowering puts in the target -- is taken out, and `0` left in its place:
    // "return natively". So when that value is produced, whichever stack it is
    // produced on returns, this segment ends, and its stack goes back. Without
    // this the segment would run the rest of the program, since in AxCut the
    // code after a `handle` is the continuation the code inside it is given,
    // and handlers in a loop would nest one stack deep for each turn.
    let after = outer(target);
    // This frame holds `after` while the body runs, and a discarded
    // continuation this frame is part of would never give it up: so it is on
    // the chain of the segment this runs on, like a frame's captures.
    let record: [i64; 4] = [crate::shadow::head() as i64, 1, after as i64, desc::REF];
    crate::shadow::set(record.as_ptr() as Word);
    LIVE.fetch_add(1, Ordering::Relaxed);
    let stack = take_stack();
    let base = corosensei::stack::Stack::base(&stack).get();
    let segment = Coroutine::with_stack(stack, move |y: &Yielder<Down, Up>, _: Down| {
        cx().running.push(y as *const _ as *const ());
        cx().levels.push(crate::trace::Level {
            base,
            ..Default::default()
        });
        let v = run(body, 0);
        cx().levels.pop();
        cx().running.pop();
        v
    });
    let v = drive(segment, Down::Start, handler, Vec::new(), 0);
    crate::shadow::set(record[0] as Word);
    // The handle is done: carry on where its value was to go, on this stack.
    match after {
        0 => v,
        k => run(k, v),
    }
}

/// Take the continuation the `handle`'s value is to go to out of `target`,
/// leaving a native return in its place. Answers `0` when there is none to
/// take, which is itself a native return.
fn outer(target: Word) -> Word {
    if !heap::is_block(target) || heap::kind(target) != heap::CELL || heap::len(target) == 0 {
        return 0;
    }
    let k = heap::field(target, 0);
    crate::trace::log(k);
    heap::set_field(target, 0, 0, desc::REF);
    k
}

/// Run `segment`, for `handler`, until it finishes -- answering what it
/// returns -- or suspends for this handler, when `then` runs here with the
/// continuation. Suspending for a handler further out, or to wait, suspends
/// the segment this runs on too, and resumes this one when that is resumed.
///
/// While that lasts, `segment` is parked in the context rather than kept in
/// this frame: if the continuation is discarded, this frame is never unwound,
/// and what it held would never be given back. Every segment parked during
/// one resume, and still parked when it suspends for this handler, is inside
/// the continuation, so it goes with it (`nested`), and back to the parked
/// ones when the continuation resumes. Resuming goes from the outside in, and
/// each frame takes the last parked, so they come back in the order they went.
///
/// Each segment has a shadow chain of its own (`crate::shadow`): `shadow` is
/// `segment`'s, put in place while it runs and taken back whenever it stops,
/// and this frame's own segment's in place the rest of the time.
fn drive(
    mut segment: Segment,
    mut down: Down,
    handler: u32,
    mut nested: Vec<Parked>,
    mut shadow: Word,
) -> Word {
    let here = crate::shadow::head();
    // Where this frame's part of the parked segments begins: those above it
    // were parked by the frames inside `segment`, and go into a continuation
    // taken here. It is counted from the top, not kept as a place, wherever
    // this frame is itself suspended and resumed -- the frames inside take
    // theirs back only once they run again, after this one has, and a
    // continuation may be resumed with more or fewer parked beneath it. Read
    // afresh after each resume instead, it counted segments the frames inside
    // were still to take back as beneath this one: a thread made to give way
    // under two handlers, and then performing the outer one's operation, cut
    // the list past its end.
    let mut mark = cx().parked.len();
    cx().parked.append(&mut nested);
    loop {
        crate::shadow::set(shadow);
        let result = resume(&mut segment, down);
        shadow = crate::shadow::head();
        crate::shadow::set(here);
        match result {
            CoroutineResult::Return(v) => {
                LIVE.fetch_sub(1, Ordering::Relaxed);
                give_stack(segment.into_stack());
                return v;
            }
            CoroutineResult::Yield(Up::Detach { target, then }) => {
                if meta_of(target) == handler {
                    let nested = cx().parked.split_off(mark);
                    let level = stopped_level();
                    let id = {
                        let s = &mut cx().suspended;
                        s.push(Some(Suspended {
                            top: Parked {
                                segment: SendSegment(segment),
                                shadow,
                                level,
                            },
                            handler,
                            nested,
                        }));
                        s.len() - 1
                    };
                    let k =
                        heap::build(heap::STACK, id as u32, &[u64::from(handler)], &[desc::INT]);
                    let outer = set_tail(Some(Tail {
                        shadow: here,
                        handler,
                    }));
                    let v = run(then, k);
                    set_tail(outer);
                    // The clause's last act was to resume a continuation of
                    // this handler's: it is driven here, as the frame
                    // `meadow_reattach` would have made would drive it. An
                    // answer of raw bits may be the same word, but then there
                    // is no continuation waiting.
                    let Some((
                        Suspended {
                            top:
                                Parked {
                                    segment: SendSegment(s),
                                    shadow: sh,
                                    ..
                                },
                            nested: mut inside,
                            ..
                        },
                        code,
                    )) = (if v == bounced() {
                        cx().bounce.take()
                    } else {
                        None
                    })
                    else {
                        return v;
                    };
                    segment = s;
                    shadow = sh;
                    mark = cx().parked.len();
                    cx().parked.append(&mut inside);
                    down = Down::Resume(code);
                    continue;
                }
                let Some(y) = innermost() else { escaped() };
                let inside = cx().parked.len() - mark;
                let level = stopped_level();
                cx().parked.push(Parked {
                    segment: SendSegment(segment),
                    shadow,
                    level,
                });
                down = suspend(y, Up::Detach { target, then });
                (segment, shadow) = unpark();
                mark = cx().parked.len() - inside;
            }
            CoroutineResult::Yield(Up::Park) => {
                let Some(y) = innermost() else {
                    crate::fail("a thread waited outside every thread")
                };
                let inside = cx().parked.len() - mark;
                let level = stopped_level();
                cx().parked.push(Parked {
                    segment: SendSegment(segment),
                    shadow,
                    level,
                });
                down = suspend(y, Up::Park);
                (segment, shadow) = unpark();
                mark = cx().parked.len() - inside;
            }
        }
    }
}

/// The segment this `drive` frame parked, now that the one it runs on has
/// been resumed: the last parked. Resuming goes from the outside in, so the
/// segments around this one have been taken back and those inside it not yet.
fn unpark() -> (Segment, Word) {
    match cx().parked.pop() {
        Some(Parked {
            segment: SendSegment(s),
            shadow,
            ..
        }) => (s, shadow),
        None => crate::fail("a segment resumed without the segment it was driving"),
    }
}

/// An operation: suspend the segments up to the handler whose target is
/// `target`, and run `then` on that handler's with the continuation. Answers,
/// once resumed, what the resumption's code returns.
#[unsafe(no_mangle)]
pub extern "C" fn meadow_detach(target: Word, then: Word) -> Word {
    let Some(y) = innermost() else { escaped() };
    match suspend(y, Up::Detach { target, then }) {
        Down::Resume(code) => run(code, 0),
        Down::Start | Down::Wake => unreachable!("a segment is resumed with code"),
    }
}

/// A resumption: resume the segments the stack object `k` holds, and run
/// `code` there.
#[unsafe(no_mangle)]
pub extern "C" fn meadow_reattach(k: Word, code: Word) -> Word {
    let taken = (heap::is_block(k) && heap::kind(k) == heap::STACK)
        .then(|| {
            let id = heap::meta(k) as usize;
            cx().suspended.get_mut(id).and_then(Option::take)
        })
        .flatten();
    let Some(Suspended {
        top:
            Parked {
                segment: SendSegment(segment),
                shadow,
                ..
            },
        handler,
        nested,
    }) = taken
    else {
        crate::fail("continuation resumed more than once")
    };
    if tail().is_some_and(|t| t.handler == handler && t.shadow == crate::shadow::head()) {
        cx().bounce = Some((
            Suspended {
                top: Parked {
                    segment: SendSegment(segment),
                    shadow,
                    level: Default::default(),
                },
                handler,
                nested,
            },
            code,
        ));
        return bounced();
    }
    drive(segment, Down::Resume(code), handler, nested, shadow)
}

/// Where a handler's `drive` frame is running a clause, on the stack it runs
/// on: that stack's shadow chain as the clause began, and the handler.
///
/// A clause whose last act is to resume -- `op x k -> ... k v` -- is how a
/// handler in a loop goes on, and resuming from inside the clause would put a
/// `drive` frame for each operation on the handler's stack, under the
/// clause's: frames that only hand back what the one above them answers, but
/// that a stack runs out of all the same. So `meadow_reattach`, called where
/// nothing between it and that `drive` frame is still to run, answers
/// [`bounced`] instead, which every frame between hands straight back, and
/// the `drive` frame resumes the continuation itself.
///
/// Nothing is still to run there exactly when the chain is as the clause
/// began, for the same handler. A non-tail call of the emitted code links a
/// record into the chain while it waits -- every one, in a program that can
/// capture a continuation, whether its frame holds anything or not -- and so
/// does `meadow_enter`, the one frame of the runtime's that does anything
/// with what Meadow code answers it. The others hand it straight on: see
/// `crate::shadow`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tail {
    shadow: Word,
    handler: u32,
}

/// The stack running now: the innermost segment's, or the OS thread's own.
fn level() -> Option<&'static mut crate::trace::Level> {
    let c = cx();
    match c.levels.last_mut() {
        Some(l) => Some(l),
        None => c.os_level.as_mut(),
    }
}

fn tail() -> Option<Tail> {
    level().and_then(|l| l.tail)
}

/// Say where the stack running now has a clause running, answering what it
/// said before.
fn set_tail(t: Option<Tail>) -> Option<Tail> {
    match level() {
        Some(l) => std::mem::replace(&mut l.tail, t),
        None => None,
    }
}

/// What a resumption answers when the `drive` frame below is to resume its
/// continuation, which is then in the context: the address of a static,
/// where nothing a program makes is.
fn bounced() -> Word {
    static BOUNCED: u64 = 0;
    std::ptr::addr_of!(BOUNCED) as Word
}

/// The stack object numbered `id` was erased: its segments will never be
/// resumed. Discarded without unwinding.
pub fn discard(id: u32) {
    let seg = cx().suspended.get_mut(id as usize).and_then(Option::take);
    if let Some(Suspended { top, nested, .. }) = seg {
        for Parked {
            segment: SendSegment(mut segment),
            shadow,
            ..
        } in std::iter::once(top).chain(nested)
        {
            // What its frames were holding across calls goes first, while
            // the records saying so are still on its stack: see
            // `crate::shadow`.
            // Safety: the chain this segment stopped with, its stack intact.
            unsafe { crate::shadow::give_up(shadow) };
            // Safety: nothing will resume it, and its frames are not unwound
            // -- the shadow chain was what they held.
            unsafe { segment.force_reset() };
            LIVE.fetch_sub(1, Ordering::Relaxed);
            give_stack(segment.into_stack());
        }
    }
}

/// A segment of a thread that is over, its context going: never resumed, and
/// not unwound -- what its frames held was in the thread's heap, which goes
/// whole -- but its stack is given back.
pub(crate) fn abandon(p: Parked) {
    let mut segment = p.segment.0;
    // Safety: nothing will resume it.
    unsafe { segment.force_reset() };
    LIVE.fetch_sub(1, Ordering::Relaxed);
    drop(segment.into_stack());
}

/// A thread's own segment begins, on a stack whose base is `base`:
/// operations and waits suspend through `y`.
pub(crate) fn enter_thread(y: &Yielder<Down, Up>, base: usize) {
    cx().running.push(y as *const _ as *const ());
    cx().levels.push(crate::trace::Level {
        base,
        ..Default::default()
    });
}

pub(crate) fn leave_thread() {
    cx().levels.pop();
    cx().running.pop();
}

fn set_meta(v: Word, m: u32) {
    if heap::is_block(v) {
        heap::set_word(
            v,
            1,
            (heap::word(v, 1) & 0xFFFF_FFFF) | (u64::from(m) << 32),
        );
    }
}

fn meta_of(v: Word) -> u32 {
    if heap::is_block(v) { heap::meta(v) } else { 0 }
}

/// `Enter`, `Detach` and `Reattach` through the generic entry: the emitted
/// code calls the functions above instead, handing them what follows.
pub fn prim(p: Prim, _args: &[Val]) -> Word {
    crate::fail(&format!(
        "{p:?} reached the runtime without the code that follows it"
    ))
}
