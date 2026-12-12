//! Soloist's sound, from the bridge (`pulse-bridge`, over a Unix socket)
//! to Matte's audio stream (docs/apps/audio.md in Matte).
//!
//! Two threads per connection: one reads the bridge's frames and acts on
//! the controls at once (pause, resume, a flush), the other writes the
//! samples into the stream's pipe, which waits while the player is full:
//! that wait paces Soloist. A flush or a new stream starts a new
//! *generation*; samples of an older one are dropped.

use pulse::wire::Frame;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use matte_app::audio::{wav_header, Writer};

/// The stream's pipe, as the system gives it ([`Server::started`]).
#[derive(Debug)]
pub enum Pipe {
    /// Installed the old way (matte-app): its path, opened once the player
    /// reads it.
    Path(String),
    /// Sandboxed (matte-sdk): open already, for writing, and the player
    /// reads it.
    File(std::fs::File),
}

/// Where the samples go: the stream's pipe, its WAV header written.
enum Out {
    Path(Writer),
    File(std::fs::File),
}

impl Out {
    fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Out::Path(w) => w.write_bytes(bytes),
            Out::File(f) => io::Write::write_all(f, bytes),
        }
    }
}

/// What the bridge's streams ask of the system's audio stream. In the
/// app, these are the host's `audio_*`; the stream's pipe comes back
/// through [`Server::started`].
pub trait Sink: Send + Sync + 'static {
    fn start(&self, rate: u32, channels: u16);
    fn pause(&self);
    fn resume(&self);
    fn stop(&self);
}

/// The socket the bridge connects to.
pub struct Server {
    paths: Sender<Pipe>,
    path: PathBuf,
    closed: Arc<AtomicBool>,
}

struct Shared {
    sink: Box<dyn Sink>,
    paths: Mutex<Receiver<Pipe>>,
    /// The stream's generation and its format (`None`: no stream).
    current: Mutex<(u64, Option<(u32, u16)>)>,
    next_gen: AtomicU64,
}

/// How long the player has to open a stream.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

