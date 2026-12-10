//! Windows read backends that keep many reads in flight on one file:
//! [`IocpReads`] (overlapped I/O on a completion port) and [`IoRingReads`]
//! (the Windows 11 I/O ring).
//!
//! Both start a read on the thread that submits it. The first I/O thread
//! takes completions and queues the follow-up jobs; the other I/O threads
//! do blocking reads for files the backend did not open itself. Each read
//! in flight owns one pooled [`Op`], so steady state allocates nothing.
//!
//! Waking a sleeping thread costs from 10 us to a few hundred (measured on
//! this project's benchmark PC, where idle cores sleep deeply), far more
//! than the work a completion needs. So while reads are in flight the
//! completion thread polls instead of sleeping, for at most [`DEFAULT_SPIN`]
//! after the last event; with no reads in flight it sleeps at once.
//!
//! Microsoft documentation used:
//! - Synchronous and asynchronous I/O (a handle opened without
//!   `FILE_FLAG_OVERLAPPED` runs one request at a time):
//!   <https://learn.microsoft.com/windows/win32/fileio/synchronous-and-asynchronous-i-o>
//! - I/O completion ports:
//!   <https://learn.microsoft.com/windows/win32/fileio/i-o-completion-ports>
//! - `CreateIoCompletionPort`:
//!   <https://learn.microsoft.com/windows/win32/api/ioapiset/nf-ioapiset-createiocompletionport>
//! - `GetQueuedCompletionStatusEx`:
//!   <https://learn.microsoft.com/windows/win32/api/ioapiset/nf-ioapiset-getqueuedcompletionstatusex>
//! - `ReadFile` with an `OVERLAPPED`:
//!   <https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-readfile>
//! - `SetFileCompletionNotificationModes`
//!   (`FILE_SKIP_COMPLETION_PORT_ON_SUCCESS`):
//!   <https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-setfilecompletionnotificationmodes>
//! - `CancelIoEx`:
//!   <https://learn.microsoft.com/windows/win32/api/ioapiset/nf-ioapiset-cancelioex>
//! - `ReOpenFile`:
//!   <https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-reopenfile>
//! - File buffering (alignment rules of `FILE_FLAG_NO_BUFFERING`):
//!   <https://learn.microsoft.com/windows/win32/fileio/file-buffering>
//! - I/O ring (`ioringapi.h`): `CreateIoRing`, `BuildIoRingReadFile`,
//!   `SubmitIoRing`, `PopIoRingCompletion`, `SetIoRingCompletionEvent`,
//!   `QueryIoRingCapabilities`:
//!   <https://learn.microsoft.com/windows/win32/api/ioringapi/>

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_HANDLE_EOF, ERROR_IO_PENDING, GENERIC_READ, GetLastError, HANDLE, INVALID_HANDLE_VALUE, RtlNtStatusToDosError, STATUS_END_OF_FILE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, HIORING, IORING_BUFFER_REF, IORING_BUFFER_REF_0,
    IORING_CAPABILITIES, IORING_CQE, IORING_CREATE_FLAGS, IORING_HANDLE_REF, IORING_HANDLE_REF_0, IORING_REF_RAW, IORING_VERSION_3, ReOpenFile, ReadFile,
    SetFileCompletionNotificationModes,
};
use windows_sys::Win32::System::IO::{CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatusEx, OVERLAPPED, OVERLAPPED_ENTRY, PostQueuedCompletionStatus};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};

use super::{FileHandle, ReadBackend, ReadQueue, ReadRequest, serve_blocking};

/// `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS | FILE_SKIP_SET_EVENT_ON_HANDLE`.
const SKIP_PORT_AND_EVENT: u8 = 1 | 2;
/// `IORING_E_SUBMISSION_QUEUE_FULL`.
const SUBMISSION_QUEUE_FULL: i32 = 0x8046_0002_u32 as i32;
/// How long an I/O thread waits per round once the queue is closed.
const CLOSING_WAIT_MS: u32 = 2;

/// How long the completion thread keeps polling after the last event while
/// reads are in flight. Longer than one 256 KB read takes on an NVMe disk.
pub const DEFAULT_SPIN: Duration = Duration::from_micros(400);

static NEXT_BACKEND: AtomicUsize = AtomicUsize::new(1);

