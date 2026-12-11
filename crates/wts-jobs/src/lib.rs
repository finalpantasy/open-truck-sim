//! Work-stealing job system with three priority classes.
//!
//! One worker thread per core (minus one for the main thread). Each worker
//! owns one queue per class (a ring buffer behind a lock): jobs it spawns go to its own queue
//! (LIFO, cache warm). Jobs from other threads go to one global FIFO queue per
//! class. An idle worker takes from its own deque, then the global queue, then
//! steals from the other workers. The main thread never runs queued jobs: it spawns
//! them and waits on a [`Counter`] or a [`Handle`] (in a `par_for` it does take
//! chunks of its own loop, like every caller). A worker that waits
//! instead runs other jobs until the wait is over, so nested waits never
//! deadlock.
//!
//! # Priority policy
//!
//! - A worker always looks for [`Priority::FrameCritical`] work first, in its
//!   own deque, the global queue and every other worker's deque, before it
//!   takes anything else. A frame-critical job therefore never sits behind a
//!   streaming or background job in any queue. Jobs are not preempted: when
//!   every worker is busy, a frame-critical job starts when the first worker
//!   ends its current job.
//! - Between the two lower classes, streaming goes first, except that every
//!   16th lower-class job a worker takes is a background job when one is
//!   queued. Background work gets at least 1/16 of the time left over by
//!   frame work.
//! - Frame work is expected to end every frame. If it does not, a worker that
//!   has run 1024 frame-critical jobs in a row without once finding its
//!   queues empty takes one lower-class job, so lower classes cannot starve
//!   forever even under a frame-work overload.
//!
//! # Dependencies
//!
//! [`Jobs::prepare`] makes a job that is not queued yet. [`Pending::after`]
//! makes it wait for other prepared jobs; [`Pending::hold`] gives a token that
//! holds it back until an outside event (a read, a GPU fence) releases it. A
//! job is queued when its counter of unfinished dependencies reaches zero.
//! Nothing blocks.
//!
//! # Allocation
//!
//! Job closures live in pooled nodes (see [`pool`]); the global queues keep
//! their capacity. In steady state [`Jobs::spawn_at`],
//! [`Jobs::spawn_counted`], [`Jobs::prepare`] and [`Jobs::par_for`] do not
//! call the global allocator. [`Jobs::spawn`] (one `Arc` for the result) and
//! [`Jobs::map`] (the output `Vec`) do.
//!
//! [`Jobs::parallel_for`], [`Jobs::par_for`] and [`Jobs::map`] borrow from the
//! caller's stack: they always wait for every job they spawned before
//! returning, also when a job panics (the panic is then re-raised on the
//! caller).

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wts_trace::tracy_client;

pub mod desktop;
pub mod io;
pub mod pool;
mod sys;

use pool::{JobNode, JobRef};
pub use sys::{pin_current_thread, process_cpu_seconds};

/// The class a job is queued in. See the crate docs for the policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Priority {
    /// Work the current frame waits for.
    FrameCritical = 0,
    /// Loading and building content that should appear soon.
    Streaming = 1,
    /// Everything that can wait.
    Background = 2,
}

const CLASSES: usize = 3;
/// Every this many lower-class picks, a worker prefers background.
const BACKGROUND_TURN: u32 = 16;
/// Frame-critical jobs in a row before a worker takes one lower-class job.
const FRAME_BURST: u32 = 1024;
/// Most jobs a worker moves from a global queue to its deque in one visit.
const BATCH: usize = 8;
/// Most idle workers that spin looking for work instead of sleeping.
const MAX_SEARCHERS: usize = 1;
/// How long the searching worker stays awake past its normal spin while
/// async reads are in flight (see `io_pending`).
const IO_SPIN: Duration = Duration::from_micros(400);
/// How often a sleeping worker looks at the queues unasked. A push always wakes a
/// sleeper, so this is only a safety net; at 20 ms it cost 31 idle workers about
/// 7% of a core in wake-ups (`frame_bench`, docs/threads.md).
const IDLE_CHECK: Duration = Duration::from_millis(500);
/// Starting capacity of each global queue (it grows past this if needed).
const GLOBAL_CAPACITY: usize = 16 * 1024;

#[repr(align(64))]
struct Padded<T>(T);

struct Shared {
    global: [Padded<Mutex<VecDeque<JobRef>>>; CLASSES],
    /// One queue per worker and class: the owner pushes and pops at the back
    /// (LIFO, cache warm), thieves take from the front.
    locals: Vec<[LocalQueue; CLASSES]>,
    /// Jobs queued and not yet started, per class.
    queued: [Padded<AtomicUsize>; CLASSES],
    sleepers: Padded<AtomicUsize>,
    /// Awake workers that are looking for a job and have not found one yet.
    searching: Padded<AtomicUsize>,
    /// Async reads in flight whose follow-up jobs are due within
    /// microseconds (counted by `io::Io` for backends that ask for it). While
    /// it is not zero the searching worker spins up to [`IO_SPIN`] longer
    /// before it sleeps: waking a sleeping worker costs more than a read.
    io_pending: Padded<AtomicUsize>,
    /// Guards going to sleep. The value is the number of search tokens handed
    /// to sleepers that have not woken up yet.
    lock: Mutex<usize>,
    wake: Condvar,
    stop: AtomicBool,
    panics: AtomicUsize,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// A worker's queue for one class. A mutex around a ring buffer that keeps
/// its capacity: unlike a Chase-Lev deque it never reallocates when it
/// shrinks, so pushes stay off the allocator once it has grown. The lock is
/// almost always uncontended (thieves check `len` first).
#[repr(align(64))]
struct LocalQueue {
    len: AtomicUsize,
    queue: Mutex<VecDeque<JobRef>>,
}

impl LocalQueue {
    fn new() -> Self {
        LocalQueue { len: AtomicUsize::new(0), queue: Mutex::new(VecDeque::with_capacity(4096)) }
    }