impl Server {
    /// Listen at `socket` (a stale one is replaced).
    pub fn bind(socket: &Path, sink: impl Sink) -> io::Result<Server> {
        let _ = std::fs::remove_file(socket);
        if let Some(dir) = socket.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let listener = UnixListener::bind(socket)?;
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared { sink: Box::new(sink), paths: Mutex::new(rx), current: Mutex::new((0, None)), next_gen: AtomicU64::new(1) });
        let closed = Arc::new(AtomicBool::new(false));
        let c = closed.clone();
        std::thread::Builder::new().name("encore-audio".into()).spawn(move || {
            for conn in listener.incoming() {
                if c.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(conn) = conn else { continue };
                let s = shared.clone();
                std::thread::spawn(move || serve(s, conn));
            }
        })?;
        Ok(Server { paths: tx, path: socket.to_path_buf(), closed })
    }

    pub fn socket(&self) -> &Path {
        &self.path
    }

    /// The system opened the stream asked for: its pipe.
    pub fn started(&self, pipe: Pipe) {
        let _ = self.paths.send(pipe);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        // Wake the accepting thread so it sees it.
        let _ = UnixStream::connect(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Shared {
    /// A new stream in `format` (or none): what was queued is dropped.
    fn begin(&self, format: Option<(u32, u16)>) -> u64 {
        let gen = self.next_gen.fetch_add(1, Ordering::SeqCst);
        *self.current.lock().unwrap() = (gen, format);
        // Pipes given for an older stream are stale.
        while self.paths.lock().unwrap().try_recv().is_ok() {}
        gen
    }
}

/// One stream's connection: the controls, here; the samples, to the writer.
fn serve(shared: Arc<Shared>, mut conn: UnixStream) {
    // Two frames (about 0.2 s of 44.1 kHz stereo) between the control and
    // writer threads; the pipe and player provide the remaining pacing.
    let (tx, rx) = mpsc::sync_channel::<(u64, Vec<u8>)>(2);
    let w = shared.clone();
    let writer = std::thread::spawn(move || write_loop(w, rx));
    let mut format = None;
    let mut gen = 0;
    let mut open = false;
    loop {
        let frame = match Frame::read_from(&mut conn) {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                log::warn!("encore: the sound bridge: {e}");
                break;
            }
        };
        match frame {
            Frame::Start { rate, channels } => {
                if !(8_000..=192_000).contains(&rate) || !(1..=8).contains(&channels) {
                    log::warn!("encore: a stream Matte can't play: {rate} Hz, {channels} channels");
                    format = None;
                    gen = shared.begin(None);
                    continue;
                }
                format = Some((rate, channels));
                gen = shared.begin(format);
                if open {
                    shared.sink.stop();
                }
                shared.sink.start(rate, channels);
                open = true;
            }
            Frame::Pcm(bytes) => {
                if format.is_some() && tx.send((gen, bytes)).is_err() {
                    break;
                }
            }
            Frame::Cork(true) => shared.sink.pause(),
            Frame::Cork(false) => shared.sink.resume(),
            Frame::Flush => {
                // What the player has queued is dropped with its stream.
                if let Some((rate, channels)) = format {
                    gen = shared.begin(format);
                    shared.sink.stop();
                    shared.sink.start(rate, channels);
                    open = true;
                }
            }
            Frame::End => break,
        }
    }
    // Only if no newer connection took over.
    let mut cur = shared.current.lock().unwrap();
    if cur.0 == gen && open {
        cur.1 = None;
        drop(cur);
        shared.sink.stop();
    }
    drop(tx);
    let _ = writer.join();
}

fn write_loop(shared: Arc<Shared>, rx: Receiver<(u64, Vec<u8>)>) {
    let cancel = AtomicBool::new(false);
    let mut writer: Option<(u64, Out)> = None;
    // A generation whose stream failed: its samples are dropped.
    let mut failed = 0;
    while let Ok((gen, bytes)) = rx.recv() {
        let (cur, format) = *shared.current.lock().unwrap();
        if gen != cur || gen == failed {
            continue;
        }
        let Some((rate, channels)) = format else { continue };
        if writer.as_ref().map(|w| w.0) != Some(gen) {
            writer = None;
            match open(&shared, gen, rate, channels, &cancel) {
                Some(w) => writer = Some((gen, w)),
                None => {
                    log::warn!("encore: the player didn't open the stream");
                    failed = gen;
                    continue;
                }
            }
        }
        if let Some((_, w)) = writer.as_mut() {
            if w.write_bytes(&bytes).is_err() {
                // The stream ended (another stream, the player stopped).
                writer = None;
                failed = gen;
            }
        }
    }
}

/// Open the pipe the system gives for generation `gen`.
fn open(shared: &Shared, gen: u64, rate: u32, channels: u16, cancel: &AtomicBool) -> Option<Out> {
    let deadline = std::time::Instant::now() + OPEN_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let pipe = match shared.paths.lock().unwrap().recv_timeout(left.min(Duration::from_millis(100))) {
            Ok(p) => p,
            Err(RecvTimeoutError::Timeout) if !left.is_zero() && shared.current.lock().unwrap().0 == gen => continue,
            Err(_) => return None,
        };
        match pipe {
            // A stale pipe is gone or never read: wait for the next one.
            Pipe::Path(path) => {
                if let Ok(w) = Writer::open(&path, rate, channels, left.min(OPEN_TIMEOUT), cancel) {
                    return Some(Out::Path(w));
                }
            }
            // The player reads it already: the header, then the samples.
            Pipe::File(mut f) => {
                if io::Write::write_all(&mut f, &wav_header(rate, channels)).is_ok() {
                    return Some(Out::File(f));
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
    }
}

/// A sender the app gives the server's [`Sink`]: posts to the UI thread.
pub type Post = Arc<dyn Fn(SinkCall) + Send + Sync>;

/// What the sink asks, for the UI thread to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkCall {
    Start { rate: u32, channels: u16 },
    Pause,
    Resume,
    Stop,
}

/// A [`Sink`] that hands its calls to `post`.
pub struct Posting(pub Post);

impl Sink for Posting {
    fn start(&self, rate: u32, channels: u16) {
        (self.0)(SinkCall::Start { rate, channels })
    }
    fn pause(&self) {
        (self.0)(SinkCall::Pause)
    }
    fn resume(&self) {
        (self.0)(SinkCall::Resume)
    }
    fn stop(&self) {
        (self.0)(SinkCall::Stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::FromRawFd;

    /// Hands the server an open pipe, as matte-sdk does, at each start.
    struct Sandboxed {
        server: Mutex<Option<Arc<Server>>>,
        reader: Mutex<Option<std::fs::File>>,
    }

    impl Sink for Arc<Sandboxed> {
        fn start(&self, _rate: u32, _channels: u16) {
            let mut fds = [0; 2];
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            let (r, w) = unsafe { (std::fs::File::from_raw_fd(fds[0]), std::fs::File::from_raw_fd(fds[1])) };
            *self.reader.lock().unwrap() = Some(r);
            let server = self.server.lock().unwrap().clone().unwrap();
            server.started(Pipe::File(w));
        }
        fn pause(&self) {}
        fn resume(&self) {}
        fn stop(&self) {}
    }

    #[test]
    fn a_sandboxed_pipe_gets_the_header_then_the_samples() {
        let dir = std::env::temp_dir().join(format!("encore-audio-{}", std::process::id()));
        let socket = dir.join("pulse.sock");
        let sink = Arc::new(Sandboxed { server: Mutex::new(None), reader: Mutex::new(None) });
        let server = Arc::new(Server::bind(&socket, sink.clone()).unwrap());
        *sink.server.lock().unwrap() = Some(server.clone());

        let mut bridge = UnixStream::connect(&socket).unwrap();
        Frame::Start { rate: 44_100, channels: 2 }.write_to(&mut bridge).unwrap();
        let samples: Vec<u8> = (0..400u16).flat_map(|i| i.to_le_bytes()).collect();
        Frame::Pcm(samples.clone()).write_to(&mut bridge).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut reader = loop {
            if let Some(r) = sink.reader.lock().unwrap().take() {
                break r;
            }
            assert!(std::time::Instant::now() < deadline, "no stream started");
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut got = vec![0; 44 + samples.len()];
        reader.read_exact(&mut got).unwrap();
        assert_eq!(got[..44], wav_header(44_100, 2), "the header first");
        assert_eq!(got[44..], samples[..], "then the samples as they came");
        Frame::End.write_to(&mut bridge).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