/// What both backends share: who takes completions, and whether that thread
/// polls or sleeps.
struct Poller {
    spin: Duration,
    /// The first `serve` call takes completions.
    taken: AtomicBool,
    /// I/O threads doing blocking reads from the queue.
    blockers: AtomicUsize,
    /// The completion thread sleeps and wants a wake-up.
    asleep: AtomicBool,
    /// Reads the backend started itself and has not completed.
    in_flight: AtomicUsize,
    /// Requests handed to the queue and not yet taken off it.
    queued: AtomicUsize,
}

impl Poller {
    fn new(spin: Duration) -> Self {
        Poller {
            spin,
            taken: AtomicBool::new(false),
            blockers: AtomicUsize::new(0),
            asleep: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            queued: AtomicUsize::new(0),
        }
    }

    /// True for the thread that takes completions. Every other thread does
    /// the blocking reads and gets false when the queue is closed and empty.
    fn claim(&self, queue: &ReadQueue) -> bool {
        if !self.taken.swap(true, Ordering::SeqCst) {
            return true;
        }
        self.blockers.fetch_add(1, Ordering::SeqCst);
        while let Some(req) = queue.pop() {
            self.queued.fetch_sub(1, Ordering::SeqCst);
            serve_blocking(req);
        }
        false
    }

    /// Hands a request to the queue (the caller returns it from `submit`).
    fn to_queue(&self, req: ReadRequest) -> Option<ReadRequest> {
        self.queued.fetch_add(1, Ordering::SeqCst);
        Some(req)
    }

    /// Whether to poll again instead of sleeping: for a short time after
    /// every event, and up to `spin` while something is pending.
    fn keep_polling(&self, last_event: Instant) -> bool {
        if self.spin.is_zero() {
            return false;
        }
        let idle = last_event.elapsed();
        idle < self.spin / 8 || (idle < self.spin && self.in_flight.load(Ordering::SeqCst) + self.queued.load(Ordering::SeqCst) > 0)
    }

    /// True if a submit should wake the completion thread now, so it is
    /// polling by the time the read completes.
    fn wake_for_submit(&self) -> bool {
        !self.spin.is_zero() && self.wake_needed()
    }

    /// True if the completion thread sleeps; the caller then wakes it.
    fn wake_needed(&self) -> bool {
        self.asleep.load(Ordering::SeqCst) && self.asleep.swap(false, Ordering::SeqCst)
    }

    /// Whether the completion thread should do a queued blocking read
    /// itself: only while none of its own reads are in flight (a blocking
    /// read could hold their completions up), or when nobody else will.
    fn may_serve(&self, queue: &ReadQueue) -> bool {
        self.queued.load(Ordering::SeqCst) > 0 && (self.in_flight.load(Ordering::SeqCst) == 0 || self.blockers.load(Ordering::SeqCst) == 0 || queue.is_closed())
    }

    /// Does one queued blocking read on the completion thread if it should.
    fn serve_one(&self, queue: &ReadQueue) -> bool {
        if self.may_serve(queue)
            && let Some(req) = queue.try_pop() {
                self.queued.fetch_sub(1, Ordering::SeqCst);
                serve_blocking(req);
                return true;
            }
        false
    }

    /// Marks the completion thread as asleep. False if something changed
    /// in between that it must look at first (`closed` is what it last saw).
    fn sleep(&self, queue: &ReadQueue, closed: bool) -> bool {
        self.asleep.store(true, Ordering::SeqCst);
        if queue.is_closed() != closed || self.may_serve(queue) {
            self.asleep.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }
}

/// The handle a backend reads through: opened with `FILE_FLAG_OVERLAPPED`
/// and tied to the backend that opened it.
pub(super) struct NativeFile {
    file: File,
    /// The backend that opened the file; another backend reads it through
    /// the blocking path instead.
    owner: usize,
    /// A read that finishes inside `ReadFile` queues no completion packet.
    inline: bool,
    unbuffered: bool,
}

impl NativeFile {
    fn open(path: &Path, unbuffered: bool, owner: usize) -> std::io::Result<Self> {
        let mut o = std::fs::OpenOptions::new();
        o.read(true).custom_flags(FILE_FLAG_OVERLAPPED | if unbuffered { FILE_FLAG_NO_BUFFERING } else { 0 });
        Ok(NativeFile { file: o.open(path)?, owner, inline: false, unbuffered })
    }

    fn handle(&self) -> HANDLE {
        self.file.as_raw_handle() as HANDLE
    }