    fn push(&self, job: JobRef) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(job);
        self.len.store(q.len(), Ordering::Relaxed);
    }

    fn pop(&self) -> Option<JobRef> {
        if self.len.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let j = q.pop_back();
        self.len.store(q.len(), Ordering::Relaxed);
        j
    }

    /// Takes up to half of the queue (at most `BATCH`) from the front.
    fn steal(&self, out: &mut [JobRef; BATCH]) -> usize {
        if self.len.load(Ordering::Relaxed) == 0 {
            return 0;
        }
        // try_lock: a thief never parks behind the owner or another thief.
        let mut q = match self.queue.try_lock() {
            Ok(q) => q,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return 0,
        };
        let take = q.len().div_ceil(2).min(BATCH);
        for slot in out.iter_mut().take(take) {
            *slot = q.pop_front().expect("counted job");
        }
        self.len.store(q.len(), Ordering::Relaxed);
        take
    }
}

struct Local {
    id: usize,
    index: usize,
    /// Lower-class jobs taken, for the background turn.
    turn: Cell<u32>,
    /// Frame-critical jobs taken in a row.
    frame_run: Cell<u32>,
    /// Jobs run, for the plot cadence.
    ran: Cell<u32>,
}

thread_local! {
    static LOCAL: RefCell<Option<Local>> = const { RefCell::new(None) };
    /// Class of the job this thread is running (frame-critical outside jobs).
    static CLASS: Cell<u8> = const { Cell::new(0) };
}

/// How to start the workers.
#[derive(Clone, Copy, Debug, Default)]
pub struct JobsConfig {
    /// Worker threads; 0 means one per core minus one, at least 1.
    pub workers: usize,
    /// Pin worker `i` to logical core `i + 1` (core 0 is left to the main
    /// thread). Off by default: pinning hurts when other programs load the
    /// machine.
    pub pin_workers: bool,
}

/// The job system. Cloning gives another handle to the same workers.
#[derive(Clone)]
pub struct Jobs {
    shared: Arc<Shared>,
}

impl Jobs {
    /// Starts `workers` threads (0 means one per core minus one, at least 1).
    pub fn new(workers: usize) -> Self {
        Self::with_config(JobsConfig { workers, pin_workers: false })
    }

    pub fn with_config(config: JobsConfig) -> Self {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let n = if config.workers == 0 { cores.saturating_sub(1).max(1) } else { config.workers };
        let shared = Arc::new(Shared {
            global: std::array::from_fn(|_| Padded(Mutex::new(VecDeque::with_capacity(GLOBAL_CAPACITY)))),
            locals: (0..n).map(|_| std::array::from_fn(|_| LocalQueue::new())).collect(),
            queued: std::array::from_fn(|_| Padded(AtomicUsize::new(0))),
            sleepers: Padded(AtomicUsize::new(0)),
            searching: Padded(AtomicUsize::new(0)),
            io_pending: Padded(AtomicUsize::new(0)),
            lock: Mutex::new(0),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            panics: AtomicUsize::new(0),
            threads: Mutex::new(Vec::new()),
        });
        let threads = (0..n)
            .map(|i| {
                let shared = shared.clone();
                let pin = config.pin_workers.then_some((i + 1) % cores);
                std::thread::Builder::new()
                    .name(format!("wts-worker-{i}"))
                    .spawn(move || worker_main(shared, i, pin))
                    .expect("spawn worker")
            })
            .collect();
        *shared.threads.lock().unwrap_or_else(|e| e.into_inner()) = threads;
        Jobs { shared }
    }

    pub fn worker_count(&self) -> usize {
        self.shared.locals.len()
    }

    /// Jobs of `class` queued and not yet started.
    pub fn queue_depth(&self, class: Priority) -> usize {
        self.shared.queued[class as usize].0.load(Ordering::Relaxed)
    }

    /// Jobs without a [`Counter`] or [`Handle`] that panicked. Their panic is
    /// swallowed so the worker survives; jobs that depend on them still run.
    pub fn panicked_jobs(&self) -> usize {
        self.shared.panics.load(Ordering::Relaxed)
    }

    /// Sends the three queue depths to Tracy. Workers do this on their own
    /// every 64 jobs and before they sleep; the frame loop may call it too.
    pub fn plot_queue_depths(&self) {
        plot_depths(&self.shared);
    }

