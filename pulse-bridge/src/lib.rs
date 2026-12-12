//! Encore's `libpulse.so.0`: the part of PulseAudio's asynchronous API that
//! Soloist uses (its threaded main loop, a context, playback streams, their
//! timing and volume), with no PulseAudio behind it. A playback stream
//! connects to Encore's socket ([`wire`]) and sends its samples there as
//! signed 16-bit, at the stream's volume; Encore plays them through Matte's
//! audio stream.
//!
//! Found through `LD_LIBRARY_PATH` by the Soloist process only. The
//! callbacks run on the main loop's thread with its lock held, as with
//! PulseAudio, and the objects are reference counted the same way.

#![allow(non_camel_case_types, clippy::missing_safety_doc)]

pub mod wire;

use std::cell::UnsafeCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use wire::Frame;

// --- PulseAudio's types, as laid out in its headers -----------------------

pub const PA_CHANNELS_MAX: usize = 32;
pub const PA_VOLUME_NORM: u32 = 0x10000;
const TARGET_DEFAULT_US: u64 = 200_000;
const TARGET_MIN_US: u64 = 50_000;
const TARGET_MAX_US: u64 = 250_000;

fn target_bytes(rate: u32, frame: u64, requested: Option<u64>) -> u32 {
    let from = |us: u64| us * rate as u64 / 1_000_000 * frame;
    requested.unwrap_or(from(TARGET_DEFAULT_US)).clamp(from(TARGET_MIN_US), from(TARGET_MAX_US)).min(u32::MAX as u64) as u32
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct pa_sample_spec {
    pub format: c_int,
    pub rate: u32,
    pub channels: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct pa_channel_map {
    pub channels: u8,
    pub map: [c_int; PA_CHANNELS_MAX],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct pa_cvolume {
    pub channels: u8,
    pub values: [u32; PA_CHANNELS_MAX],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct pa_buffer_attr {
    pub maxlength: u32,
    pub tlength: u32,
    pub prebuf: u32,
    pub minreq: u32,
    pub fragsize: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct timeval {
    pub tv_sec: libc::time_t,
    pub tv_usec: libc::suseconds_t,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct pa_timing_info {
    pub timestamp: timeval,
    pub synchronized_clocks: c_int,
    pub sink_usec: u64,
    pub source_usec: u64,
    pub transport_usec: u64,
    pub playing: c_int,
    pub write_index_corrupt: c_int,
    pub write_index: i64,
    pub read_index_corrupt: c_int,
    pub read_index: i64,
    pub configured_sink_usec: u64,
    pub configured_source_usec: u64,
    pub since_underrun: i64,
}

#[repr(C)]
pub struct pa_sink_input_info {
    pub index: u32,
    pub name: *const c_char,
    pub owner_module: u32,
    pub client: u32,
    pub sink: u32,
    pub sample_spec: pa_sample_spec,
    pub channel_map: pa_channel_map,
    pub volume: pa_cvolume,
    pub buffer_usec: u64,
    pub sink_usec: u64,
    pub resample_method: *const c_char,
    pub driver: *const c_char,
    pub mute: c_int,
    pub proplist: *mut c_void,
    pub corked: c_int,
    pub has_volume: c_int,
    pub volume_writable: c_int,
    pub format: *mut c_void,
}

// Sample formats.
pub const PA_SAMPLE_U8: c_int = 0;
pub const PA_SAMPLE_S16LE: c_int = 3;
pub const PA_SAMPLE_FLOAT32LE: c_int = 5;
pub const PA_SAMPLE_S32LE: c_int = 7;
pub const PA_SAMPLE_S24LE: c_int = 9;
pub const PA_SAMPLE_S24_32LE: c_int = 11;

// Context states.
pub const PA_CONTEXT_UNCONNECTED: c_int = 0;
pub const PA_CONTEXT_CONNECTING: c_int = 1;
pub const PA_CONTEXT_AUTHORIZING: c_int = 2;
pub const PA_CONTEXT_SETTING_NAME: c_int = 3;
pub const PA_CONTEXT_READY: c_int = 4;
pub const PA_CONTEXT_FAILED: c_int = 5;
pub const PA_CONTEXT_TERMINATED: c_int = 6;

// Stream states.
pub const PA_STREAM_UNCONNECTED: c_int = 0;
pub const PA_STREAM_CREATING: c_int = 1;
pub const PA_STREAM_READY: c_int = 2;
pub const PA_STREAM_FAILED: c_int = 3;
pub const PA_STREAM_TERMINATED: c_int = 4;

pub const PA_STREAM_START_CORKED: c_int = 0x0001;

// Operation states.
pub const PA_OPERATION_RUNNING: c_int = 0;
pub const PA_OPERATION_DONE: c_int = 1;

// Errors.
pub const PA_OK: c_int = 0;
pub const PA_ERR_INVALID: c_int = 3;
pub const PA_ERR_CONNECTIONREFUSED: c_int = 6;
pub const PA_ERR_NOENTITY: c_int = 5;
pub const PA_ERR_NOTSUPPORTED: c_int = 19;

// Subscriptions.
pub const PA_SUBSCRIPTION_MASK_SINK_INPUT: u32 = 0x0004;
pub const PA_SUBSCRIPTION_EVENT_SINK_INPUT: u32 = 0x0002;
pub const PA_SUBSCRIPTION_EVENT_CHANGE: u32 = 0x0010;

pub type pa_context_notify_cb_t = Option<unsafe extern "C" fn(*mut pa_context, *mut c_void)>;
pub type pa_context_success_cb_t = Option<unsafe extern "C" fn(*mut pa_context, c_int, *mut c_void)>;
pub type pa_context_subscribe_cb_t = Option<unsafe extern "C" fn(*mut pa_context, u32, u32, *mut c_void)>;
pub type pa_sink_input_info_cb_t = Option<unsafe extern "C" fn(*mut pa_context, *const pa_sink_input_info, c_int, *mut c_void)>;
pub type pa_stream_notify_cb_t = Option<unsafe extern "C" fn(*mut pa_stream, *mut c_void)>;
pub type pa_stream_success_cb_t = Option<unsafe extern "C" fn(*mut pa_stream, c_int, *mut c_void)>;
pub type pa_free_cb_t = Option<unsafe extern "C" fn(*mut c_void)>;

/// A raw pointer that may cross threads: what it points to is guarded by
/// the main loop's lock, as in PulseAudio.
struct P<T>(*mut T);
impl<T> Clone for P<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for P<T> {}
unsafe impl<T> Send for P<T> {}
unsafe impl<T> Sync for P<T> {}

type Job = Box<dyn FnOnce() + Send>;

/// A stream's callback and its userdata.
type Slot = Mutex<(pa_stream_notify_cb_t, P<c_void>)>;
/// Which of a stream's callbacks.
type Which = fn(&pa_stream) -> &Slot;

// --- The threaded main loop -------------------------------------------------

/// The main loop's work, shared with the threads that post to it (a
/// stream's sender may outlive the loop: what it posts then is dropped).
#[derive(Default)]
struct Jobs {
    queue: Mutex<VecDeque<Job>>,
    wake: Condvar,
    running: AtomicBool,
}

impl Jobs {
    fn post(&self, job: Job) {
        self.queue.lock().unwrap().push_back(job);
        self.wake.notify_all();
    }
}

/// `m`'s jobs; `m` must be a live main loop.
unsafe fn jobs_of<'a>(m: *mut pa_threaded_mainloop) -> &'a Arc<Jobs> {
    &(*m).jobs
}

pub struct pa_threaded_mainloop {
    mutex: UnsafeCell<libc::pthread_mutex_t>,
    cond: UnsafeCell<libc::pthread_cond_t>,
    jobs: Arc<Jobs>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// What `get_api` hands out: PulseAudio's `pa_mainloop_api`, whose first
    /// field is its userdata; the rest is never called by Soloist.
    api: Box<[usize; 16]>,
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_new() -> *mut pa_threaded_mainloop {
    let m = Box::into_raw(Box::new(pa_threaded_mainloop {
        mutex: UnsafeCell::new(std::mem::zeroed()),
        cond: UnsafeCell::new(std::mem::zeroed()),
        jobs: Arc::default(),
        thread: Mutex::new(None),
        api: Box::new([0; 16]),
    }));
    let mut attr: libc::pthread_mutexattr_t = std::mem::zeroed();
    libc::pthread_mutexattr_init(&mut attr);
    libc::pthread_mutexattr_settype(&mut attr, libc::PTHREAD_MUTEX_RECURSIVE);
    libc::pthread_mutex_init((*m).mutex.get(), &attr);
    libc::pthread_mutexattr_destroy(&mut attr);
    libc::pthread_cond_init((*m).cond.get(), std::ptr::null());
    (*m).api[0] = m as usize;
    m
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_start(m: *mut pa_threaded_mainloop) -> c_int {
    if m.is_null() || jobs_of(m).running.swap(true, Ordering::SeqCst) {
        return -1;
    }
    let p = P(m);
    let t = std::thread::Builder::new().name("pulse-bridge".into()).spawn(move || {
        let p = p;
        run_loop(p.0)
    });
    match t {
        Ok(t) => {
            *(*m).thread.lock().unwrap() = Some(t);
            0
        }
        Err(_) => {
            jobs_of(m).running.store(false, Ordering::SeqCst);
            -1
        }
    }
}

unsafe fn run_loop(m: *mut pa_threaded_mainloop) {
    let m = &*m;
    let j = &m.jobs;
    loop {
        let jobs: Vec<Job> = {
            let mut q = j.queue.lock().unwrap();
            while q.is_empty() && j.running.load(Ordering::SeqCst) {
                q = j.wake.wait(q).unwrap();
            }
            if !j.running.load(Ordering::SeqCst) {
                return;
            }
            q.drain(..).collect()
        };
        libc::pthread_mutex_lock(m.mutex.get());
        for j in jobs {
            j();
        }
        libc::pthread_mutex_unlock(m.mutex.get());
    }
}

/// Run `job` on the main loop's thread, with its lock held.
unsafe fn post(m: *mut pa_threaded_mainloop, job: Job) {
    if m.is_null() {
        return;
    }
    jobs_of(m).post(job);
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_stop(m: *mut pa_threaded_mainloop) {
    if m.is_null() {
        return;
    }
    {
        let _q = jobs_of(m).queue.lock().unwrap();
        jobs_of(m).running.store(false, Ordering::SeqCst);
    }
    jobs_of(m).wake.notify_all();
    let t = (*m).thread.lock().unwrap().take();
    if let Some(t) = t {
        if t.thread().id() != std::thread::current().id() {
            let _ = t.join();
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_free(m: *mut pa_threaded_mainloop) {
    if m.is_null() {
        return;
    }
    pa_threaded_mainloop_stop(m);
    libc::pthread_cond_destroy((*m).cond.get());
    libc::pthread_mutex_destroy((*m).mutex.get());
    drop(Box::from_raw(m));
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_lock(m: *mut pa_threaded_mainloop) {
    libc::pthread_mutex_lock((*m).mutex.get());
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_unlock(m: *mut pa_threaded_mainloop) {
    libc::pthread_mutex_unlock((*m).mutex.get());
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_wait(m: *mut pa_threaded_mainloop) {
    libc::pthread_cond_wait((*m).cond.get(), (*m).mutex.get());
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_signal(m: *mut pa_threaded_mainloop, _wait_for_accept: c_int) {
    libc::pthread_cond_broadcast((*m).cond.get());
}

#[no_mangle]
pub unsafe extern "C" fn pa_threaded_mainloop_get_api(m: *mut pa_threaded_mainloop) -> *mut c_void {
    (*m).api.as_ptr() as *mut c_void
}

// --- Operations -----------------------------------------------------------

pub struct pa_operation {
    refs: AtomicU32,
    state: AtomicI32,
}

fn operation() -> *mut pa_operation {
    // One reference for the caller, one for the job that completes it.
    Box::into_raw(Box::new(pa_operation { refs: AtomicU32::new(2), state: AtomicI32::new(PA_OPERATION_RUNNING) }))
}

unsafe fn operation_done(o: P<pa_operation>) {
    (*o.0).state.store(PA_OPERATION_DONE, Ordering::SeqCst);
    pa_operation_unref(o.0);
}

#[no_mangle]
pub unsafe extern "C" fn pa_operation_get_state(o: *mut pa_operation) -> c_int {
    (*o).state.load(Ordering::SeqCst)
}

#[no_mangle]
pub unsafe extern "C" fn pa_operation_unref(o: *mut pa_operation) {
    if !o.is_null() && (*o).refs.fetch_sub(1, Ordering::SeqCst) == 1 {
        drop(Box::from_raw(o));
    }
}

// --- The context ------------------------------------------------------------

pub struct pa_context {
    ml: *mut pa_threaded_mainloop,
    refs: AtomicU32,
    state: AtomicI32,
    errno: AtomicI32,
    state_cb: Mutex<(pa_context_notify_cb_t, P<c_void>)>,
    subscribe_cb: Mutex<(pa_context_subscribe_cb_t, P<c_void>)>,
    subscribed: AtomicU32,
}

unsafe fn context_ref(c: *mut pa_context) -> P<pa_context> {
    (*c).refs.fetch_add(1, Ordering::SeqCst);
    P(c)
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_new(api: *mut c_void, _name: *const c_char) -> *mut pa_context {
    if api.is_null() {
        return std::ptr::null_mut();
    }
    let ml = *(api as *const usize) as *mut pa_threaded_mainloop;
    Box::into_raw(Box::new(pa_context {
        ml,
        refs: AtomicU32::new(1),
        state: AtomicI32::new(PA_CONTEXT_UNCONNECTED),
        errno: AtomicI32::new(PA_OK),
        state_cb: Mutex::new((None, P(std::ptr::null_mut()))),
        subscribe_cb: Mutex::new((None, P(std::ptr::null_mut()))),
        subscribed: AtomicU32::new(0),
    }))
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_unref(c: *mut pa_context) {
    if !c.is_null() && (*c).refs.fetch_sub(1, Ordering::SeqCst) == 1 {
        drop(Box::from_raw(c));
    }
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_set_state_callback(c: *mut pa_context, cb: pa_context_notify_cb_t, ud: *mut c_void) {
    *(*c).state_cb.lock().unwrap() = (cb, P(ud));
}

/// Move to `state` and tell, on the main loop.
unsafe fn context_set_state(c: P<pa_context>, state: c_int) {
    (*c.0).state.store(state, Ordering::SeqCst);
    let (cb, ud) = *(*c.0).state_cb.lock().unwrap();
    if let Some(cb) = cb {
        cb(c.0, ud.0);
    }
}

fn socket_path() -> Option<String> {
    std::env::var(wire::SOCKET_ENV).ok().filter(|p| !p.is_empty())
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_connect(c: *mut pa_context, _server: *const c_char, _flags: c_int, _api: *const c_void) -> c_int {
    if (*c).state.load(Ordering::SeqCst) != PA_CONTEXT_UNCONNECTED {
        (*c).errno.store(PA_ERR_INVALID, Ordering::SeqCst);
        return -1;
    }
    // Encore is there if its socket answers; each stream has its own
    // connection.
    let reachable = socket_path().is_some_and(|p| UnixStream::connect(p).is_ok());
    let p = context_ref(c);
    // Clients can check the state immediately while holding the main-loop lock.
    context_set_state(p, PA_CONTEXT_CONNECTING);
    post(
        (*c).ml,
        Box::new(move || {
            let p = p;
            if reachable {
                context_set_state(p, PA_CONTEXT_AUTHORIZING);
                context_set_state(p, PA_CONTEXT_SETTING_NAME);
                context_set_state(p, PA_CONTEXT_READY);
            } else {
                (*p.0).errno.store(PA_ERR_CONNECTIONREFUSED, Ordering::SeqCst);
                context_set_state(p, PA_CONTEXT_FAILED);
            }
            pa_context_unref(p.0);
        }),
    );
    0
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_disconnect(c: *mut pa_context) {
    let s = (*c).state.load(Ordering::SeqCst);
    if s == PA_CONTEXT_TERMINATED || s == PA_CONTEXT_FAILED {
        return;
    }
    // At once, as PulseAudio does.
    context_set_state(P(c), PA_CONTEXT_TERMINATED);
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_get_state(c: *const pa_context) -> c_int {
    (*c).state.load(Ordering::SeqCst)
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_errno(c: *const pa_context) -> c_int {
    if c.is_null() {
        return PA_ERR_INVALID;
    }
    (*c).errno.load(Ordering::SeqCst)
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_set_subscribe_callback(c: *mut pa_context, cb: pa_context_subscribe_cb_t, ud: *mut c_void) {
    *(*c).subscribe_cb.lock().unwrap() = (cb, P(ud));
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_subscribe(c: *mut pa_context, mask: u32, cb: pa_context_success_cb_t, ud: *mut c_void) -> *mut pa_operation {
    (*c).subscribed.store(mask, Ordering::SeqCst);
    context_success(c, cb, ud, true)
}

/// An operation on the context that succeeds (or not) at once.
unsafe fn context_success(c: *mut pa_context, cb: pa_context_success_cb_t, ud: *mut c_void, ok: bool) -> *mut pa_operation {
    let o = P(operation());
    let (p, ud) = (context_ref(c), P(ud));
    post(
        (*c).ml,
        Box::new(move || {
            let (p, ud, o) = (p, ud, o);
            if let Some(cb) = cb {
                cb(p.0, ok as c_int, ud.0);
            }
            operation_done(o);
            pa_context_unref(p.0);
        }),
    );
    o.0
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_get_sink_input_info(c: *mut pa_context, idx: u32, cb: pa_sink_input_info_cb_t, ud: *mut c_void) -> *mut pa_operation {
    let o = P(operation());
    let (p, ud) = (context_ref(c), P(ud));
    post(
        (*c).ml,
        Box::new(move || {
            let (p, ud, o) = (p, ud, o);
            let found = registry().lock().unwrap().get(&idx).cloned();
            if let Some(cb) = cb {
                match found {
                    Some(s) => {
                        let info = s.info(idx);
                        cb(p.0, &info, 0, ud.0);
                        cb(p.0, std::ptr::null(), 1, ud.0);
                    }
                    None => {
                        (*p.0).errno.store(PA_ERR_NOENTITY, Ordering::SeqCst);
                        cb(p.0, std::ptr::null(), -1, ud.0);
                    }
                }
            }
            operation_done(o);
            pa_context_unref(p.0);
        }),
    );
    o.0
}

#[no_mangle]
pub unsafe extern "C" fn pa_context_set_sink_input_volume(
    c: *mut pa_context,
    idx: u32,
    volume: *const pa_cvolume,
    cb: pa_context_success_cb_t,
    ud: *mut c_void,
) -> *mut pa_operation {
    let found = registry().lock().unwrap().get(&idx).cloned();
    let ok = match (found, volume.as_ref()) {
        (Some(s), Some(v)) => {
            s.set_volume(v);
            true
        }
        _ => false,
    };
    if !ok {
        (*c).errno.store(PA_ERR_NOENTITY, Ordering::SeqCst);
    }
    let o = context_success(c, cb, ud, ok);
    // A sink input changed: told to who subscribed, as PulseAudio does.
    if ok && (*c).subscribed.load(Ordering::SeqCst) & PA_SUBSCRIPTION_MASK_SINK_INPUT != 0 {
        let p = context_ref(c);
        post(
            (*c).ml,
            Box::new(move || {
                let p = p;
                let (scb, sud) = *(*p.0).subscribe_cb.lock().unwrap();
                if let Some(scb) = scb {
                    scb(p.0, PA_SUBSCRIPTION_EVENT_SINK_INPUT | PA_SUBSCRIPTION_EVENT_CHANGE, idx, sud.0);
                }
                pa_context_unref(p.0);
            }),
        );
    }
    o
}

// --- Streams ------------------------------------------------------------------

/// Bytes per sample of a format this bridge converts; `None` if it doesn't.
pub fn sample_size(format: c_int) -> Option<usize> {
    match format {
        PA_SAMPLE_U8 => Some(1),
        PA_SAMPLE_S16LE => Some(2),
        PA_SAMPLE_S24LE => Some(3),
        PA_SAMPLE_FLOAT32LE | PA_SAMPLE_S32LE | PA_SAMPLE_S24_32LE => Some(4),
        _ => None,
    }
}

/// `data` in `format` as S16LE, each channel scaled by `gain`.
pub fn to_s16(format: c_int, data: &[u8], channels: usize, gain: &[f32]) -> Vec<u8> {
    let size = sample_size(format).unwrap_or(2);
    let mut out = Vec::with_capacity(data.len() / size * 2);
    for (i, s) in data.chunks_exact(size).enumerate() {
        let x: f32 = match format {
            PA_SAMPLE_U8 => (s[0] as f32 - 128.0) / 128.0,
            PA_SAMPLE_S16LE => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
            PA_SAMPLE_S24LE => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
            PA_SAMPLE_S24_32LE => ((i32::from_le_bytes([s[0], s[1], s[2], s[3]]) << 8) >> 8) as f32 / 8_388_608.0,
            PA_SAMPLE_S32LE => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            _ => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        };
        let g = gain.get(i % channels.max(1)).copied().unwrap_or(1.0);
        let v = (x * g * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// PulseAudio's software volume: cubic.
pub fn linear(v: u32) -> f32 {
    let x = v as f32 / PA_VOLUME_NORM as f32;
    x * x * x
}

/// What a stream shares with its sending thread and the registry.
struct Shared {
    spec: pa_sample_spec,
    state: Mutex<Queue>,
    cv: Condvar,
    volume: Mutex<pa_cvolume>,
}

struct Queue {
    /// S16LE, waiting to be sent.
    pcm: VecDeque<u8>,
    frames: VecDeque<Frame>,
    corked: bool,
    closed: bool,
    /// Source bytes sent (or dropped by a flush): the read index.
    read: i64,
    started: bool,
    underflowed: bool,
    failed: bool,
}

impl Shared {
    fn src_frame(&self) -> usize {
        sample_size(self.spec.format).unwrap_or(2) * self.spec.channels as usize
    }

    fn out_frame(&self) -> usize {
        2 * self.spec.channels as usize
    }

    fn queued_src(&self, q: &Queue) -> usize {
        q.pcm.len() / self.out_frame() * self.src_frame()
    }

    fn gains(&self) -> Vec<f32> {
        let v = self.volume.lock().unwrap();
        (0..self.spec.channels as usize).map(|i| linear(v.values[i.min(v.channels.max(1) as usize - 1)])).collect()
    }

    fn set_volume(&self, v: &pa_cvolume) {
        let mut mine = self.volume.lock().unwrap();
        let n = self.spec.channels as usize;
        mine.channels = n as u8;
        for i in 0..n {
            mine.values[i] = v.values[i.min((v.channels.max(1) as usize).min(PA_CHANNELS_MAX) - 1)];
        }
    }

    fn info(&self, idx: u32) -> pa_sink_input_info {
        let mut map = pa_channel_map { channels: self.spec.channels, map: [0; PA_CHANNELS_MAX] };
        // Mono, or front left and right, then aux positions.
        for (i, m) in map.map.iter_mut().enumerate().take(self.spec.channels as usize) {
            *m = if self.spec.channels == 1 {
                0
            } else if i < 2 {
                i as c_int + 1
            } else {
                12 + i as c_int
            };
        }
        let q = self.state.lock().unwrap();
        pa_sink_input_info {
            index: idx,
            name: c"Encore".as_ptr(),
            owner_module: u32::MAX,
            client: 0,
            sink: 0,
            sample_spec: self.spec,
            channel_map: map,
            volume: *self.volume.lock().unwrap(),
            buffer_usec: 0,
            sink_usec: 0,
            resample_method: c"".as_ptr(),
            driver: c"encore".as_ptr(),
            mute: 0,
            proplist: std::ptr::null_mut(),
            corked: q.corked as c_int,
            has_volume: 1,
            volume_writable: 1,
            format: std::ptr::null_mut(),
        }
    }
}

fn registry() -> &'static Mutex<HashMap<u32, Arc<Shared>>> {
    static R: OnceLock<Mutex<HashMap<u32, Arc<Shared>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

static NEXT_INDEX: AtomicU32 = AtomicU32::new(1);

pub struct pa_stream {
    ctx: *mut pa_context,
    refs: AtomicU32,
    state: AtomicI32,
    index: u32,
    shared: Arc<Shared>,
    /// Bytes the stream may hold before Soloist is told to wait.
    target: AtomicU32,
    write_index: AtomicI64,
    timing: UnsafeCell<pa_timing_info>,
    state_cb: Mutex<(pa_stream_notify_cb_t, P<c_void>)>,
    started_cb: Mutex<(pa_stream_notify_cb_t, P<c_void>)>,
    underflow_cb: Mutex<(pa_stream_notify_cb_t, P<c_void>)>,
}

unsafe fn stream_ref(s: *mut pa_stream) -> P<pa_stream> {
    (*s).refs.fetch_add(1, Ordering::SeqCst);
    P(s)
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_new(c: *mut pa_context, _name: *const c_char, ss: *const pa_sample_spec, _map: *const pa_channel_map) -> *mut pa_stream {
    let Some(spec) = ss.as_ref().copied() else {
        (*c).errno.store(PA_ERR_INVALID, Ordering::SeqCst);
        return std::ptr::null_mut();
    };
    if sample_size(spec.format).is_none() || spec.channels == 0 || spec.channels as usize > PA_CHANNELS_MAX || spec.rate == 0 {
        (*c).errno.store(PA_ERR_NOTSUPPORTED, Ordering::SeqCst);
        return std::ptr::null_mut();
    }
    let mut volume = pa_cvolume { channels: spec.channels, values: [0; PA_CHANNELS_MAX] };
    volume.values[..spec.channels as usize].fill(PA_VOLUME_NORM);
    let shared = Arc::new(Shared {
        spec,
        state: Mutex::new(Queue {
            pcm: VecDeque::new(),
            frames: VecDeque::new(),
            corked: false,
            closed: false,
            read: 0,
            started: false,
            underflowed: false,
            failed: false,
        }),
        cv: Condvar::new(),
        volume: Mutex::new(volume),
    });
    (*c).refs.fetch_add(1, Ordering::SeqCst);
    let index = NEXT_INDEX.fetch_add(1, Ordering::SeqCst);
    registry().lock().unwrap().insert(index, shared.clone());
    let frame = shared.src_frame() as u64;
    Box::into_raw(Box::new(pa_stream {
        ctx: c,
        refs: AtomicU32::new(1),
        state: AtomicI32::new(PA_STREAM_UNCONNECTED),
        index,
        shared,
        target: AtomicU32::new(target_bytes(spec.rate, frame, None)),
        write_index: AtomicI64::new(0),
        timing: UnsafeCell::new(pa_timing_info::default()),
        state_cb: Mutex::new((None, P(std::ptr::null_mut()))),
        started_cb: Mutex::new((None, P(std::ptr::null_mut()))),
        underflow_cb: Mutex::new((None, P(std::ptr::null_mut()))),
    }))
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_new_with_proplist(
    c: *mut pa_context,
    name: *const c_char,
    ss: *const pa_sample_spec,
    map: *const pa_channel_map,
    _p: *mut c_void,
) -> *mut pa_stream {
    pa_stream_new(c, name, ss, map)
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_unref(s: *mut pa_stream) {
    if s.is_null() || (*s).refs.fetch_sub(1, Ordering::SeqCst) != 1 {
        return;
    }
    close_stream(&(*s).shared);
    registry().lock().unwrap().remove(&(*s).index);
    let c = (*s).ctx;
    drop(Box::from_raw(s));
    pa_context_unref(c);
}

fn close_stream(shared: &Shared) {
    let mut q = shared.state.lock().unwrap();
    if !q.closed {
        q.closed = true;
        q.frames.push_back(Frame::End);
    }
    shared.cv.notify_all();
}

macro_rules! setter {
    ($name:ident, $field:ident) => {
        #[no_mangle]
        pub unsafe extern "C" fn $name(s: *mut pa_stream, cb: pa_stream_notify_cb_t, ud: *mut c_void) {
            *(*s).$field.lock().unwrap() = (cb, P(ud));
        }
    };
}
setter!(pa_stream_set_state_callback, state_cb);
setter!(pa_stream_set_started_callback, started_cb);
setter!(pa_stream_set_underflow_callback, underflow_cb);

unsafe fn notify(s: P<pa_stream>, which: Which) {
    let (cb, ud) = *which(&*s.0).lock().unwrap();
    if let Some(cb) = cb {
        cb(s.0, ud.0);
    }
}

unsafe fn stream_set_state(s: P<pa_stream>, state: c_int) {
    (*s.0).state.store(state, Ordering::SeqCst);
    notify(s, |s| &s.state_cb);
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_connect_playback(
    s: *mut pa_stream,
    _dev: *const c_char,
    attr: *const pa_buffer_attr,
    flags: c_int,
    volume: *const pa_cvolume,
    _sync: *mut pa_stream,
) -> c_int {
    if (*s).state.load(Ordering::SeqCst) != PA_STREAM_UNCONNECTED {
        (*(*s).ctx).errno.store(PA_ERR_INVALID, Ordering::SeqCst);
        return -1;
    }
    let shared = (*s).shared.clone();
    let spec = shared.spec;
    let frame = shared.src_frame() as u64;
    let requested = attr.as_ref().filter(|a| a.tlength != u32::MAX && a.tlength > 0).map(|a| a.tlength as u64);
    (*s).target.store(target_bytes(spec.rate, frame, requested), Ordering::SeqCst);
    if let Some(v) = volume.as_ref() {
        shared.set_volume(v);
    }
    {
        let mut q = shared.state.lock().unwrap();
        q.corked = flags & PA_STREAM_START_CORKED != 0;
        q.frames.push_back(Frame::Start { rate: spec.rate, channels: spec.channels as u16 });
        if q.corked {
            q.frames.push_back(Frame::Cork(true));
        }
    }
    let conn = socket_path().and_then(|p| UnixStream::connect(p).ok());
    let p = stream_ref(s);
    let ml = (*(*s).ctx).ml;
    stream_set_state(p, PA_STREAM_CREATING);
    match conn {
        Some(sock) => {
            eprintln!("Encore PulseAudio: sample format: {} (PulseAudio), {} Hz, {} channels", spec.format, spec.rate, spec.channels);
            // The sending thread holds a reference until it ends.
            let held = stream_ref(s);
            let jobs = jobs_of(ml).clone();
            std::thread::Builder::new()
                .name("pulse-bridge-send".into())
                .spawn(move || {
                    let held = held;
                    send_loop(shared, sock, held, jobs);
                })
                .ok();
            post(
                ml,
                Box::new(move || {
                    let p = p;
                    stream_set_state(p, PA_STREAM_READY);
                    pa_stream_unref(p.0);
                }),
            );
        }
        None => {
            (*(*s).ctx).errno.store(PA_ERR_CONNECTIONREFUSED, Ordering::SeqCst);
            post(
                ml,
                Box::new(move || {
                    let p = p;
                    stream_set_state(p, PA_STREAM_FAILED);
                    pa_stream_unref(p.0);
                }),
            );
        }
    }
    0
}

/// Send what the stream queues, in order, until it ends. Writing waits
/// while Encore is full: that is what paces Soloist.
fn send_loop(shared: Arc<Shared>, mut sock: UnixStream, s: P<pa_stream>, jobs: Arc<Jobs>) {
    const CHUNK: usize = 16 * 1024;
    let mut tell: Option<Which> = None;
    loop {
        let frame = {
            let mut q = shared.state.lock().unwrap();
            loop {
                if !q.frames.is_empty() || (!q.pcm.is_empty() && !q.corked) {
                    break;
                }
                if q.closed {
                    break;
                }
                q = shared.cv.wait_timeout(q, Duration::from_millis(200)).unwrap().0;
            }
            if let Some(f) = q.frames.pop_front() {
                f
            } else if !q.pcm.is_empty() && !q.corked {
                let n = (q.pcm.len().min(CHUNK) / shared.out_frame()) * shared.out_frame();
                let chunk: Vec<u8> = q.pcm.drain(..n).collect();
                q.read += (n / shared.out_frame() * shared.src_frame()) as i64;
                if !q.started {
                    q.started = true;
                    tell = Some(|s| &s.started_cb);
                } else if q.pcm.is_empty() && !q.underflowed {
                    q.underflowed = true;
                    tell = Some(|s| &s.underflow_cb);
                }
                Frame::Pcm(chunk)
            } else {
                // Closed, and everything sent.
                break;
            }
        };
        let end = frame == Frame::End;
        let sent = frame.write_to(&mut sock).and_then(|_| sock.flush());
        if let Some(which) = tell.take() {
            unsafe { post_from_sender(s, &jobs, which) };
        }
        if sent.is_err() {
            let mut q = shared.state.lock().unwrap();
            q.failed = true;
            let tell_failure = !q.closed;
            drop(q);
            if tell_failure {
                unsafe {
                    let p = stream_ref(s.0);
                    jobs.post(Box::new(move || {
                        let p = p;
                        stream_set_state(p, PA_STREAM_FAILED);
                        pa_stream_unref(p.0);
                    }));
                }
            }
            break;
        }
        if end {
            break;
        }
    }
    jobs.post(Box::new(move || {
        let s = s;
        unsafe { pa_stream_unref(s.0) }
    }));
}

unsafe fn post_from_sender(s: P<pa_stream>, jobs: &Jobs, which: Which) {
    let p = stream_ref(s.0);
    jobs.post(Box::new(move || {
        let p = p;
        notify(p, which);
        pa_stream_unref(p.0);
    }));
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_disconnect(s: *mut pa_stream) -> c_int {
    let st = (*s).state.load(Ordering::SeqCst);
    if st != PA_STREAM_READY && st != PA_STREAM_CREATING {
        return -1;
    }
    close_stream(&(*s).shared);
    // At once, as PulseAudio does.
    stream_set_state(P(s), PA_STREAM_TERMINATED);
    0
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_get_state(s: *const pa_stream) -> c_int {
    (*s).state.load(Ordering::SeqCst)
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_get_index(s: *const pa_stream) -> u32 {
    (*s).index
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_writable_size(s: *const pa_stream) -> usize {
    let shared = &(*s).shared;
    let q = shared.state.lock().unwrap();
    let frame = shared.src_frame();
    let free = ((*s).target.load(Ordering::SeqCst) as usize).saturating_sub(shared.queued_src(&q));
    free / frame * frame
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_write(s: *mut pa_stream, data: *const c_void, nbytes: usize, free_cb: pa_free_cb_t, _offset: i64, _seek: c_int) -> c_int {
    if data.is_null() || nbytes == 0 {
        return if nbytes == 0 { 0 } else { -PA_ERR_INVALID };
    }
    let shared = &(*s).shared;
    let frame = shared.src_frame();
    let bytes = std::slice::from_raw_parts(data as *const u8, nbytes / frame * frame);
    let converted = to_s16(shared.spec.format, bytes, shared.spec.channels as usize, &shared.gains());
    {
        let mut q = shared.state.lock().unwrap();
        q.pcm.extend(converted);
        q.underflowed = false;
    }
    shared.cv.notify_all();
    (*s).write_index.fetch_add(bytes.len() as i64, Ordering::SeqCst);
    // Copied: PulseAudio's free callback can be called now.
    if let Some(f) = free_cb {
        f(data as *mut c_void);
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_get_timing_info(s: *mut pa_stream) -> *const pa_timing_info {
    refresh_timing(s);
    (*s).timing.get()
}

unsafe fn refresh_timing(s: *mut pa_stream) {
    let shared = &(*s).shared;
    let q = shared.state.lock().unwrap();
    let frame = shared.src_frame() as u64;
    let usec = |bytes: u64| bytes / frame * 1_000_000 / shared.spec.rate as u64;
    let mut tv = timeval::default();
    pa_gettimeofday(&mut tv);
    *(*s).timing.get() = pa_timing_info {
        timestamp: tv,
        synchronized_clocks: 1,
        sink_usec: usec(shared.queued_src(&q) as u64),
        source_usec: 0,
        transport_usec: 0,
        playing: (q.started && !q.corked && !q.pcm.is_empty()) as c_int,
        write_index_corrupt: 0,
        write_index: (*s).write_index.load(Ordering::SeqCst),
        read_index_corrupt: 0,
        read_index: q.read,
        configured_sink_usec: usec((*s).target.load(Ordering::SeqCst) as u64),
        configured_source_usec: 0,
        since_underrun: 0,
    };
}

/// An operation on the stream that succeeds at once.
unsafe fn stream_success(s: *mut pa_stream, cb: pa_stream_success_cb_t, ud: *mut c_void) -> *mut pa_operation {
    let o = P(operation());
    let (p, ud) = (stream_ref(s), P(ud));
    post(
        (*(*s).ctx).ml,
        Box::new(move || {
            let (p, ud, o) = (p, ud, o);
            if let Some(cb) = cb {
                cb(p.0, 1, ud.0);
            }
            operation_done(o);
            pa_stream_unref(p.0);
        }),
    );
    o.0
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_update_timing_info(s: *mut pa_stream, cb: pa_stream_success_cb_t, ud: *mut c_void) -> *mut pa_operation {
    refresh_timing(s);
    stream_success(s, cb, ud)
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_cork(s: *mut pa_stream, b: c_int, cb: pa_stream_success_cb_t, ud: *mut c_void) -> *mut pa_operation {
    let shared = &(*s).shared;
    {
        let mut q = shared.state.lock().unwrap();
        let corked = b != 0;
        if q.corked != corked {
            q.corked = corked;
            q.frames.push_back(Frame::Cork(corked));
        }
    }
    shared.cv.notify_all();
    stream_success(s, cb, ud)
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_is_corked(s: *const pa_stream) -> c_int {
    let shared = &(*s).shared;
    shared.state.lock().unwrap().corked as c_int
}

#[no_mangle]
pub unsafe extern "C" fn pa_stream_flush(s: *mut pa_stream, cb: pa_stream_success_cb_t, ud: *mut c_void) -> *mut pa_operation {
    let shared = &(*s).shared;
    {
        let mut q = shared.state.lock().unwrap();
        let dropped = shared.queued_src(&q) as i64;
        q.pcm.clear();
        q.read += dropped;
        q.started = false;
        q.frames.push_back(Frame::Flush);
    }
    shared.cv.notify_all();
    stream_success(s, cb, ud)
}

// --- Small helpers ------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn pa_cvolume_set(a: *mut pa_cvolume, channels: u32, v: u32) -> *mut pa_cvolume {
    if a.is_null() || channels as usize > PA_CHANNELS_MAX {
        return std::ptr::null_mut();
    }
    (*a).channels = channels as u8;
    (&mut (*a).values)[..channels as usize].fill(v);
    a
}

#[no_mangle]
pub unsafe extern "C" fn pa_cvolume_avg(a: *const pa_cvolume) -> u32 {
    let a = &*a;
    let n = (a.channels as usize).min(PA_CHANNELS_MAX);
    if n == 0 {
        return 0;
    }
    (a.values[..n].iter().map(|&v| v as u64).sum::<u64>() / n as u64) as u32
}

#[no_mangle]
pub unsafe extern "C" fn pa_usec_to_bytes(t: u64, spec: *const pa_sample_spec) -> usize {
    let spec = &*spec;
    let frame = sample_size(spec.format).unwrap_or(2) * spec.channels as usize;
    ((t as u128 * spec.rate as u128 / 1_000_000) as usize) * frame
}

#[no_mangle]
pub unsafe extern "C" fn pa_gettimeofday(tv: *mut timeval) -> *mut timeval {
    let mut now: libc::timeval = std::mem::zeroed();
    libc::gettimeofday(&mut now, std::ptr::null_mut());
    (*tv).tv_sec = now.tv_sec;
    (*tv).tv_usec = now.tv_usec;
    tv
}

#[no_mangle]
pub unsafe extern "C" fn pa_timeval_diff(a: *const timeval, b: *const timeval) -> u64 {
    let us = |t: &timeval| t.tv_sec as i128 * 1_000_000 + t.tv_usec as i128;
    (us(&*a) - us(&*b)).unsigned_abs() as u64
}

#[no_mangle]
pub unsafe extern "C" fn pa_strerror(error: c_int) -> *const c_char {
    let s: &CStr = match error {
        PA_OK => c"OK",
        PA_ERR_INVALID => c"Invalid argument",
        PA_ERR_NOENTITY => c"No such entity",
        PA_ERR_CONNECTIONREFUSED => c"Connection refused",
        PA_ERR_NOTSUPPORTED => c"Not supported",
        _ => c"Unknown error code",
    };
    s.as_ptr()
}

#[no_mangle]
pub unsafe extern "C" fn pa_proplist_new() -> *mut c_void {
    Box::into_raw(Box::new(0u8)) as *mut c_void
}

#[no_mangle]
pub unsafe extern "C" fn pa_proplist_free(p: *mut c_void) {
    if !p.is_null() {
        drop(Box::from_raw(p as *mut u8));
    }
}

#[no_mangle]
pub unsafe extern "C" fn pa_proplist_sets(_p: *mut c_void, _key: *const c_char, _value: *const c_char) -> c_int {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_pulseaudio_on_64_bit() {
        assert_eq!(std::mem::size_of::<pa_sample_spec>(), 12);
        assert_eq!(std::mem::size_of::<pa_cvolume>(), 132);
        assert_eq!(std::mem::size_of::<pa_channel_map>(), 132);
        assert_eq!(std::mem::size_of::<pa_timing_info>(), 104);
        assert_eq!(std::mem::offset_of!(pa_sink_input_info, sample_spec), 28);
        assert_eq!(std::mem::offset_of!(pa_sink_input_info, buffer_usec), 304);
        assert_eq!(std::mem::size_of::<pa_sink_input_info>(), 376);
    }

    #[test]
    fn samples_become_s16_at_the_volume() {
        let f = [0.5f32, -1.0].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
        assert_eq!(to_s16(PA_SAMPLE_FLOAT32LE, &f, 2, &[1.0, 1.0]), [16384i16, -32768].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>());
        let s = [1000i16, 1000].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
        assert_eq!(to_s16(PA_SAMPLE_S16LE, &s, 2, &[linear(PA_VOLUME_NORM), 0.0]), [1000i16, 0].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>());
        assert!((linear(PA_VOLUME_NORM / 2) - 0.125).abs() < 1e-6);
    }

    #[test]
    fn realtime_target_is_bounded() {
        let frame = 8;
        assert_eq!(target_bytes(44_100, frame, None), (44_100 / 5 * frame as u32));
        assert_eq!(target_bytes(44_100, frame, Some(88_200_000)), (44_100 / 4 * frame as u32));
        assert_eq!(target_bytes(44_100, frame, Some(1)), (44_100 / 20 * frame as u32));
    }
}