    /// A second, synchronous handle to the same file, for blocking reads.
    pub(super) fn reopen_sync(&self) -> std::io::Result<File> {
        let flags = if self.unbuffered { FILE_FLAG_NO_BUFFERING } else { 0 };
        // SAFETY: the handle is open for the life of `self`.
        let h = unsafe { ReOpenFile(self.handle(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, flags) };
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: a fresh handle that nothing else owns.
        Ok(unsafe { File::from_raw_handle(h as _) })
    }

    /// Asks the OS to cancel every read in flight on this handle. Each one
    /// still completes, most with `ERROR_OPERATION_ABORTED`.
    pub(super) fn cancel(&self) {
        // SAFETY: the handle is open; a null OVERLAPPED means all requests.
        unsafe { CancelIoEx(self.handle(), null()) };
    }
}

/// One read in flight. The `OVERLAPPED` is first so its address is the
/// address of the `Op`.
#[repr(C)]
struct Op {
    ov: OVERLAPPED,
    req: Option<ReadRequest>,
}

/// Free [`Op`]s. Grows to the highest number of reads ever in flight and
/// then stops allocating.
struct OpPool {
    free: Mutex<Vec<*mut Op>>,
}

impl OpPool {
    fn new() -> Self {
        let mut free = Vec::with_capacity(4096);
        for _ in 0..256 {
            free.push(Self::fresh());
        }
        OpPool { free: Mutex::new(free) }
    }

    fn fresh() -> *mut Op {
        // SAFETY: an all-zero OVERLAPPED is its documented starting state.
        Box::into_raw(Box::new(Op { ov: unsafe { std::mem::zeroed() }, req: None }))
    }

    /// An `Op` holding `req`, set to read at the request's offset. Returns
    /// the buffer pointer and length too.
    fn start(&self, mut req: ReadRequest) -> (*mut Op, *mut u8, u32) {
        let op = self.free.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_else(Self::fresh);
        let offset = req.offset();
        let buf = req.buf_mut();
        let (ptr, len) = (buf.as_mut_ptr(), buf.len() as u32);
        // SAFETY: the pool hands each `Op` to one owner at a time.
        unsafe {
            (*op).ov = std::mem::zeroed();
            (*op).ov.Anonymous.Anonymous.Offset = offset as u32;
            (*op).ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
            (*op).req = Some(req);
        }
        (op, ptr, len)
    }

    /// Takes the request back out and frees the `Op`.
    ///
    /// # Safety
    /// `op` came from [`OpPool::start`] and its read is over.
    unsafe fn end(&self, op: *mut Op) -> ReadRequest {
        // SAFETY: per the contract the caller is the only owner.
        let req = unsafe { (*op).req.take() }.expect("op without a request");
        self.free.lock().unwrap_or_else(|e| e.into_inner()).push(op);
        req
    }
}

impl Drop for OpPool {
    fn drop(&mut self) {
        for op in self.free.get_mut().unwrap_or_else(|e| e.into_inner()).drain(..) {
            // SAFETY: made by `Box::into_raw` in `fresh`.
            drop(unsafe { Box::from_raw(op) });
        }
    }
}

fn too_long(req: ReadRequest) {
    req.complete(Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "one read is limited to 4 GiB")));
}

/// Overlapped reads on an I/O completion port. The default on Windows.
///
/// A read starts on the submitting thread with `ReadFile` and an
/// `OVERLAPPED`, so any number of reads run at once on one handle. A read the
/// OS can answer on the spot (data in the file cache) completes right there;
/// the rest complete on an I/O thread waiting in
/// `GetQueuedCompletionStatusEx`. Either way the follow-up job is queued in
/// the caller's priority class.
///
/// Made for unbuffered files. A read through the OS cache works the same way
/// but did not complete on the spot in the benchmark even with the data in
/// the cache: it cost about 105 us more than a blocking read at queue depth
/// 1, and still reached 118,000 4 KB reads/s at depth 32. Sending cached
/// files to blocking reads on the I/O threads instead measured worse at
/// depth (11,000 to 20,000 reads/s), so they stay on this path.
pub struct IocpReads {
    port: HANDLE,
    id: usize,
    pool: OpPool,
    poller: Poller,
}

// SAFETY: the port handle is thread-safe and the pool is behind a mutex.
unsafe impl Send for IocpReads {}
unsafe impl Sync for IocpReads {}