    /// The class of the job the calling thread is running. Outside a job this
    /// is frame-critical. Calls that take no class use it, so work started by
    /// a streaming job stays streaming.
    pub fn current_priority() -> Priority {
        class_of(CLASS.get())
    }

    fn on_worker(&self) -> bool {
        LOCAL.with(|l| l.borrow().as_ref().is_some_and(|l| l.id == self.shared.id()))
    }

    /// Runs `f` on a worker in class `class`. Fire and forget; `name` is the
    /// job's Tracy zone.
    pub fn spawn_at(&self, class: Priority, name: &'static str, f: impl FnOnce() + Send + 'static) {
        let node = closure_node(class, name, f);
        self.shared.release(node);
    }

    /// Makes a job that is not queued yet, to give it dependencies. It is
    /// queued by [`Pending::submit`] (or when the `Pending` is dropped) once
    /// its dependencies are done.
    pub fn prepare(&self, class: Priority, name: &'static str, f: impl FnOnce() + Send + 'static) -> Pending<'_> {
        Pending { jobs: self, node: closure_node(class, name, f) }
    }

    /// Runs `f` on a worker. The handle gives its result.
    pub fn spawn<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Handle<T> {
        self.spawn_in(Self::current_priority(), f)
    }

    /// [`Jobs::spawn`] in a given class. A thread that is not a worker (the frame thread, a loader
    /// thread) has no class of its own, so `spawn` there means frame-critical: long work started
    /// from such a thread names its class with this.
    pub fn spawn_in<T: Send + 'static>(&self, class: Priority, f: impl FnOnce() -> T + Send + 'static) -> Handle<T> {
        let slot = Arc::new(Slot { value: Mutex::new(None), done: Counter::new(1) });
        let s = slot.clone();
        self.spawn_at(class, "job", move || {
            let r = catch_unwind(AssertUnwindSafe(f));
            *s.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            s.done.decrement();
        });
        Handle { slot, jobs: self.clone() }
    }

    /// Runs `f` on a worker and decrements `counter` when it ends.
    pub fn spawn_counted(&self, counter: &Counter, f: impl FnOnce() + Send + 'static) {
        self.spawn_counted_at(Self::current_priority(), "job", counter, f);
    }

    /// [`Jobs::spawn_counted`] with a class and a zone name.
    pub fn spawn_counted_at(&self, class: Priority, name: &'static str, counter: &Counter, f: impl FnOnce() + Send + 'static) {
        let mut p = self.prepare(class, name, f);
        p.counted(counter);
        p.submit();
    }

    /// Waits until `counter` reaches zero. On a worker this runs other jobs
    /// meanwhile; on any other thread it blocks.
    pub fn wait(&self, counter: &Counter) {
        if self.on_worker() {
            while !counter.is_done() {
                if !self.run_one(CLASSES - 1) {
                    std::thread::yield_now();
                }
            }
        } else {
            counter.block();
        }
        if let Some(p) = counter.take_panic() {
            resume_unwind(p);
        }
    }

    /// Takes and runs one job of class `max_class` or more urgent.
    fn run_one(&self, max_class: usize) -> bool {
        let job = LOCAL.with(|l| l.borrow().as_ref().and_then(|l| find(&self.shared, l, max_class)));
        match job {
            Some(j) => {
                self.shared.execute(j);
                true
            }
            None => false,
        }
    }

    /// Calls `f` on chunks of `range` (at most `chunk` items each) across the
    /// workers and returns when all are done. Runs in the caller's class.
    pub fn par_for<F: Fn(Range<usize>) + Sync>(&self, range: Range<usize>, chunk: usize, f: F) {
        self.par_run(Self::current_priority(), "par_for", range, chunk, &f);
    }

    /// [`Jobs::par_for`] with a class and a zone name.
    pub fn par_for_at<F: Fn(Range<usize>) + Sync>(&self, class: Priority, name: &'static str, range: Range<usize>, chunk: usize, f: F) {
        self.par_run(class, name, range, chunk, &f);
    }

    /// Same as [`Jobs::par_for`]; the older name.
    pub fn parallel_for(&self, range: Range<usize>, chunk: usize, f: &(dyn Fn(Range<usize>) + Sync)) {
        self.par_run(Self::current_priority(), "parallel_for", range, chunk, f);
    }

    /// One job per worker (not per chunk) pulls chunks off a shared cursor,
    /// so a loop of any length costs at most `worker_count` job nodes.
    fn par_run(&self, class: Priority, name: &'static str, range: Range<usize>, chunk: usize, f: &(dyn Fn(Range<usize>) + Sync)) {
        if range.start >= range.end {
            return;
        }
        let chunk = chunk.max(1);
        let chunks = (range.end - range.start).div_ceil(chunk);
        let on_worker = self.on_worker();
        // The caller pulls chunks itself, so it needs one helper less. A caller that is not a worker
        // (the frame thread, a loader thread) used to sleep through its own loop; with the pool asleep
        // between frames it now starts on the work at once while the helpers wake up.
        let helpers = (chunks - 1).min(if on_worker { self.worker_count() - 1 } else { self.worker_count() });
        let state = ParState {
            f,
            next: AtomicUsize::new(range.start),
            end: range.end,
            chunk,
            left: AtomicUsize::new(helpers),
            lock: Mutex::new(()),
            cv: Condvar::new(),
            panic: Mutex::new(None),
        };
        let ptr = &state as *const ParState as usize;
        for _ in 0..helpers {
            self.spawn_at(class, name, move || {
                // SAFETY: the caller below does not return before `left` is
                // zero and every helper has left `finish`, so `state` is
                // alive for as long as any helper touches it.
                let st = unsafe { &*(ptr as *const ParState<'static>) };
                st.pull();
                st.finish();
            });
        }
        if on_worker {
            let prev = CLASS.replace(class as u8);
            state.pull();
            CLASS.set(prev);
            while state.left.load(Ordering::SeqCst) != 0 {
                // Only this class or more urgent: a frame-critical loop must
                // not get stuck behind a long background job.
                if !self.run_one(class as usize) {
                    std::thread::yield_now();
                }
            }
            // The last helper decrements under the lock; taking it once makes
            // sure that helper is out before `state` goes away.
            drop(state.lock.lock().unwrap_or_else(|e| e.into_inner()));
        } else {
            let prev = CLASS.replace(class as u8);
            state.pull();
            CLASS.set(prev);
            let mut g = state.lock.lock().unwrap_or_else(|e| e.into_inner());
            while state.left.load(Ordering::SeqCst) != 0 {
                g = state.cv.wait(g).unwrap_or_else(|e| e.into_inner());
            }
        }
        if let Some(p) = state.panic.lock().unwrap_or_else(|e| e.into_inner()).take() {
            resume_unwind(p);
        }
    }

    /// `items.iter().map(f)` across the workers, keeping order.
    pub fn map<I: Sync, T: Send>(&self, items: &[I], chunk: usize, f: &(dyn Fn(&I) -> T + Sync)) -> Vec<T> {
        let out: Vec<Mutex<Option<T>>> = (0..items.len()).map(|_| Mutex::new(None)).collect();
        self.parallel_for(0..items.len(), chunk, &|r: Range<usize>| {
            for i in r {
                *out[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(f(&items[i]));
            }
        });
        out.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()).expect("job result")).collect()
    }

    /// Stops the workers once the queue is empty.
    pub fn shutdown(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        {
            let _g = self.shared.lock.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.wake.notify_all();
        }
        let threads = std::mem::take(&mut *self.shared.threads.lock().unwrap_or_else(|e| e.into_inner()));
        for t in threads {
            let _ = t.join();
        }
    }
}

