//! Async file reads on a small set of pinned I/O threads, apart from the job
//! workers, so a blocked read never holds up a worker.
//!
//! [`Io::read_then`] queues a read and, when it is done, runs a follow-up job
//! on the job system in the class the caller picked. [`Io::read`] gives a
//! [`ReadHandle`] instead. Buffers are caller-owned [`IoBuf`]s that travel
//! with the request and come back in [`ReadDone`], so a pool of them keeps
//! reads free of allocation ([`Io::read_then`] allocates nothing in steady
//! state; [`Io::read`] allocates the handle).
//!
//! How reads reach the OS is behind [`ReadBackend`]:
//! - [`ThreadedReads`] does one blocking positional `ReadFile` (`pread`
//!   elsewhere) per request on each I/O thread. It works everywhere; every
//!   read pays a hand-over to an I/O thread.
//! - `IocpReads` (Windows, the default there) starts each read on the
//!   submitting thread as overlapped I/O. One I/O thread takes completions
//!   off a completion port and queues the follow-up jobs.
//! - `IoRingReads` (Windows 11) does the same through an I/O ring.
//!
//! [`Io::read_many_then`] submits many ranges of one file in one call.

use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

use crate::pool::{self, JobNode, JobRef};
use crate::{Jobs, Priority};

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{IoRingReads, IocpReads};

/// Alignment of every [`IoBuf`]; covers unbuffered reads on 4 KB-sector disks.
pub const IO_ALIGN: usize = 4096;

/// A page-aligned byte buffer for reads. Reuse it across reads.
pub struct IoBuf {
    ptr: NonNull<u8>,
    cap: usize,
    len: usize,
}

// SAFETY: plain owned bytes.
unsafe impl Send for IoBuf {}
unsafe impl Sync for IoBuf {}

impl IoBuf {
    /// A zeroed buffer of at least `capacity` bytes (rounded up to 4 KB).
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1).next_multiple_of(IO_ALIGN);
        let layout = std::alloc::Layout::from_size_align(cap, IO_ALIGN).expect("buffer layout");
        // SAFETY: the layout is not zero-sized.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        let Some(ptr) = NonNull::new(ptr) else { std::alloc::handle_alloc_error(layout) };
        IoBuf { ptr, cap, len: 0 }
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// Bytes the last read put in the buffer.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The bytes read.
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `len <= cap` and the memory is initialized (zeroed at birth).
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    /// The whole capacity, for code that fills the buffer itself (follow with
    /// [`IoBuf::set_len`]).
    pub fn whole_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, for the whole capacity.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.cap) }
    }
}

impl IoBuf {
    /// Sets how many bytes are valid (at most the capacity).
    pub fn set_len(&mut self, len: usize) {
        assert!(len <= self.cap);
        self.len = len;
    }
}

impl Drop for IoBuf {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.cap, IO_ALIGN).expect("buffer layout");
        // SAFETY: allocated in `new` with this layout.
        unsafe { std::alloc::dealloc(self.ptr.as_ptr(), layout) };
    }
}

/// An open file to read from. Cloning is cheap.
#[derive(Clone)]
pub struct FileHandle(Arc<FileInner>);

struct FileInner {
    /// A handle for blocking reads. A file opened by a native backend gets
    /// it on first use.
    sync: OnceLock<File>,
    #[cfg(windows)]
    native: Option<win::NativeFile>,
}

impl FileHandle {
    /// Wraps a file the caller opened. Its reads take the blocking path
    /// (as in [`ThreadedReads`]) whatever the backend; open through
    /// [`Io::open`] or [`Io::open_unbuffered`] to get the backend's own kind
    /// of handle.
    pub fn from_file(file: File) -> Self {
        FileHandle(Arc::new(FileInner {
            sync: OnceLock::from(file),
            #[cfg(windows)]
            native: None,
        }))
    }