impl IocpReads {
    pub fn new() -> std::io::Result<Self> {
        Self::with_spin(DEFAULT_SPIN)
    }

    /// As [`IocpReads::new`], with the polling time chosen by the caller.
    /// Zero means the completion thread always sleeps between completions.
    pub fn with_spin(spin: Duration) -> std::io::Result<Self> {
        // SAFETY: creates a new port not tied to any file.
        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 0) };
        if port.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(IocpReads { port, id: NEXT_BACKEND.fetch_add(1, Ordering::Relaxed), pool: OpPool::new(), poller: Poller::new(spin) })
    }

    /// Wakes the completion thread out of its wait.
    fn post(&self) {
        // SAFETY: the port is open. A null OVERLAPPED marks a wake-up.
        unsafe { PostQueuedCompletionStatus(self.port, 0, 0, null()) };
    }

    /// # Safety
    /// `op` is a started read that is over.
    unsafe fn finish(&self, op: *mut Op, result: std::io::Result<usize>) {
        // SAFETY: passed on from the caller.
        let req = unsafe { self.pool.end(op) };
        req.complete(result);
        self.poller.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for IocpReads {
    fn drop(&mut self) {
        // SAFETY: the port is ours; files tied to it keep working without it.
        unsafe { CloseHandle(self.port) };
    }
}

impl ReadBackend for IocpReads {
    fn name(&self) -> &'static str {
        if self.poller.spin.is_zero() { "overlapped + completion port, no polling" } else { "overlapped + completion port" }
    }

    fn low_latency(&self) -> bool {
        !self.poller.spin.is_zero()
    }

    fn open(&self, path: &Path, unbuffered: bool) -> std::io::Result<FileHandle> {
        let mut native = NativeFile::open(path, unbuffered, self.id)?;
        // SAFETY: both handles are open.
        if unsafe { CreateIoCompletionPort(native.handle(), self.port, 1, 0) }.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the handle is open.
        native.inline = unsafe { SetFileCompletionNotificationModes(native.handle(), SKIP_PORT_AND_EVENT) } != 0;
        Ok(FileHandle::from_native(native))
    }

    fn submit(&self, req: ReadRequest, _more: bool) -> Option<ReadRequest> {
        let (handle, inline) = match req.file.native() {
            Some(n) if n.owner == self.id => (n.handle(), n.inline),
            _ => return self.poller.to_queue(req),
        };
        if req.len() > u32::MAX as usize {
            too_long(req);
            return None;
        }
        self.poller.in_flight.fetch_add(1, Ordering::SeqCst);
        let (op, ptr, len) = self.pool.start(req);
        if self.poller.wake_for_submit() {
            self.post();
        }
        // SAFETY: the `Op` keeps the file, the buffer and the OVERLAPPED
        // alive until the completion is taken. After a pending return the
        // `Op` belongs to the completion thread and is not touched here.
        unsafe {
            if ReadFile(handle, ptr, len, null_mut(), &raw mut (*op).ov) != 0 {
                if inline {
                    let n = (*op).ov.InternalHigh;
                    self.finish(op, Ok(n));
                }
            } else {
                match GetLastError() {
                    ERROR_IO_PENDING => {}
                    ERROR_HANDLE_EOF => self.finish(op, Ok(0)),
                    e => self.finish(op, Err(std::io::Error::from_raw_os_error(e as i32))),
                }
            }
        }
        None
    }

    fn wake(&self) {
        if self.poller.wake_needed() {
            self.post();
        }
    }

    fn serve(&self, queue: &ReadQueue) {
        if !self.poller.claim(queue) {
            return;
        }
        // SAFETY: plain data the OS fills in.
        let mut entries: [OVERLAPPED_ENTRY; 64] = unsafe { std::mem::zeroed() };
        let mut last_event = Instant::now();
        loop {
            if self.poller.serve_one(queue) {
                last_event = Instant::now();
                continue;
            }
            let closed = queue.is_closed();
            let poll = self.poller.keep_polling(last_event);
            let wait = if poll {
                0
            } else if closed {
                CLOSING_WAIT_MS
            } else {
                INFINITE
            };
            if !poll && !self.poller.sleep(queue, closed) {
                continue;
            }
            let mut n = 0u32;
            // SAFETY: `entries` has room for 64 entries.
            let got = unsafe { GetQueuedCompletionStatusEx(self.port, entries.as_mut_ptr(), entries.len() as u32, &mut n, wait, 0) } != 0;
            if !poll {
                self.poller.asleep.store(false, Ordering::SeqCst);
                last_event = Instant::now();
            }
            if !got {
                for _ in 0..8 {
                    std::hint::spin_loop();
                }
            } else {
                let _span = crate::job_span("io completions");
                for e in &entries[..n as usize] {
                    if e.lpOverlapped.is_null() {
                        // A wake-up; the top of the loop looks at the queue.
                        continue;
                    }
                    last_event = Instant::now();
                    let op = e.lpOverlapped as *mut Op;
                    // SAFETY: every non-null packet on this port is an `Op`
                    // whose read just ended.
                    unsafe {
                        let status = (*op).ov.Internal as i32;
                        let result = if status >= 0 || status == STATUS_END_OF_FILE {
                            Ok(e.dwNumberOfBytesTransferred as usize)
                        } else {
                            Err(std::io::Error::from_raw_os_error(RtlNtStatusToDosError(status) as i32))
                        };
                        self.finish(op, result);
                    }
                }
            }
            if queue.is_closed() && !self.poller.may_serve(queue) && self.poller.in_flight.load(Ordering::SeqCst) == 0 {
                return;
            }
        }
    }
}