fn class_of(c: u8) -> Priority {
    match c {
        0 => Priority::FrameCritical,
        1 => Priority::Streaming,
        _ => Priority::Background,
    }
}

fn closure_node<F: FnOnce() + Send + 'static>(class: Priority, name: &'static str, f: F) -> *mut JobNode {
    pool::new_node(class as u8, name, f, |node| {
        // SAFETY: `execute` calls this once, on a node made just above.
        let f = unsafe { pool::take_payload::<F>(node) };
        f();
    })
}

struct ParState<'a> {
    f: &'a (dyn Fn(Range<usize>) + Sync),
    next: AtomicUsize,
    end: usize,
    chunk: usize,
    /// Helper jobs that have not finished.
    left: AtomicUsize,
    lock: Mutex<()>,
    cv: Condvar,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

impl ParState<'_> {
    fn pull(&self) {
        loop {
            let take = self.next.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < self.end).then(|| n.saturating_add(self.chunk).min(self.end))
            });
            let Ok(start) = take else { break };
            let end = start.saturating_add(self.chunk).min(self.end);
            if let Err(p) = catch_unwind(AssertUnwindSafe(|| (self.f)(start..end))) {
                let mut slot = self.panic.lock().unwrap_or_else(|e| e.into_inner());
                if slot.is_none() {
                    *slot = Some(p);
                }
                // Skip the chunks nobody has started.
                self.next.store(self.end, Ordering::SeqCst);
            }
        }
    }

    fn finish(&self) {
        let g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.left.fetch_sub(1, Ordering::SeqCst);
        self.cv.notify_all();
        drop(g);
    }
}

/// A job that is not queued yet. Dropping it submits it.
pub struct Pending<'a> {
    jobs: &'a Jobs,
    node: *mut JobNode,
}