    #[cfg(windows)]
    fn from_native(native: win::NativeFile) -> Self {
        FileHandle(Arc::new(FileInner { sync: OnceLock::new(), native: Some(native) }))
    }

    #[cfg(windows)]
    fn native(&self) -> Option<&win::NativeFile> {
        self.0.native.as_ref()
    }

    /// A handle for blocking reads on the calling thread. For a file opened
    /// by a native backend this is a second handle, opened on first use
    /// (panics if the OS refuses it).
    pub fn file(&self) -> &File {
        self.0.sync.get_or_init(|| {
            #[cfg(windows)]
            {
                self.0.native.as_ref().expect("file without a handle").reopen_sync().expect("open a blocking handle")
            }
            #[cfg(not(windows))]
            {
                unreachable!("every file has a blocking handle")
            }
        })
    }

    /// Asks the OS to cancel the reads in flight on this file. Each one
    /// still ends and reaches its follow-up, with its data or with an error
    /// (`ERROR_OPERATION_ABORTED` on Windows). Reads on the blocking path
    /// cannot be interrupted and are left alone.
    pub fn cancel_reads(&self) {
        #[cfg(windows)]
        if let Some(n) = self.native() {
            n.cancel();
        }
    }
}

fn open_blocking(path: &Path, unbuffered: bool) -> std::io::Result<FileHandle> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    if unbuffered {
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut o, 0x2000_0000);
    }
    let _ = unbuffered;
    o.open(path).map(FileHandle::from_file)
}

/// What a finished read hands to its follow-up.
pub struct ReadDone {
    /// Bytes read (short only at end of file), or the error.
    pub result: std::io::Result<usize>,
    /// The buffer given to the read; `buf.as_slice()` is the data.
    pub buf: IoBuf,
    pub offset: u64,
}

enum Completion {
    Job { jobs: Jobs, node: JobRef, set: unsafe fn(*mut JobNode, ReadDone) },
    Handle(Arc<ReadSlot>),
}

/// One queued read, as a backend sees it.
pub struct ReadRequest {
    file: FileHandle,
    offset: u64,
    len: usize,
    buf: Option<IoBuf>,
    done: Option<Completion>,
    queue_depth: Option<Arc<IoShared>>,
    /// The job system was told a follow-up job is on its way.
    expected: bool,
}