type CreateIoRingFn = unsafe extern "system" fn(i32, IORING_CREATE_FLAGS, u32, u32, *mut HIORING) -> i32;
type CloseIoRingFn = unsafe extern "system" fn(HIORING) -> i32;
type BuildReadFn = unsafe extern "system" fn(HIORING, IORING_HANDLE_REF, IORING_BUFFER_REF, u32, u64, usize, i32) -> i32;
type SubmitFn = unsafe extern "system" fn(HIORING, u32, u32, *mut u32) -> i32;
type PopFn = unsafe extern "system" fn(HIORING, *mut IORING_CQE) -> i32;
type SetEventFn = unsafe extern "system" fn(HIORING, HANDLE) -> i32;
type QueryFn = unsafe extern "system" fn(*mut IORING_CAPABILITIES) -> i32;

/// The I/O ring functions, looked up at run time: they do not exist before
/// Windows 11, and a normal import would stop the program from starting on
/// Windows 10.
#[derive(Clone, Copy)]
struct RingApi {
    create: CreateIoRingFn,
    close: CloseIoRingFn,
    build_read: BuildReadFn,
    submit: SubmitFn,
    pop: PopFn,
    set_event: SetEventFn,
    query: QueryFn,
}

impl RingApi {
    fn load() -> Option<Self> {
        // SAFETY: KernelBase is loaded in every process; each name is looked
        // up before use and cast to the signature in `ioringapi.h`.
        unsafe {
            let module = GetModuleHandleA(c"kernelbase.dll".as_ptr().cast());
            if module.is_null() {
                return None;
            }
            macro_rules! get {
                ($name:literal, $ty:ty) => {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(GetProcAddress(module, $name.as_ptr().cast())?)
                };
            }
            Some(RingApi {
                create: get!(c"CreateIoRing", CreateIoRingFn),
                close: get!(c"CloseIoRing", CloseIoRingFn),
                build_read: get!(c"BuildIoRingReadFile", BuildReadFn),
                submit: get!(c"SubmitIoRing", SubmitFn),
                pop: get!(c"PopIoRingCompletion", PopFn),
                set_event: get!(c"SetIoRingCompletionEvent", SetEventFn),
                query: get!(c"QueryIoRingCapabilities", QueryFn),
            })
        }
    }
}

fn hresult(hr: i32, what: &str) -> std::io::Error {
    std::io::Error::other(format!("{what} failed: HRESULT {:#010x}", hr as u32))
}

/// The result of one ring read from its completion entry.
fn ring_result(cqe: &IORING_CQE) -> std::io::Result<usize> {
    let hr = cqe.ResultCode as u32;
    let win32_eof = 0x8007_0000 | ERROR_HANDLE_EOF;
    let nt_eof = 0x1000_0000 | STATUS_END_OF_FILE as u32;
    if cqe.ResultCode >= 0 || hr == win32_eof || hr == nt_eof {
        Ok(cqe.Information)
    } else if hr >> 16 == 0x8007 {
        Err(std::io::Error::from_raw_os_error((hr & 0xFFFF) as i32))
    } else if hr & 0x1000_0000 != 0 {
        // SAFETY: a pure function.
        Err(std::io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError((hr & !0x1000_0000) as i32) } as i32))
    } else {
        Err(hresult(cqe.ResultCode, "ring read"))
    }
}