impl Pending<'_> {
    /// Makes this job wait until `pred` has run. Both must come from the
    /// same [`Jobs`]. `pred` is still unsubmitted here, which is what makes
    /// the link race-free.
    pub fn after(&mut self, pred: &mut Pending<'_>) -> &mut Self {
        assert!(Arc::ptr_eq(&self.jobs.shared, &pred.jobs.shared), "jobs from two job systems");
        // SAFETY: both nodes are owned by their `Pending`, not yet shared.
        unsafe {
            (*self.node).pending.fetch_add(1, Ordering::SeqCst);
            pool::add_successor(pred.node, self.node);
        }
        self
    }

    /// Decrements `counter` when this job ends (and hands it the panic if the
    /// job panics), as [`Jobs::spawn_counted`] does.
    pub fn counted(&mut self, counter: &Counter) -> &mut Self {
        // SAFETY: the node is owned by this `Pending`.
        unsafe {
            if (*self.node).counter.is_none() {
                counter.add(1);
                (*self.node).counter = Some(counter.clone());
            } else {
                panic!("job already has a counter");
            }
        }
        self
    }

    /// Adds one dependency that the returned token releases, from any thread.
    /// Use it to make a job wait for a read or another outside event.
    pub fn hold(&mut self) -> DepToken {
        // SAFETY: the node is owned by this `Pending`.
        unsafe { (*self.node).pending.fetch_add(1, Ordering::SeqCst) };
        DepToken { jobs: self.jobs.clone(), node: JobRef(self.node) }
    }

    /// Queues the job, or lets it be queued when its dependencies are done.
    pub fn submit(self) {}
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.jobs.shared.release(self.node);
    }
}

/// One outstanding dependency of a prepared job. Dropping it releases it.
pub struct DepToken {
    jobs: Jobs,
    node: JobRef,
}

impl DepToken {
    pub fn release(self) {}
}

impl Drop for DepToken {
    fn drop(&mut self) {
        self.jobs.shared.release(self.node.0);
    }
}

impl Shared {
    fn id(&self) -> usize {
        self as *const Shared as usize
    }

    fn queued_total(&self) -> usize {
        self.queued.iter().map(|q| q.0.load(Ordering::SeqCst)).sum()
    }

    /// Drops one dependency of `node`; queues it at zero.
    fn release(&self, node: *mut JobNode) {
        // SAFETY: a node with dependencies left is alive.
        if unsafe { (*node).pending.fetch_sub(1, Ordering::SeqCst) } == 1 {
            self.enqueue(node);
        }
    }

    fn enqueue(&self, node: *mut JobNode) {
        // SAFETY: the caller hands over the only reference.
        let class = unsafe { (*node).class } as usize;
        self.queued[class].0.fetch_add(1, Ordering::SeqCst);
        let local = LOCAL.with(|l| match l.borrow().as_ref() {
            Some(l) if l.id == self.id() => {
                self.locals[l.index][class].push(JobRef(node));
                true
            }
            _ => false,
        });
        if !local {
            self.global[class].0.lock().unwrap_or_else(|e| e.into_inner()).push_back(JobRef(node));
        }
        // Wake one sleeper, unless an awake worker is already looking for work:
        // it will take this job, and wake the next worker itself if more is
        // queued. A worker leaves `searching` and checks `queued` under the
        // lock before it sleeps, so a push cannot be missed.
        if self.sleepers.0.load(Ordering::SeqCst) > 0 && self.searching.0.load(Ordering::SeqCst) == 0 {
            self.wake_searchers(1, true);
        }
    }

    /// Wakes up to `n` sleepers, each as a searcher. The waker counts them in
    /// `searching` right away, so the pushes that follow do not wake more
    /// workers while these are still on their way.
    fn wake_searchers(&self, n: usize, only_if_none: bool) {
        let mut tokens = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if only_if_none && self.searching.0.load(Ordering::SeqCst) != 0 {
            return;
        }
        // `sleepers` only changes under the lock, so each token reaches a
        // worker that is waiting.
        let n = n.min(self.sleepers.0.load(Ordering::SeqCst).saturating_sub(*tokens));
        for _ in 0..n {
            *tokens += 1;
            self.searching.0.fetch_add(1, Ordering::SeqCst);
            self.wake.notify_one();
        }
    }

    fn execute(&self, job: JobRef) {
        let node = job.0;
        // SAFETY: the queue gave us the only reference to a live node.
        let (class, name, call) = unsafe { ((*node).class, (*node).name, (*node).call) };
        self.queued[class as usize].0.fetch_sub(1, Ordering::SeqCst);
        let prev = CLASS.replace(class);
        let result = {
            let _span = job_span(name);
            let _thread = wts_trace::threads::Scope::new(name);
            // SAFETY: `call` consumes the payload once.
            catch_unwind(AssertUnwindSafe(|| unsafe { call(node) }))
        };
        CLASS.set(prev);
        // SAFETY: still the only reference.
        let counter = unsafe { (*node).counter.take() };
        match (counter, result) {
            (Some(c), r) => {
                if let Err(p) = r {
                    c.set_panic(p);
                }
                c.decrement();
            }
            (None, Err(_)) => {
                self.panics.fetch_add(1, Ordering::Relaxed);
            }
            (None, Ok(())) => {}
        }
        // SAFETY: successors were only written before the node was queued.
        unsafe { pool::drain_successors(node, |next| self.release(next)) };
        pool::free(node);
    }
}

pub(crate) fn job_span(name: &'static str) -> Option<tracy_client::Span> {
    if !tracy_client::Client::is_connected() {
        return None;
    }
    tracy_client::Client::running().map(|c| c.span_alloc(Some(name), "job", file!(), line!(), 0))
}

