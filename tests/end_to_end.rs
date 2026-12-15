//! Encore's parts together, with the made-up Soloist (`fake-soloist`): the
//! manager hands it the key and starts it, the client talks to its
//! WebSocket, and its tone comes through the real `libpulse.so.0` (the
//! bridge, loaded by its soname) into a pipe, as Matte's player would read.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tvos_encore::audio::{self, Sink};
use tvos_encore::manager::{self, Ask, Config, Manager, Status};
use tvos_encore::soloist::{Command, Event};
use tvos_encore::ws::{self, News};

/// Where the bridge was built, as `libpulse.so.0`.
fn bridge_dir(scratch: &Path) -> PathBuf {
    let target = Path::new(env!("CARGO_BIN_EXE_fake-soloist")).parent().unwrap().to_path_buf();
    let built = target.join("libpulse.so");
    if !built.exists() {
        let ok = std::process::Command::new(env!("CARGO")).args(["build", "-p", "pulse-bridge"]).status().unwrap().success();
        assert!(ok, "building the bridge");
    }
    let dir = scratch.join("lib");
    std::fs::create_dir_all(&dir).unwrap();
    let _ = std::fs::remove_file(dir.join("libpulse.so.0"));
    std::fs::copy(&built, dir.join("libpulse.so.0")).unwrap();
    dir
}

/// The player's side: makes the pipe, reads it all.
struct FakePlayer {
    dir: PathBuf,
    paths: Mutex<mpsc::Sender<String>>,
    heard: Arc<Mutex<Vec<u8>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl Sink for FakePlayer {
    fn start(&self, rate: u32, channels: u16) {
        self.calls.lock().unwrap().push(format!("start {rate} {channels}"));
        let n = self.calls.lock().unwrap().len();
        let path = self.dir.join(format!("stream-{n}.wav"));
        let c = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let heard = self.heard.clone();
        let p = path.clone();
        std::thread::spawn(move || {
            let mut f = std::fs::File::open(p).unwrap();
            let mut buf = [0u8; 4096];
            while let Ok(n) = f.read(&mut buf) {
                if n == 0 {
                    break;
                }
                heard.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        self.paths.lock().unwrap().send(path.to_string_lossy().into_owned()).unwrap();
    }
    fn pause(&self) {
        self.calls.lock().unwrap().push("pause".into());
    }
    fn resume(&self) {
        self.calls.lock().unwrap().push("resume".into());
    }
    fn stop(&self) {
        self.calls.lock().unwrap().push("stop".into());
    }
}

fn until<T>(rx: &Receiver<T>, what: &str, mut f: impl FnMut(&T) -> bool) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(v) if f(&v) => return v,
            Ok(_) => {}
            Err(_) => panic!("waited for {what}"),
        }
    }
}

#[test]
fn encore_runs_soloist_talks_to_it_and_plays_its_sound() {
    let scratch = std::env::temp_dir().join(format!("encore-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let data = scratch.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let lib = bridge_dir(&scratch);

    // The sound path.
    let (ptx, prx) = mpsc::channel();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let player = FakePlayer { dir: scratch.clone(), paths: Mutex::new(ptx), heard: heard.clone(), calls: calls.clone() };
    let socket = scratch.join("run/pulse.sock");
    let server = Arc::new(audio::Server::bind(&socket, player).unwrap());
    let s = server.clone();
    std::thread::spawn(move || {
        while let Ok(p) = prx.recv() {
            s.started(audio::Pipe::Path(p));
        }
    });

    // No key: the manager asks for one.
    let (stx, srx) = mpsc::channel();
    let config = Config {
        data: data.clone(),
        builds: data.join("soloist"),
        lib_dir: lib,
        pulse_socket: socket.clone(),
        device_name: "Test TV".into(),
        soloist: Some(PathBuf::from(env!("CARGO_BIN_EXE_fake-soloist"))),
        // As sandboxed: from a copy in memory.
        from_memory: true,
        url: String::new(),
    };
    let mut m = Manager::spawn(config, move |st| {
        let _ = stx.send(st);
    });
    until(&srx, "a key asked for", |s| *s == Status::NeedKey);
    m.ask(Ask::Key("secret-key-1234".into()));
    let running = until(&srx, "Soloist running", |s| matches!(s, Status::Running { .. }));
    let Status::Running { ws, version, .. } = running else { unreachable!() };
    assert_eq!(version, "9.9.9");

    // The key went on stdin: not in its arguments, not in its log.
    let state = data.join("soloist-data");
    assert_eq!(std::fs::read_to_string(state.join("api-key-stored")).unwrap(), "secret-key-1234");
    let args = std::fs::read_to_string(state.join("args")).unwrap();
    assert!(args.contains("Test TV") && args.contains("127.0.0.1:0") && !args.contains("secret"), "{args}");
    // At full volume: the TV's is the one that counts.
    assert!(args.contains("--initial-volume\n100"), "{args}");
    assert!(!std::fs::read_to_string(data.join("soloist.log")).unwrap_or_default().contains("secret"));

    // Its WebSocket.
    let (ntx, nrx) = mpsc::channel();
    let client = ws::Client::spawn(ws, move |n| {
        let _ = ntx.send(n);
    });
    until(&nrx, "auth_state", |n| matches!(n, News::Event(Event::AuthState { logged_in: true, .. })));
    let st = until(&nrx, "playback_state", |n| matches!(n, News::Event(Event::PlaybackState { .. })));
    let News::Event(Event::PlaybackState { item: Some(item), status, .. }) = st else { panic!("{st:?}") };
    assert_eq!((item.name(), item.by().as_str(), status.as_str()), ("Night Drive", "Ana", "playing"));
    client.send(Command::Pause);
    until(&nrx, "paused", |n| *n == News::Event(Event::PlaybackChanged { status: "paused".into() }));
    client.send(Command::SkipNext);
    until(&nrx, "the next track", |n| matches!(n, News::Event(Event::TrackChanged { item: Some(i) }) if i.name() == "Morning Light"));

    // Its tone: a WAV header for 44.1 kHz stereo, then samples that aren't
    // silence, at the bridge's S16.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while heard.lock().unwrap().len() < 44 + 44_100 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let got = heard.lock().unwrap().clone();
    assert!(got.len() > 44 + 44_100, "heard {} bytes; calls {:?}", got.len(), calls.lock().unwrap());
    assert_eq!(&got[0..4], b"RIFF");
    assert_eq!(u32::from_le_bytes([got[24], got[25], got[26], got[27]]), 44_100);
    let loudest = got[44..].as_chunks::<2>().0.iter().map(|s| i16::from_le_bytes(*s).unsigned_abs()).max().unwrap();
    assert!((15_000..=17_000).contains(&loudest), "a 0.5 tone peaks near 16384: {loudest}");
    assert_eq!(calls.lock().unwrap().first().map(String::as_str), Some("start 44100 2"));

    // Stopped with Encore.
    drop(client);
    m.stop();
    until(&srx, "stopped", |s| *s == Status::Stopped);
    assert!(std::net::TcpStream::connect(ws).is_err(), "Soloist is gone");
    assert!(manager::has_key(&manager::Paths::new(&data, &data.join("soloist"))));
    drop(server);
    let _ = std::fs::remove_dir_all(&scratch);
}