impl ReadRequest {
    pub fn file(&self) -> &File {
        self.file.file()
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Where the backend puts the bytes (`len` bytes).
    pub fn buf_mut(&mut self) -> &mut [u8] {
        let len = self.len;
        &mut self.buf.as_mut().expect("request buffer").whole_mut()[..len]
    }

    /// Ends the request: runs the follow-up job or fills the handle.
    pub fn complete(mut self, result: std::io::Result<usize>) {
        self.finish(result);
    }

    fn finish(&mut self, result: std::io::Result<usize>) {
        let (Some(mut buf), Some(done)) = (self.buf.take(), self.done.take()) else { return };
        buf.len = *result.as_ref().unwrap_or(&0);
        if let Some(io) = self.queue_depth.take() {
            let left = io.in_flight.fetch_sub(1, Ordering::SeqCst) - 1;
            wts_trace::load::io("complete", left, buf.len);
        }
        let done_value = ReadDone { result, buf, offset: self.offset };
        match done {
            Completion::Job { jobs, node, set } => {
                // SAFETY: the node waits on the hold taken in `read_then`, so
                // it is alive and nobody else touches its payload.
                unsafe { set(node.0, done_value) };
                jobs.shared.release(node.0);
                if self.expected {
                    jobs.shared.io_pending.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Completion::Handle(slot) => {
                *slot.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(done_value);
                slot.cv.notify_all();
            }
        }
    }
}

impl Drop for ReadRequest {
    fn drop(&mut self) {
        // A backend that drops a request still owes its follow-up an answer.
        if self.done.is_some() {
            self.finish(Err(std::io::Error::other("read request dropped by the backend")));
        }
    }
}

/// The queue the I/O threads serve.
pub struct ReadQueue {
    queue: Mutex<VecDeque<ReadRequest>>,
    cv: Condvar,
    closed: AtomicBool,
}

impl ReadQueue {
    /// Waits for the next request. `None` means the queue is closed and
    /// empty: the backend's `serve` should return.
    pub fn pop(&self) -> Option<ReadRequest> {
        let mut g = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = g.pop_front() {
                return Some(r);
            }
            if self.closed.load(Ordering::SeqCst) {
                return None;
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The next request if one is waiting (for backends that batch).
    pub fn try_pop(&self) -> Option<ReadRequest> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn push(&self, r: ReadRequest) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(r);
        self.cv.notify_one();
    }
}

/// How reads reach the OS. One `serve` call runs on each I/O thread.
pub trait ReadBackend: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    /// Takes requests from `queue` and completes each one, until the queue
    /// is closed and empty ([`ReadQueue::pop`] returns `None`) and every
    /// read this backend started itself has completed.
    fn serve(&self, queue: &ReadQueue);

    /// Opens a file the way this backend reads best. The default is a
    /// plain blocking handle.
    fn open(&self, path: &Path, unbuffered: bool) -> std::io::Result<FileHandle> {
        open_blocking(path, unbuffered)
    }

    /// Called on the submitting thread with each new request. A backend
    /// that can start the read right there does so and returns `None`;
    /// returning the request puts it on the queue for `serve`. `more` says
    /// another request of the same batch follows at once, so a backend that
    /// batches system calls may wait for the one with `more == false`.
    fn submit(&self, req: ReadRequest, more: bool) -> Option<ReadRequest> {
        let _ = more;
        Some(req)
    }

    /// Called after a request went on the queue, and once per I/O thread at
    /// shutdown. A backend whose `serve` does not wait in
    /// [`ReadQueue::pop`] wakes a thread here.
    fn wake(&self) {}

    /// True if the backend keeps a thread polling while reads are in
    /// flight. The job system then also keeps one idle worker awake for the
    /// follow-up jobs for a short time.
    fn low_latency(&self) -> bool {
        false
    }
}

/// One blocking read for `req` on the calling thread.
fn serve_blocking(mut req: ReadRequest) {
    let _span = crate::job_span("io read");
    let offset = req.offset();
    let file = req.file.clone();
    let result = read_full(file.file(), offset, req.buf_mut());
    req.complete(result);
}

/// One blocking positional read per request per thread: `ReadFile` with an
/// offset on Windows, `pread` elsewhere. The guaranteed fallback.
pub struct ThreadedReads;

impl ReadBackend for ThreadedReads {
    fn name(&self) -> &'static str {
        "threads + ReadFile"
    }

    fn serve(&self, queue: &ReadQueue) {
        while let Some(req) = queue.pop() {
            serve_blocking(req);
        }
    }
}

fn read_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_read(file, buf, offset)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_at(file, buf, offset)
    }
}