fn plot_depths(shared: &Shared) {
    if !tracy_client::Client::is_connected() {
        return;
    }
    if let Some(c) = tracy_client::Client::running() {
        let d = |i: usize| shared.queued[i].0.load(Ordering::Relaxed) as f64;
        c.plot(tracy_client::plot_name!("jobs queued: frame-critical"), d(0));
        c.plot(tracy_client::plot_name!("jobs queued: streaming"), d(1));
        c.plot(tracy_client::plot_name!("jobs queued: background"), d(2));
    }
}

/// Picks the next job for this worker, per the policy in the crate docs.
fn find(shared: &Shared, local: &Local, max_class: usize) -> Option<JobRef> {
    let mut order = [0, 1, 2];
    if local.turn.get() % BACKGROUND_TURN == BACKGROUND_TURN - 1 {
        order = [0, 2, 1];
    }
    if local.frame_run.get() >= FRAME_BURST {
        order = if local.turn.get() % BACKGROUND_TURN == BACKGROUND_TURN - 1 { [2, 1, 0] } else { [1, 2, 0] };
    }
    for c in order {
        if c > max_class || shared.queued[c].0.load(Ordering::Relaxed) == 0 {
            continue;
        }
        if let Some(j) = take_class(shared, local, c) {
            if c == 0 {
                local.frame_run.set(local.frame_run.get() + 1);
            } else {
                local.frame_run.set(0);
                local.turn.set(local.turn.get().wrapping_add(1));
            }
            return Some(j);
        }
    }
    local.frame_run.set(0);
    None
}