struct Ring(HIORING);

/// Reads through a Windows I/O ring (Windows 11 and later; `new` fails
/// elsewhere).
///
/// The ring's queues are not thread-safe, so a mutex guards them. A submit
/// builds its entries and makes one `SubmitIoRing` call under that lock, so a
/// batch of ranges costs one system call. The completion thread pops
/// finished reads, and sleeps on the ring's completion event when it is not
/// polling.
pub struct IoRingReads {
    api: RingApi,
    ring: Mutex<Ring>,
    /// Set by the OS when a completion lands in an empty completion queue.
    done_event: HANDLE,
    /// Set by [`ReadBackend::wake`].
    wake_event: HANDLE,
    id: usize,
    pool: OpPool,
    poller: Poller,
    /// Most reads in flight; past it reads take the blocking path, so the
    /// completion queue cannot overflow.
    limit: usize,
}

// SAFETY: the ring is only used under its mutex; events are thread-safe.
unsafe impl Send for IoRingReads {}
unsafe impl Sync for IoRingReads {}

impl IoRingReads {
    pub fn new() -> std::io::Result<Self> {
        Self::with_spin(DEFAULT_SPIN)
    }

    /// As [`IoRingReads::new`], with the polling time chosen by the caller.
    pub fn with_spin(spin: Duration) -> std::io::Result<Self> {
        let api = RingApi::load().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Unsupported, "this Windows has no I/O ring"))?;
        // SAFETY: out-pointers are valid; handles are checked before use.
        unsafe {
            let mut caps: IORING_CAPABILITIES = std::mem::zeroed();
            let hr = (api.query)(&mut caps);
            if hr < 0 {
                return Err(hresult(hr, "QueryIoRingCapabilities"));
            }
            let cq = caps.MaxCompletionQueueSize.min(4096);
            let sq = caps.MaxSubmissionQueueSize.min(1024);
            let mut ring: HIORING = null_mut();
            let hr = (api.create)(caps.MaxVersion.min(IORING_VERSION_3), IORING_CREATE_FLAGS::default(), sq, cq, &mut ring);
            if hr < 0 {
                return Err(hresult(hr, "CreateIoRing"));
            }
            let done_event = CreateEventW(null(), 0, 0, null());
            let wake_event = CreateEventW(null(), 0, 0, null());
            let hr = if done_event.is_null() || wake_event.is_null() { -1 } else { (api.set_event)(ring, done_event) };
            if hr < 0 {
                (api.close)(ring);
                for e in [done_event, wake_event] {
                    if !e.is_null() {
                        CloseHandle(e);
                    }
                }
                return Err(hresult(hr, "SetIoRingCompletionEvent"));
            }
            Ok(IoRingReads {
                api,
                ring: Mutex::new(Ring(ring)),
                done_event,
                wake_event,
                id: NEXT_BACKEND.fetch_add(1, Ordering::Relaxed),
                pool: OpPool::new(),
                poller: Poller::new(spin),
                limit: cq as usize / 2,
            })
        }
    }

    /// Wakes the completion thread out of its wait.
    fn post(&self) {
        // SAFETY: the event is open.
        unsafe { SetEvent(self.wake_event) };
    }

    /// Pops up to `out.len()` completions. Call with the ring locked.
    fn pop(&self, ring: &Ring, out: &mut [IORING_CQE]) -> usize {
        let mut n = 0;
        // SAFETY: the ring is locked by the caller; S_OK (0) means an entry.
        while n < out.len() && unsafe { (self.api.pop)(ring.0, &mut out[n]) } == 0 {
            n += 1;
        }
        n
    }

    fn finish_all(&self, cqes: &[IORING_CQE]) {
        for cqe in cqes {
            // SAFETY: the user data of every entry is an `Op` whose read ended.
            let req = unsafe { self.pool.end(cqe.UserData as *mut Op) };
            req.complete(ring_result(cqe));
            self.poller.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for IoRingReads {
    fn drop(&mut self) {
        // SAFETY: all three are ours and no thread uses them any more.
        unsafe {
            (self.api.close)(self.ring.get_mut().unwrap_or_else(|e| e.into_inner()).0);
            CloseHandle(self.done_event);
            CloseHandle(self.wake_event);
        }
    }
}

impl ReadBackend for IoRingReads {
    fn name(&self) -> &'static str {
        "I/O ring"
    }

    fn low_latency(&self) -> bool {
        !self.poller.spin.is_zero()
    }

    fn open(&self, path: &Path, unbuffered: bool) -> std::io::Result<FileHandle> {
        Ok(FileHandle::from_native(NativeFile::open(path, unbuffered, self.id)?))
    }

    fn submit(&self, req: ReadRequest, more: bool) -> Option<ReadRequest> {
        let handle = match req.file.native() {
            Some(n) if n.owner == self.id => n.handle(),
            _ => return self.poller.to_queue(req),
        };
        if req.len() > u32::MAX as usize {
            too_long(req);
            return None;
        }
        if self.poller.in_flight.fetch_add(1, Ordering::SeqCst) >= self.limit {
            self.poller.in_flight.fetch_sub(1, Ordering::SeqCst);
            return self.poller.to_queue(req);
        }
        let offset = req.offset();
        let (op, ptr, len) = self.pool.start(req);
        let file = IORING_HANDLE_REF { Kind: IORING_REF_RAW, Handle: IORING_HANDLE_REF_0 { Handle: handle } };
        let data = IORING_BUFFER_REF { Kind: IORING_REF_RAW, Buffer: IORING_BUFFER_REF_0 { Address: ptr as *mut c_void } };
        let mut cqes = [IORING_CQE::default(); 16];
        let mut submitted = 0u32;
        let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the ring is locked; the `Op` keeps file and buffer alive.
        let (hr, done) = unsafe {
            let mut hr = (self.api.build_read)(ring.0, file, data, len, offset, op as usize, 0);
            if hr == SUBMISSION_QUEUE_FULL {
                (self.api.submit)(ring.0, 0, 0, &mut submitted);
                hr = (self.api.build_read)(ring.0, file, data, len, offset, op as usize, 0);
            }
            if hr >= 0 && !more {
                (self.api.submit)(ring.0, 0, 0, &mut submitted);
            }
            // Reads the OS answered during the submit (cached data) are
            // taken here, without a trip through an I/O thread.
            (hr, if more { 0 } else { self.pop(&ring, &mut cqes) })
        };
        drop(ring);
        if hr < 0 {
            // SAFETY: the entry was never queued, so the `Op` is still ours.
            let req = unsafe { self.pool.end(op) };
            self.poller.in_flight.fetch_sub(1, Ordering::SeqCst);
            req.complete(Err(hresult(hr, "BuildIoRingReadFile")));
        }
        self.finish_all(&cqes[..done]);
        if done == cqes.len() || (!more && self.poller.wake_for_submit()) {
            // More completions may wait, and the OS sets the event only when
            // one lands in an empty queue: hand over to the completion thread.
            self.poller.asleep.store(false, Ordering::SeqCst);
            self.post();
        }
        None
    }

    fn wake(&self) {
        if self.poller.wake_needed() {
            self.post();
        }
    }

    fn serve(&self, queue: &ReadQueue) {
        if !self.poller.claim(queue) {
            return;
        }
        let events = [self.done_event, self.wake_event];
        let mut cqes = [IORING_CQE::default(); 64];
        let mut last_event = Instant::now();
        loop {
            let n = {
                let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
                self.pop(&ring, &mut cqes)
            };
            if n > 0 {
                let _span = crate::job_span("io completions");
                self.finish_all(&cqes[..n]);
                last_event = Instant::now();
                continue;
            }
            if self.poller.serve_one(queue) {
                last_event = Instant::now();
                continue;
            }
            if self.poller.keep_polling(last_event) {
                for _ in 0..8 {
                    std::hint::spin_loop();
                }
                continue;
            }
            let closed = queue.is_closed();
            if closed && self.poller.in_flight.load(Ordering::SeqCst) == 0 {
                return;
            }
            if !self.poller.sleep(queue, closed) {
                continue;
            }
            let wait = if closed { CLOSING_WAIT_MS } else { INFINITE };
            // SAFETY: two open events.
            unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, wait) };
            self.poller.asleep.store(false, Ordering::SeqCst);
            last_event = Instant::now();
        }
    }
}