/// Reads until `buf` is full or the file ends.
pub fn read_full(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match read_at(file, offset + got as u64, &mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            // Windows reports a read that starts at end of file as an error.
            Err(e) if e.raw_os_error() == Some(38) && cfg!(windows) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

struct IoShared {
    queue: ReadQueue,
    in_flight: AtomicUsize,
    backend: Arc<dyn ReadBackend>,
    low_latency: bool,
    threads: Mutex<Vec<JoinHandle<()>>>,
    thread_count: usize,
}

/// The I/O thread set. Cloning gives another handle to the same threads.
#[derive(Clone)]
pub struct Io {
    jobs: Jobs,
    shared: Arc<IoShared>,
}

struct ReadSlot {
    value: Mutex<Option<ReadDone>>,
    cv: Condvar,
}

/// A read whose result is collected by hand instead of by a follow-up job.
pub struct ReadHandle(Arc<ReadSlot>);

impl ReadHandle {
    /// The result if the read is done. Never blocks.
    pub fn try_take(&self) -> Option<ReadDone> {
        self.0.value.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Blocks until the read is done. Not for worker or frame threads.
    pub fn wait(self) -> ReadDone {
        let mut g = self.0.value.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(d) = g.take() {
                return d;
            }
            g = self.0.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct FollowUp<F> {
    f: F,
    done: Option<ReadDone>,
}

struct FollowUpAt<F> {
    f: F,
    index: usize,
    done: Option<ReadDone>,
}

/// One range of a batched read ([`Io::read_many_then`]).
pub struct ReadRange {
    pub offset: u64,
    pub len: usize,
    pub buf: IoBuf,
}

/// The best backend for this OS: `IocpReads` on Windows, [`ThreadedReads`]
/// elsewhere (and on Windows if the completion port cannot be made).
///
/// With 8 or more logical cores the completion thread polls while reads
/// are in flight, which keeps one core busy during loads. With fewer cores
/// it sleeps between completions: there a polling thread would take a core
/// from the jobs.
pub fn default_backend() -> Arc<dyn ReadBackend> {
    #[cfg(windows)]
    {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let spin = if cores >= 8 { win::DEFAULT_SPIN } else { std::time::Duration::ZERO };
        if let Ok(b) = IocpReads::with_spin(spin) {
            return Arc::new(b);
        }
    }
    Arc::new(ThreadedReads)
}

impl Io {
    /// Starts `threads` I/O threads (0 means 2) with [`default_backend`],
    /// pinned to the last logical cores.
    pub fn new(jobs: &Jobs, threads: usize) -> Self {
        Self::with_backend(jobs, threads, true, default_backend())
    }

    pub fn with_backend(jobs: &Jobs, threads: usize, pin: bool, backend: Arc<dyn ReadBackend>) -> Self {
        let n = if threads == 0 { 2 } else { threads };
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let shared = Arc::new(IoShared {
            queue: ReadQueue { queue: Mutex::new(VecDeque::with_capacity(1024)), cv: Condvar::new(), closed: AtomicBool::new(false) },
            in_flight: AtomicUsize::new(0),
            low_latency: backend.low_latency(),
            backend,
            threads: Mutex::new(Vec::new()),
            thread_count: n,
        });
        let handles = (0..n)
            .map(|i| {
                let s = shared.clone();
                std::thread::Builder::new()
                    .name(format!("wts-io-{i}"))
                    .spawn(move || {
                        wts_trace::thread_name(&format!("wts-io-{i}"));
                        if pin {
                            crate::pin_current_thread(cores - 1 - i % cores);
                        }
                        s.backend.serve(&s.queue);
                    })
                    .expect("spawn io thread")
            })
            .collect();
        *shared.threads.lock().unwrap_or_else(|e| e.into_inner()) = handles;
        Io { jobs: jobs.clone(), shared }
    }

    pub fn backend_name(&self) -> &'static str {
        self.shared.backend.name()
    }

    /// Opens a file for reads through the OS cache. Blocks for the open, so
    /// call it from a job, not from the frame thread.
    pub fn open(&self, path: &Path) -> std::io::Result<FileHandle> {
        self.shared.backend.open(path, false)
    }

    /// Opens a file for reads that bypass the OS cache (Windows
    /// `FILE_FLAG_NO_BUFFERING`; the plain open elsewhere). Offsets and
    /// lengths must then be multiples of the disk's sector size; [`IoBuf`]
    /// already is aligned.
    pub fn open_unbuffered(&self, path: &Path) -> std::io::Result<FileHandle> {
        self.shared.backend.open(path, true)
    }

    /// Reads queued or running.
    pub fn in_flight(&self) -> usize {
        self.shared.in_flight.load(Ordering::Relaxed)
    }

    fn submit(&self, file: &FileHandle, offset: u64, len: usize, buf: IoBuf, done: Completion, more: bool) {
        assert!(len <= buf.capacity(), "read of {len} bytes into a {} byte buffer", buf.capacity());
        let depth = self.shared.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        wts_trace::load::io("submit", depth, len);
        if wts_trace::tracy_client::Client::is_connected()
            && let Some(c) = wts_trace::tracy_client::Client::running() {
                c.plot(wts_trace::tracy_client::plot_name!("io reads in flight"), depth as f64);
            }
        let expected = self.shared.low_latency && matches!(done, Completion::Job { .. });
        if expected {
            self.jobs.shared.io_pending.0.fetch_add(1, Ordering::SeqCst);
        }
        let req = ReadRequest { file: file.clone(), offset, len, buf: Some(buf), done: Some(done), queue_depth: Some(self.shared.clone()), expected };
        if self.shared.queue.is_closed() {
            // Dropping the request reports an error to its follow-up.
            return;
        }
        if let Some(req) = self.shared.backend.submit(req, more) {
            self.shared.queue.push(req);
            self.shared.backend.wake();
        }
    }

    /// Reads many ranges of one file in one submit. Each range ends with
    /// its own job named `name` in class `class`, which gets the range's
    /// position in `ranges` and its result. The jobs run in any order.
    ///
    /// This is the call for a sector load that needs many small ranges of
    /// one pack: the I/O ring backend sends the whole batch to the OS with
    /// one system call.
    pub fn read_many_then<I, F>(&self, file: &FileHandle, ranges: I, class: Priority, name: &'static str, f: F)
    where
        I: IntoIterator<Item = ReadRange>,
        F: Fn(usize, ReadDone) + Clone + Send + 'static,
    {
        let mut ranges = ranges.into_iter().enumerate().peekable();
        while let Some((index, r)) = ranges.next() {
            let node = pool::new_node(class as u8, name, FollowUpAt { f: f.clone(), index, done: None }, |node| {
                // SAFETY: run once by the scheduler, after `set` below.
                let p = unsafe { pool::take_payload::<FollowUpAt<F>>(node) };
                (p.f)(p.index, p.done.expect("read result"));
            });
            let set: unsafe fn(*mut JobNode, ReadDone) = |node, done| {
                // SAFETY: called once by `ReadRequest::finish` before the release.
                unsafe { (*pool::payload::<FollowUpAt<F>>(node)).done = Some(done) };
            };
            let done = Completion::Job { jobs: self.jobs.clone(), node: JobRef(node), set };
            self.submit(file, r.offset, r.len, r.buf, done, ranges.peek().is_some());
        }
    }

    /// Reads `len` bytes at `offset` into `buf`, then runs `f` with the
    /// result as a job named `name` in class `class`.
    #[allow(clippy::too_many_arguments)] // a read request: file, range, buffer, class, name, completion
    pub fn read_then<F>(&self, file: &FileHandle, offset: u64, len: usize, buf: IoBuf, class: Priority, name: &'static str, f: F)
    where
        F: FnOnce(ReadDone) + Send + 'static,
    {
        // The job exists now and is queued by the read's completion: its
        // dependency counter starts at one and the I/O thread releases it.
        let node = pool::new_node(class as u8, name, FollowUp { f, done: None }, |node| {
            // SAFETY: run once by the scheduler, after `set` below.
            let p = unsafe { pool::take_payload::<FollowUp<F>>(node) };
            (p.f)(p.done.expect("read result"));
        });
        let set: unsafe fn(*mut JobNode, ReadDone) = |node, done| {
            // SAFETY: called once by `ReadRequest::finish` before the release.
            unsafe { (*pool::payload::<FollowUp<F>>(node)).done = Some(done) };
        };
        self.submit(file, offset, len, buf, Completion::Job { jobs: self.jobs.clone(), node: JobRef(node), set }, false);
    }

    /// Reads `len` bytes at `offset` into `buf`; the handle gives the result.
    pub fn read(&self, file: &FileHandle, offset: u64, len: usize, buf: IoBuf) -> ReadHandle {
        let slot = Arc::new(ReadSlot { value: Mutex::new(None), cv: Condvar::new() });
        self.submit(file, offset, len, buf, Completion::Handle(slot.clone()), false);
        ReadHandle(slot)
    }

    /// Finishes the queued reads and stops the I/O threads.
    pub fn shutdown(&self) {
        self.shared.queue.closed.store(true, Ordering::SeqCst);
        {
            let _g = self.shared.queue.queue.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.queue.cv.notify_all();
        }
        for _ in 0..self.shared.thread_count {
            self.shared.backend.wake();
        }
        let threads = std::mem::take(&mut *self.shared.threads.lock().unwrap_or_else(|e| e.into_inner()));
        for t in threads {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("wts-jobs-io-{tag}-{}.bin", std::process::id()));
        File::create(&p).expect("create").write_all(bytes).expect("write");
        p
    }

    #[test]
    fn reads_reach_follow_up_jobs_and_handles() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let path = temp_file("basic", &data);
        let jobs = Jobs::new(2);
        let io = Io::new(&jobs, 2);
        let file = io.open(&path).expect("open");
        let done = crate::Counter::new(0);
        let bad = Arc::new(AtomicUsize::new(0));
        for i in 0..64usize {
            let offset = (i * 3001) as u64;
            let expect = data[offset as usize..offset as usize + 4096].to_vec();
            let (d, bad) = (done.clone(), bad.clone());
            done.add(1);
            io.read_then(&file, offset, 4096, IoBuf::new(4096), Priority::Streaming, "check read", move |r| {
                let ok = matches!(r.result, Ok(4096)) && r.buf.as_slice() == expect && Jobs::current_priority() == Priority::Streaming;
                if !ok {
                    bad.fetch_add(1, Ordering::SeqCst);
                }
                d.decrement();
            });
        }
        jobs.wait(&done);
        assert_eq!(bad.load(Ordering::SeqCst), 0);
        // A read across the end of the file is short, not an error.
        let r = io.read(&file, data.len() as u64 - 100, 4096, IoBuf::new(4096)).wait();
        assert_eq!(r.result.expect("short read"), 100);
        assert_eq!(r.buf.as_slice(), &data[data.len() - 100..]);
        let r = io.read(&file, data.len() as u64 + 4096, 4096, IoBuf::new(4096)).wait();
        assert_eq!(r.result.expect("read past the end"), 0);
        assert_eq!(io.in_flight(), 0);
        io.shutdown();
        jobs.shutdown();
        let _ = std::fs::remove_file(path);
    }

    fn every_backend() -> Vec<Arc<dyn ReadBackend>> {
        let mut v: Vec<Arc<dyn ReadBackend>> = vec![Arc::new(ThreadedReads)];
        #[cfg(windows)]
        {
            v.push(Arc::new(IocpReads::new().expect("completion port")));
            v.push(Arc::new(IocpReads::with_spin(std::time::Duration::ZERO).expect("completion port")));
            // Not on Windows 10.
            if let Ok(ring) = IoRingReads::new() {
                v.push(Arc::new(ring));
            }
        }
        v
    }

    #[test]
    fn every_backend_reads_batches_reports_errors_and_cancels() {
        let data: Vec<u8> = (0..1_000_000u32).map(|i| (i.wrapping_mul(2246822519) >> 11) as u8).collect();
        let path = temp_file("backends", &data);
        let jobs = Jobs::new(2);
        for backend in every_backend() {
            let io = Io::with_backend(&jobs, 2, false, backend);
            let name = io.backend_name();
            let done = crate::Counter::new(0);
            let bad = Arc::new(AtomicUsize::new(0));
            let seen = Arc::new(AtomicUsize::new(0));
            // A batch on a cached, an unbuffered and a caller-opened file.
            let files = [io.open(&path).expect("open"), io.open_unbuffered(&path).expect("open unbuffered"), FileHandle::from_file(File::open(&path).expect("open"))];
            for file in &files {
                let expect = Arc::new(data.clone());
                let (d, bad, seen) = (done.clone(), bad.clone(), seen.clone());
                done.add(100);
                let ranges = (0..100usize).map(|i| ReadRange { offset: (i * 8192) as u64, len: 4096, buf: IoBuf::new(4096) });
                io.read_many_then(file, ranges, Priority::Background, "batch", move |i, r| {
                    let at = i * 8192;
                    let ok = matches!(r.result, Ok(4096)) && r.offset == at as u64 && r.buf.as_slice() == &expect[at..at + 4096] && Jobs::current_priority() == Priority::Background;
                    if !ok {
                        bad.fetch_add(1, Ordering::SeqCst);
                    }
                    seen.fetch_add(1, Ordering::SeqCst);
                    d.decrement();
                });
            }
            jobs.wait(&done);
            assert_eq!((seen.load(Ordering::SeqCst), bad.load(Ordering::SeqCst)), (300, 0), "{name}");
            // The end of the file: short, then empty, never an error.
            let r = io.read(&files[0], data.len() as u64 - 100, 4096, IoBuf::new(4096)).wait();
            assert_eq!(r.result.expect("short read"), 100, "{name}");
            assert_eq!(r.buf.as_slice(), &data[data.len() - 100..], "{name}");
            let r = io.read(&files[0], data.len() as u64 + 4096, 4096, IoBuf::new(4096)).wait();
            assert_eq!(r.result.expect("read past the end"), 0, "{name}");
            // An OS error reaches the caller: Windows refuses an unbuffered
            // read at an offset that is not a multiple of the sector size.
            #[cfg(windows)]
            {
                let r = io.read(&files[1], 3, 4096, IoBuf::new(4096)).wait();
                assert_eq!(r.result.expect_err("unaligned unbuffered read").raw_os_error(), Some(87), "{name}");
            }
            // Cancelled reads still end, each with data or an error.
            let ended = Arc::new(AtomicUsize::new(0));
            for i in 0..64u64 {
                let (d, ended) = (done.clone(), ended.clone());
                done.add(1);
                io.read_then(&files[1], i * 4096, 4096, IoBuf::new(4096), Priority::Streaming, "cancelled", move |r| {
                    assert!(r.result.is_err() || r.buf.len() == 4096);
                    ended.fetch_add(1, Ordering::SeqCst);
                    d.decrement();
                });
            }
            files[1].cancel_reads();
            jobs.wait(&done);
            assert_eq!(ended.load(Ordering::SeqCst), 64, "{name}");
            assert_eq!(io.in_flight(), 0, "{name}");
            io.shutdown();
            // After shutdown a read ends with an error instead of hanging.
            let r = io.read(&files[0], 0, 4096, IoBuf::new(4096)).wait();
            assert!(r.result.is_err(), "{name}");
        }
        jobs.shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_read_can_gate_a_prepared_job() {
        let path = temp_file("gate", &[7u8; 8192]);
        let jobs = Jobs::new(2);
        let io = Io::new(&jobs, 1);
        let file = io.open(&path).expect("open");
        let done = crate::Counter::new(0);
        let sum = Arc::new(AtomicUsize::new(0));
        let s = sum.clone();
        let mut after = jobs.prepare(Priority::FrameCritical, "after reads", move || {
            assert_eq!(s.load(Ordering::SeqCst), 2 * 7 * 4096);
        });
        after.counted(&done);
        for i in 0..2u64 {
            let token = after.hold();
            let s = sum.clone();
            io.read_then(&file, i * 4096, 4096, IoBuf::new(4096), Priority::Background, "sum", move |r| {
                s.fetch_add(r.buf.as_slice().iter().map(|b| *b as usize).sum(), Ordering::SeqCst);
                token.release();
            });
        }
        after.submit();
        jobs.wait(&done);
        io.shutdown();
        jobs.shutdown();
        let _ = std::fs::remove_file(path);
    }
}