fn take_class(shared: &Shared, local: &Local, c: usize) -> Option<JobRef> {
    let mine = &shared.locals[local.index][c];
    if let Some(j) = mine.pop() {
        return Some(j);
    }
    // Global queue: take one to run and a few more for later, so the lock is
    // visited once per batch.
    let mut batch = [JobRef(std::ptr::null_mut()); BATCH];
    let mut n = 0;
    {
        // try_lock: when another worker is in here, move on instead of
        // parking on the lock; the caller comes back while jobs are queued.
        let g = match shared.global[c].0.try_lock() {
            Ok(g) => Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        if let Some(mut g) = g {
        let take = g.len().div_ceil(2).min(BATCH);
        while n < take {
            batch[n] = g.pop_front().expect("queued job");
            n += 1;
        }
        }
    }
    if n > 0 {
        for j in &batch[1..n] {
            mine.push(*j);
        }
        return Some(batch[0]);
    }
    let workers = shared.locals.len();
    for k in 1..workers {
        let victim = (local.index + k) % workers;
        let n = shared.locals[victim][c].steal(&mut batch);
        if n > 0 {
            for j in &batch[1..n] {
                mine.push(*j);
            }
            return Some(batch[0]);
        }
    }
    None
}

fn worker_main(shared: Arc<Shared>, index: usize, pin: Option<usize>) {
    wts_trace::thread_name(&format!("wts-worker-{index}"));
    if let Some(core) = pin {
        pin_current_thread(core);
    }
    let local = Local { id: shared.id(), index, turn: Cell::new(0), frame_run: Cell::new(0), ran: Cell::new(0) };
    LOCAL.with(|l| *l.borrow_mut() = Some(local));
    let mut idle = 0u32;
    let mut searching = false;
    let mut io_wait: Option<Instant> = None;
    loop {
        let job = LOCAL.with(|l| {
            let l = l.borrow();
            let l = l.as_ref().expect("worker local");
            let j = find(&shared, l, CLASSES - 1);
            if j.is_some() {
                l.ran.set(l.ran.get().wrapping_add(1));
                if l.ran.get() % 64 == 0 {
                    plot_depths(&shared);
                }
            }
            j
        });
        if let Some(job) = job {
            idle = 0;
            io_wait = None;
            if searching {
                searching = false;
                // The last searcher hands the search on when more is queued
                // (`queued` still counts the job just taken).
                // Two at a time, so a batch of jobs fans out as a tree.
                if shared.searching.0.fetch_sub(1, Ordering::SeqCst) == 1 && shared.sleepers.0.load(Ordering::SeqCst) > 0 {
                    let more = shared.queued_total().saturating_sub(1);
                    if more > 0 {
                        shared.wake_searchers(more.min(2), false);
                    }
                }
            }
            shared.execute(job);
            continue;
        }
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        // Spin a little before sleeping: the next job often comes within
        // microseconds, and a wake-up costs far more than that.
        if idle < 1000 {
            // Only MAX_SEARCHERS workers spin: every spinner reads the queue
            // counters, and each extra reader makes a submit slower. The
            // rest sleep and are woken one at a time as work shows up.
            if !searching {
                if shared.searching.0.fetch_add(1, Ordering::SeqCst) < MAX_SEARCHERS {
                    searching = true;
                } else {
                    shared.searching.0.fetch_sub(1, Ordering::SeqCst);
                    idle = 1000;
                    continue;
                }
            }
            idle += 1;
            std::hint::spin_loop();
            continue;
        }
        if searching && shared.io_pending.0.load(Ordering::Relaxed) > 0 && io_wait.get_or_insert_with(Instant::now).elapsed() < IO_SPIN {
            std::hint::spin_loop();
            continue;
        }
        io_wait = None;
        if searching {
            searching = false;
            shared.searching.0.fetch_sub(1, Ordering::SeqCst);
        }
        plot_depths(&shared);
        // Sleep until a push wakes us. The time-out is only a safety net.
        let mut g = shared.lock.lock().unwrap_or_else(|e| e.into_inner());
        shared.sleepers.0.fetch_add(1, Ordering::SeqCst);
        if shared.queued_total() == 0 && !shared.stop.load(Ordering::SeqCst) {
            g = match shared.wake.wait_timeout(g, IDLE_CHECK) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
        }
        shared.sleepers.0.fetch_sub(1, Ordering::SeqCst);
        // Whoever wakes first takes a waiting token: it is already counted
        // in `searching`.
        if *g > 0 {
            *g -= 1;
            searching = true;
        }
        drop(g);
        idle = 0;
    }
    LOCAL.with(|l| *l.borrow_mut() = None);
}

struct CounterInner {
    count: AtomicUsize,
    lock: Mutex<()>,
    cv: Condvar,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

/// Counts unfinished jobs; waiting on it waits for them all.
#[derive(Clone)]
pub struct Counter(Arc<CounterInner>);

impl Counter {
    pub fn new(n: usize) -> Self {
        Counter(Arc::new(CounterInner {
            count: AtomicUsize::new(n),
            lock: Mutex::new(()),
            cv: Condvar::new(),
            panic: Mutex::new(None),
        }))
    }

    pub fn add(&self, n: usize) {
        self.0.count.fetch_add(n, Ordering::SeqCst);
    }

    pub fn decrement(&self) {
        if self.0.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _g = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
            self.0.cv.notify_all();
        }
    }

    pub fn is_done(&self) -> bool {
        self.0.count.load(Ordering::SeqCst) == 0
    }

    fn block(&self) {
        let mut g = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
        while !self.is_done() {
            g = self.0.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn set_panic(&self, p: Box<dyn Any + Send>) {
        let mut slot = self.0.panic.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(p);
        }
    }

    fn take_panic(&self) -> Option<Box<dyn Any + Send>> {
        self.0.panic.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

struct Slot<T> {
    value: Mutex<Option<std::thread::Result<T>>>,
    done: Counter,
}

/// The result of a spawned job.
pub struct Handle<T> {
    slot: Arc<Slot<T>>,
    jobs: Jobs,
}

impl<T> Handle<T> {
    pub fn is_done(&self) -> bool {
        self.slot.done.is_done()
    }

    /// Waits for the job and returns its result (re-raising its panic).
    pub fn join(self) -> T {
        self.jobs.wait(&self.slot.done);
        match self.slot.value.lock().unwrap_or_else(|e| e.into_inner()).take().expect("job result") {
            Ok(v) => v,
            Err(p) => resume_unwind(p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

    #[test]
    fn spawn_and_join() {
        let j = Jobs::new(4);
        let hs: Vec<_> = (0..100u64).map(|i| j.spawn(move || i * 2)).collect();
        let sum: u64 = hs.into_iter().map(Handle::join).sum();
        assert_eq!(sum, 9900);
        j.shutdown();
    }

    #[test]
    fn parallel_for_borrows_and_nests() {
        let j = Jobs::new(3);
        let data: Vec<u64> = (0..10_000).collect();
        let total = AtomicUsize::new(0);
        let j2 = j.clone();
        j.parallel_for(0..data.len(), 100, &|r| {
            // Nested wait inside a job runs other jobs instead of blocking.
            let inner = j2.map(&data[r.clone()], 25, &|v| *v as usize);
            total.fetch_add(inner.iter().sum::<usize>(), Ordering::SeqCst);
        });
        assert_eq!(total.load(Ordering::SeqCst), (0..10_000).sum::<usize>());
        j.shutdown();
    }

    #[test]
    fn panic_reaches_caller() {
        let j = Jobs::new(2);
        let r = catch_unwind(AssertUnwindSafe(|| j.parallel_for(0..10, 1, &|r| assert!(r.start != 5, "boom"))));
        assert!(r.is_err());
        j.shutdown();
    }

    #[test]
    fn par_for_covers_every_index_once() {
        let j = Jobs::new(5);
        let hits: Vec<AtomicUsize> = (0..1003).map(|_| AtomicUsize::new(0)).collect();
        j.par_for(0..hits.len(), 7, |r| {
            for i in r {
                hits[i].fetch_add(1, Ordering::SeqCst);
            }
        });
        assert!(hits.iter().all(|h| h.load(Ordering::SeqCst) == 1));
        j.par_for(5..5, 1, |_| panic!("empty range"));
        j.shutdown();
    }

    #[test]
    fn dependencies_run_in_order() {
        let j = Jobs::new(4);
        for round in 0..200 {
            // Diamond with a wide middle: a -> 20 x b -> c, and a held job d.
            let log = Arc::new(AtomicU64::new(0));
            let done = Counter::new(0);
            let l = log.clone();
            let mut a = j.prepare(Priority::Streaming, "a", move || {
                assert_eq!(l.fetch_add(1, Ordering::SeqCst), 0);
            });
            let l = log.clone();
            let mut c = j.prepare(Priority::FrameCritical, "c", move || {
                assert_eq!(l.load(Ordering::SeqCst), 21);
            });
            c.counted(&done);
            let mut mids = Vec::new();
            for _ in 0..20 {
                let l = log.clone();
                let mut b = j.prepare(Priority::Background, "b", move || {
                    assert!(l.fetch_add(1, Ordering::SeqCst) >= 1);
                });
                b.after(&mut a);
                c.after(&mut b);
                mids.push(b);
            }
            let held = Arc::new(AtomicU64::new(0));
            let l = held.clone();
            let mut d = j.prepare(Priority::Streaming, "d", move || {
                l.fetch_add(1, Ordering::SeqCst);
            });
            d.counted(&done);
            let token = d.hold();
            // Submit in an order that is not the dependency order.
            c.submit();
            d.submit();
            if round % 2 == 0 {
                mids.reverse();
            }
            drop(mids);
            a.submit();
            std::thread::yield_now();
            assert_eq!(held.load(Ordering::SeqCst), 0, "held job ran early");
            token.release();
            j.wait(&done);
            assert_eq!((log.load(Ordering::SeqCst), held.load(Ordering::SeqCst)), (21, 1));
        }
        assert_eq!(j.panicked_jobs(), 0);
        j.shutdown();
    }

    #[test]
    fn class_is_inherited() {
        let j = Jobs::new(2);
        let done = Counter::new(0);
        let j2 = j.clone();
        j.spawn_counted_at(Priority::Background, "outer", &done, move || {
            assert_eq!(Jobs::current_priority(), Priority::Background);
            let h = j2.spawn(Jobs::current_priority);
            assert_eq!(h.join(), Priority::Background);
        });
        j.wait(&done);
        assert_eq!(Jobs::current_priority(), Priority::FrameCritical);
        j.shutdown();
    }

    fn burn(micros: u64) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_micros(micros) {
            std::hint::spin_loop();
        }
    }

    /// Check (d): 10,000 background jobs of about 50 us are queued, then one
    /// frame-critical job. Bound: it starts within 2 ms (one background job
    /// plus scheduling slack), though 10,000 x 50 us / 4 workers = 125 ms of
    /// background work is queued ahead of it in time.
    #[test]
    fn frame_critical_is_not_queued_behind_background() {
        let j = Jobs::new(4);
        let mut waits = Vec::new();
        for _ in 0..15 {
            let done = Counter::new(0);
            let ran_before = Arc::new(AtomicUsize::new(0));
            for _ in 0..10_000 {
                let r = ran_before.clone();
                j.spawn_counted_at(Priority::Background, "bg", &done, move || {
                    burn(50);
                    r.fetch_add(1, Ordering::Relaxed);
                });
            }
            let started = Arc::new(AtomicU64::new(0));
            let s = started.clone();
            let r = ran_before.clone();
            let behind = Arc::new(AtomicUsize::new(0));
            let b = behind.clone();
            let t = Instant::now();
            j.spawn_counted_at(Priority::FrameCritical, "frame", &done, move || {
                s.store(t.elapsed().as_nanos() as u64, Ordering::SeqCst);
                b.store(r.load(Ordering::Relaxed), Ordering::SeqCst);
            });
            j.wait(&done);
            waits.push(started.load(Ordering::SeqCst));
            // Nearly all of the background jobs must still be waiting when
            // the frame job runs.
            assert!(behind.load(Ordering::SeqCst) < 2_000, "frame job ran after {} background jobs", behind.load(Ordering::SeqCst));
        }
        waits.sort_unstable();
        let (median, worst) = (waits[waits.len() / 2], waits[waits.len() - 1]);
        println!("frame-critical start latency behind 10,000 background jobs: median {:.1} us, worst {:.1} us (15 runs)", median as f64 / 1e3, worst as f64 / 1e3);
        assert!(median < 2_000_000, "median start latency {median} ns is over the 2 ms bound");
        j.shutdown();
    }

    /// Background keeps moving while streaming work is always queued.
    #[test]
    fn background_is_not_starved_by_streaming() {
        let j = Jobs::new(2);
        let done = Counter::new(0);
        let streaming_left = Arc::new(AtomicUsize::new(4_000));
        let seen = Arc::new(AtomicUsize::new(usize::MAX));
        for _ in 0..4_000 {
            let s = streaming_left.clone();
            j.spawn_counted_at(Priority::Streaming, "stream", &done, move || {
                burn(5);
                s.fetch_sub(1, Ordering::SeqCst);
            });
        }
        let (s, seen2) = (streaming_left.clone(), seen.clone());
        j.spawn_counted_at(Priority::Background, "bg", &done, move || {
            seen2.store(s.load(Ordering::SeqCst), Ordering::SeqCst);
        });
        j.wait(&done);
        let left = seen.load(Ordering::SeqCst);
        assert!(left > 3_000, "background job ran with only {left} of 4000 streaming jobs left");
        j.shutdown();
    }
}
