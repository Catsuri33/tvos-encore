//! Soloist, looked after (decision 0041 in Matte): downloaded from
//! Spotify's CDN into Encore's data (it may not be redistributed), checked
//! for a new build every few days, started with its WebSocket on
//! `127.0.0.1` and its sound through Encore's bridge, started again if it
//! stops, stopped with Encore.
//!
//! The key Soloist logs in with is a secret: in Encore's data, 0600,
//! handed to Soloist on its standard input, never logged.
//!
//! Sandboxed, Encore's folders are all `noexec` (decision 0037 in Matte):
//! Soloist then runs from a sealed copy in memory ([`Config::from_memory`]).

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Where Spotify publishes Soloist for this architecture.
pub fn release_url() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "https://soloist-builds.spotifycdn.com/soloist_release_arm64.tar.gz",
        "arm" => "https://soloist-builds.spotifycdn.com/soloist_release_arm32.tar.gz",
        _ => "https://soloist-builds.spotifycdn.com/soloist_release_x86_64.tar.gz",
    }
}

/// A build stops working this long after it was made.
pub const LIFETIME_DAYS: i64 = 90;
/// How often to look for a new build.
pub const CHECK_EVERY: Duration = Duration::from_secs(3 * 24 * 3600);
/// Warn this long before the build stops working.
pub const WARN_DAYS: i64 = 14;
/// Soloist's exit code when its build has expired.
pub const EXIT_EXPIRED: i32 = 10;
/// The most an archive may be.
const ARCHIVE_LIMIT: u64 = 128 << 20;

/// How Encore runs Soloist.
#[derive(Debug, Clone)]
pub struct Config {
    /// Encore's data directory.
    pub data: PathBuf,
    /// Where downloaded Soloist builds go: in Encore's own folder
    /// (/data/apps/<id>), the one place Matte lets an app run programs
    /// from (the rest of /data is noexec).
    pub builds: PathBuf,
    /// Where the package's `libpulse.so.0` is.
    pub lib_dir: PathBuf,
    /// The bridge's socket (`audio::Server`).
    pub pulse_socket: PathBuf,
    /// The name phones show.
    pub device_name: String,
    /// A Soloist to run as it is, never downloaded (tests; `ENCORE_SOLOIST`).
    pub soloist: Option<PathBuf>,
    /// Run Soloist from a copy in memory, not from its file: sandboxed,
    /// where nothing on a disk may run but the app's own image.
    pub from_memory: bool,
    pub url: String,
}

/// Where things are: Soloist's builds in `builds`, the rest in Encore's data.
pub struct Paths {
    pub key: PathBuf,
    pub certs: PathBuf,
    pub builds: PathBuf,
    pub current: PathBuf,
    pub previous: PathBuf,
    pub staging: PathBuf,
    pub etag: PathBuf,
    pub checked: PathBuf,
    /// Soloist's own `--data-dir`.
    pub state: PathBuf,
    pub cache: PathBuf,
    pub home: PathBuf,
    pub log: PathBuf,
}

impl Paths {
    pub fn new(data: &Path, builds: &Path) -> Paths {
        let builds = builds.to_path_buf();
        Paths {
            key: data.join("api-key"),
            certs: data.join("certs.pem"),
            current: builds.join("current"),
            previous: builds.join("previous"),
            staging: builds.join("staging"),
            etag: builds.join("etag"),
            checked: builds.join("checked"),
            builds,
            state: data.join("soloist-data"),
            cache: data.join("soloist-cache"),
            home: data.join("soloist-home"),
            log: data.join("soloist.log"),
        }
    }
}

/// What the viewer is told.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// No key yet: setting up.
    NeedKey,
    /// Getting Soloist: this much so far.
    Downloading {
        bytes: u64,
    },
    Starting,
    /// Soloist is up: its WebSocket, its version, and how long it has left.
    Running {
        ws: SocketAddr,
        version: String,
        days_left: Option<i64>,
    },
    /// Spotify didn't take the key.
    BadKey,
    /// Words for the viewer.
    Failed(String),
    Stopped,
}

/// What Encore asks of the manager.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// Save this key (it isn't logged) and start.
    Key(String),
    Rename(String),
    /// Try again after a failure.
    Retry,
    /// Forget the key and the account: Soloist's data goes too.
    Forget,
    Stop,
}

pub struct Manager {
    tx: Sender<Ask>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Manager {
    /// Start looking after Soloist, telling `status` (on the manager's thread).
    pub fn spawn(config: Config, status: impl Fn(Status) + Send + 'static) -> Manager {
        let (tx, rx) = mpsc::channel();
        let thread =
            std::thread::Builder::new().name("encore-soloist".into()).spawn(move || Run::new(config, rx, Box::new(status)).run()).expect("spawn the manager");
        Manager { tx, thread: Some(thread) }
    }

    pub fn ask(&self, a: Ask) {
        let _ = self.tx.send(a);
    }

    /// Stop Soloist and wait for it (at most a few seconds).
    pub fn stop(&mut self) {
        let _ = self.tx.send(Ask::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.stop();
    }
}

// --- The key ----------------------------------------------------------------

/// Whether `key` looks like a key: no spaces, printable, not absurdly long.
pub fn plausible_key(key: &str) -> bool {
    let k = key.trim();
    (8..=512).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_graphic())
}

pub fn has_key(p: &Paths) -> bool {
    std::fs::metadata(&p.key).is_ok_and(|m| m.len() > 0)
}

/// Save the key, 0600, replacing the old one at once.
pub fn save_key(p: &Paths, key: &str) -> std::io::Result<()> {
    if let Some(d) = p.key.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.key.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(key.trim().as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, &p.key)
}

fn read_key(p: &Paths) -> Option<String> {
    std::fs::read_to_string(&p.key).ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
}

// --- Certificates -------------------------------------------------------------

/// The Mozilla roots as PEM, for Soloist's `SSL_CERT_FILE`: Matte has no CA
/// bundle of its own.
pub fn roots_pem() -> String {
    use base64::Engine;
    let mut out = String::new();
    for der in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        out.push_str("-----BEGIN CERTIFICATE-----\n");
        for line in b64.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).unwrap_or_default());
            out.push('\n');
        }
        out.push_str("-----END CERTIFICATE-----\n");
    }
    out
}

fn write_certs(p: &Paths) -> std::io::Result<()> {
    let pem = roots_pem();
    if std::fs::read_to_string(&p.certs).is_ok_and(|c| c == pem) {
        return Ok(());
    }
    let tmp = p.certs.with_extension("tmp");
    std::fs::write(&tmp, pem)?;
    std::fs::rename(tmp, &p.certs)
}

// --- Builds -------------------------------------------------------------------

/// What `soloist --version` says: "soloist 2.0.0.8 build 1796644905
/// (20261207) (g9ed23c064a) (linux/x86_64)". The version and the day it
/// was built (days since 1970).
pub fn parse_version(out: &str) -> Option<(String, Option<i64>)> {
    let line = out.lines().find(|l| l.trim_start().starts_with("soloist "))?;
    let version = line.split_whitespace().nth(1)?.to_string();
    let date = line.split(['(', ')']).map(str::trim).find(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit())).and_then(|d| {
        let (y, m, dd) = (d[0..4].parse().ok()?, d[4..6].parse().ok()?, d[6..8].parse().ok()?);
        days_from_civil(y, m, dd)
    });
    Some((version, date))
}

/// Days since 1970-01-01 of a date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

pub fn today() -> i64 {
    (SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / 86_400) as i64
}

/// The days a build made on `built` has left.
pub fn days_left(built: i64, today: i64) -> i64 {
    built + LIFETIME_DAYS - today
}

/// A program, ready to run: its file, or a sealed copy of it in memory
/// (`from_memory`), run through `/proc/<pid>/fd/<n>`. The copy is freed
/// when this is dropped; a process started from it keeps it as long as
/// it runs.
pub struct Program {
    path: PathBuf,
    _memory: Option<OwnedFd>,
}

/// The dynamic loader the payload carries for Soloist. A copy in memory is
/// run through it: executed directly, its `/proc/self/exe` would be
/// `/memfd:soloist (deleted)`, which Soloist 2.0 resolves at start and
/// aborts on ("in canonical: No such file or directory").
#[cfg(target_arch = "x86_64")]
const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";
#[cfg(target_arch = "aarch64")]
const LOADER: &str = "/lib/ld-linux-aarch64.so.1";
#[cfg(target_arch = "arm")]
const LOADER: &str = "/lib/ld-linux-armhf.so.3";

impl Program {
    pub fn new(exe: &Path, from_memory: bool) -> std::io::Result<Program> {
        if !from_memory {
            return Ok(Program { path: exe.to_path_buf(), _memory: None });
        }
        // Close-on-exec: Soloist runs it through Encore's own fd table.
        let fd = unsafe { libc::memfd_create(c"soloist".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        std::io::copy(&mut std::fs::File::open(exe)?, &mut file)?;
        // Nothing may change it now.
        let seals = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let path = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd()));
        Ok(Program { path, _memory: Some(file.into()) })
    }

    pub fn command(&self) -> Command {
        if self._memory.is_some() {
            let mut c = Command::new(LOADER);
            c.arg("--argv0").arg("soloist").arg(&self.path);
            return c;
        }
        let mut c = Command::new(&self.path);
        c.arg0("soloist");
        c
    }
}

/// Soloist's version and build day, asked of the program itself, with the
/// libraries it runs with (`lib_dir`): sandboxed, glibc is there and
/// nowhere else, so without them it can't even load.
fn version_of(exe: &Path, from_memory: bool, lib_dir: &Path) -> Option<(String, Option<i64>)> {
    let program = Program::new(exe, from_memory).map_err(|e| log::warn!("encore: Soloist in memory: {e}")).ok()?;
    let out = program.command().arg("--version").env_clear().env("LD_LIBRARY_PATH", lib_dir).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_version(&String::from_utf8_lossy(&out.stdout))
}

/// Unpack a release archive's files into `dir`: the program and its
/// notes, nothing else, nowhere else.
pub fn unpack(archive: &[u8], dir: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let mut found = false;
    for entry in tar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        let name =
            path.components().filter(|c| !matches!(c, std::path::Component::CurDir)).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>();
        let [name] = name.as_slice() else { continue };
        if !matches!(name.as_str(), "soloist" | "CHANGELOG.md" | "THIRD_PARTY_LICENSES.txt") {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let out = dir.join(name);
        std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
        if name == "soloist" {
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
            found = true;
        }
    }
    if found {
        Ok(())
    } else {
        Err("the archive has no soloist program".into())
    }
}

/// Put the staged build in place: the current one becomes the previous.
fn swap_in(p: &Paths) -> std::io::Result<()> {
    if p.current.exists() {
        let _ = std::fs::remove_dir_all(&p.previous);
        std::fs::rename(&p.current, &p.previous)?;
    }
    std::fs::rename(&p.staging, &p.current)
}

/// Go back to the previous build, if it ever worked.
fn swap_back(p: &Paths) -> bool {
    if !p.previous.join(".worked").exists() {
        return false;
    }
    let _ = std::fs::remove_dir_all(&p.current);
    std::fs::rename(&p.previous, &p.current).is_ok()
}

fn check_due(p: &Paths) -> bool {
    let last = std::fs::read_to_string(&p.checked).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    now.saturating_sub(last) >= CHECK_EVERY.as_secs()
}

fn mark_checked(p: &Paths) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let _ = std::fs::write(&p.checked, now.to_string());
}

// --- The manager's thread -------------------------------------------------------

struct Run {
    config: Config,
    paths: Paths,
    rx: Receiver<Ask>,
    status: Box<dyn Fn(Status) + Send>,
    http: matte_http::Client,
    child: Option<Child>,
    started_at: Instant,
    /// Starts that failed in a row.
    failures: u32,
    /// Waiting for the viewer (a key, Retry).
    held: bool,
    last: Option<Status>,
}

impl Run {
    fn new(config: Config, rx: Receiver<Ask>, status: Box<dyn Fn(Status) + Send>) -> Run {
        let paths = Paths::new(&config.data, &config.builds);
        Run {
            config,
            paths,
            rx,
            status,
            http: matte_http::Client::new(Duration::from_secs(10), Duration::from_secs(600)),
            child: None,
            started_at: Instant::now(),
            failures: 0,
            held: false,
            last: None,
        }
    }

    fn tell(&mut self, s: Status) {
        if self.last.as_ref() != Some(&s) {
            self.last = Some(s.clone());
            (self.status)(s);
        }
    }

    fn run(mut self) {
        loop {
            if self.child.is_none() && !self.held {
                self.start();
            }
            match self.rx.recv_timeout(Duration::from_millis(250)) {
                Ok(Ask::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    self.kill();
                    self.tell(Status::Stopped);
                    return;
                }
                Ok(Ask::Key(k)) => {
                    if let Err(e) = save_key(&self.paths, &k) {
                        log::error!("encore: saving the key: {e}");
                        self.tell(Status::Failed("The key couldn't be saved on this TV.".into()));
                        continue;
                    }
                    log::info!("encore: a new key was saved");
                    self.restart();
                }
                Ok(Ask::Rename(n)) => {
                    self.config.device_name = n;
                    self.restart();
                }
                Ok(Ask::Retry) => self.restart(),
                Ok(Ask::Forget) => {
                    self.kill();
                    let _ = std::fs::remove_file(&self.paths.key);
                    let _ = std::fs::remove_dir_all(&self.paths.state);
                    log::info!("encore: the key and the account were forgotten");
                    self.restart();
                }
                Err(RecvTimeoutError::Timeout) => self.watch(),
            }
        }
    }

    fn restart(&mut self) {
        self.kill();
        self.failures = 0;
        self.held = false;
        self.last = None;
    }

    /// See whether Soloist is still up.
    fn watch(&mut self) {
        let Some(child) = self.child.as_mut() else { return };
        let Ok(Some(exit)) = child.try_wait() else { return };
        self.child = None;
        let code = exit.code();
        let tail = log_tail(&self.paths.log);
        log::warn!("encore: Soloist stopped ({exit})");
        if code == Some(EXIT_EXPIRED) {
            // Too old: get a new one now.
            let _ = std::fs::remove_file(&self.paths.checked);
            let _ = std::fs::remove_file(&self.paths.etag);
            self.failures += 1;
        } else if tail.to_ascii_lowercase().contains("api key") {
            self.held = true;
            self.tell(Status::BadKey);
            return;
        } else if self.started_at.elapsed() > Duration::from_secs(60) {
            // It ran a while: start it again.
            self.failures = 0;
        } else {
            self.failures += 1;
            if self.failures == 2 && self.config.soloist.is_none() && !self.paths.current.join(".worked").exists() && swap_back(&self.paths) {
                log::warn!("encore: the new Soloist doesn't start; back to the previous one");
            }
        }
        if self.failures >= 3 {
            self.held = true;
            self.tell(Status::Failed("Spotify's player keeps stopping.".into()));
        }
    }

    fn start(&mut self) {
        if !has_key(&self.paths) {
            self.held = true;
            self.tell(Status::NeedKey);
            return;
        }
        let exe = match self.config.soloist.clone() {
            Some(exe) => exe,
            None => match self.install() {
                Ok(exe) => exe,
                Err(why) => {
                    self.held = true;
                    self.tell(Status::Failed(why));
                    return;
                }
            },
        };
        self.tell(Status::Starting);
        match self.spawn(&exe) {
            Ok((child, ws)) => {
                self.child = Some(child);
                self.started_at = Instant::now();
                let _ = std::fs::write(exe.with_file_name(".worked"), b"");
                let (version, built) = version_of(&exe, self.config.from_memory, &self.config.lib_dir).unwrap_or_default();
                let days_left = built.map(|b| days_left(b, today()));
                self.tell(Status::Running { ws, version, days_left });
            }
            Err(why) => {
                log::error!("encore: starting Soloist: {why}");
                self.failures += 1;
                if self.failures >= 3 {
                    self.held = true;
                    self.tell(Status::Failed("Spotify's player doesn't start.".into()));
                } else {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
    }

    /// The Soloist to run: downloaded if there is none, a new one if it is
    /// time to look and there is one.
    fn install(&mut self) -> Result<PathBuf, String> {
        std::fs::create_dir_all(&self.paths.builds).map_err(|e| e.to_string())?;
        let exe = self.paths.current.join("soloist");
        let have = exe.exists();
        if have && !check_due(&self.paths) {
            return Ok(exe);
        }
        if !have {
            self.tell(Status::Downloading { bytes: 0 });
        }
        let etag = if have { std::fs::read_to_string(&self.paths.etag).ok() } else { None };
        match self.download(etag.as_deref(), !have) {
            Ok(true) => log::info!("encore: a new Soloist is in place"),
            Ok(false) => log::info!("encore: Soloist is up to date"),
            Err(e) if have => {
                log::warn!("encore: looking for a new Soloist: {e}");
                let built = version_of(&exe, self.config.from_memory, &self.config.lib_dir).and_then(|v| v.1);
                if built.is_some_and(|b| days_left(b, today()) <= 0) {
                    return Err("Spotify's player is out of date, and the new one can't be downloaded.".into());
                }
                return Ok(exe);
            }
            Err(e) => {
                log::warn!("encore: downloading Soloist: {e}");
                return Err("Spotify's player couldn't be downloaded. Check the TV's connection to the internet.".into());
            }
        }
        Ok(exe)
    }

    /// Get the archive unless it hasn't changed; whether a new build is in.
    fn download(&mut self, etag: Option<&str>, show: bool) -> Result<bool, String> {
        // A first look: has it changed?
        let fetched = self.http.get_cached(&self.config.url, &Vec::new(), ARCHIVE_LIMIT, etag).map_err(|e| e.to_string())?;
        let (bytes, etag) = match fetched {
            matte_http::Fetched::NotModified => {
                mark_checked(&self.paths);
                return Ok(false);
            }
            matte_http::Fetched::Body { bytes, etag, .. } => (bytes, etag),
        };
        if show {
            self.tell(Status::Downloading { bytes: bytes.len() as u64 });
        }
        unpack(&bytes, &self.paths.staging)?;
        let staged = self.paths.staging.join("soloist");
        if version_of(&staged, self.config.from_memory, &self.config.lib_dir).is_none() {
            let _ = std::fs::remove_dir_all(&self.paths.staging);
            return Err("the new build doesn't run here".into());
        }
        swap_in(&self.paths).map_err(|e| e.to_string())?;
        if let Some(e) = etag {
            let _ = std::fs::write(&self.paths.etag, e);
        }
        mark_checked(&self.paths);
        Ok(true)
    }

    /// Start Soloist and wait for its WebSocket.
    fn spawn(&mut self, exe: &Path) -> Result<(Child, SocketAddr), String> {
        let p = &self.paths;
        for d in [&p.state, &p.cache, &p.home] {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        write_certs(p).map_err(|e| e.to_string())?;
        let no_pipewire = p.home.join("no-pipewire");
        let _ = std::fs::create_dir_all(&no_pipewire);
        let env = |c: &mut Command| {
            c.env_clear()
                .env("HOME", &p.home)
                .env("PATH", "/usr/bin:/bin")
                .env("LD_LIBRARY_PATH", &self.config.lib_dir)
                .env(pulse::wire::SOCKET_ENV, &self.config.pulse_socket)
                .env("SSL_CERT_FILE", &p.certs)
                .env("XDG_RUNTIME_DIR", &no_pipewire)
                .env("PIPEWIRE_RUNTIME_DIR", &no_pipewire)
                .env("LANG", "C.UTF-8");
        };

        // The key, on its standard input: never in its arguments.
        let key = read_key(p).ok_or("no key")?;
        let program = Program::new(exe, self.config.from_memory).map_err(|e| format!("Soloist in memory: {e}"))?;
        let mut setup = program.command();
        setup.args(["setup-api-key", "--data-dir"]).arg(&p.state).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        env(&mut setup);
        let mut setup = setup.spawn().map_err(|e| e.to_string())?;
        if let Some(mut stdin) = setup.stdin.take() {
            let _ = stdin.write_all(format!("{key}\n").as_bytes());
        }
        let ok = wait_timeout(&mut setup, Duration::from_secs(10)).is_some_and(|s| s.success());
        if !ok {
            let _ = setup.kill();
            return Err("Soloist didn't take the key".into());
        }

        let port_file = p.state.join("ws.port");
        let _ = std::fs::remove_file(&port_file);
        let log = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&p.log).map_err(|e| e.to_string())?;
        let mut cmd = program.command();
        cmd.arg("--device-name")
            .arg(&self.config.device_name)
            .arg("--data-dir")
            .arg(&p.state)
            .arg("--cache-dir")
            .arg(&p.cache)
            .args(["--cache-size", "300", "--ws", "127.0.0.1:0"])
            // Soloist starts at 40 otherwise, a sixteenth of the amplitude:
            // the TV's volume is the one that counts.
            .args(["--initial-volume", "100"])
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
        env(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(port) = std::fs::read_to_string(&port_file).ok().and_then(|s| s.trim().parse::<u16>().ok()).filter(|p| *p != 0) {
                return Ok((child, SocketAddr::from(([127, 0, 0, 1], port))));
            }
            if let Ok(Some(exit)) = child.try_wait() {
                let tail = log_tail(&p.log);
                if exit.code() == Some(EXIT_EXPIRED) {
                    let _ = std::fs::remove_file(&p.checked);
                    let _ = std::fs::remove_file(&p.etag);
                }
                return Err(format!("Soloist stopped ({exit}): {}", tail.lines().last().unwrap_or_default()));
            }
            if Instant::now() > until {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Soloist didn't open its WebSocket".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Stop Soloist: politely, then not.
    fn kill(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        if wait_timeout(&mut child, Duration::from_secs(3)).is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_timeout(child: &mut Child, t: Duration) -> Option<std::process::ExitStatus> {
    let until = Instant::now() + t;
    loop {
        if let Ok(Some(s)) = child.try_wait() {
            return Some(s);
        }
        if Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The end of Soloist's log, without the dynamic loader's own lines:
/// Soloist starts its crash reporter from `/proc/self/exe`, the loader when
/// it runs from memory, which refuses the reporter's options. Soloist runs
/// without it, and those lines are never why it stopped.
fn log_tail(path: &Path) -> String {
    let text = std::fs::read(path).unwrap_or_default();
    let start = text.len().saturating_sub(2048);
    let usage = format!("Try '{LOADER} --help'");
    let refused = format!("{LOADER}: unrecognized option '--type=crashpad-handler'");
    String::from_utf8_lossy(&text[start..]).lines().filter(|l| !l.starts_with(&usage) && !l.starts_with(&refused)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crash_reporter_s_refusal_is_not_why_soloist_stopped() {
        let log = std::env::temp_dir().join(format!("encore-log-tail-{}", std::process::id()));
        let refusal = format!("{LOADER}: unrecognized option '--type=crashpad-handler'\nTry '{LOADER} --help' for more information.\n");
        std::fs::write(&log, format!("Error: no network\n{refusal}")).unwrap();
        assert_eq!(log_tail(&log), "Error: no network");
        // The loader's other complaints are.
        let missing = format!("{LOADER}: error while loading shared libraries: libatomic.so.1");
        std::fs::write(&log, format!("{refusal}{missing}\n")).unwrap();
        assert_eq!(log_tail(&log), missing);
        std::fs::remove_file(&log).unwrap();
    }

    #[test]
    fn the_version_says_when_the_build_expires() {
        let (v, built) = parse_version("soloist 2.0.0.8 build 1796644905 (20261207) (g9ed23c064a) (linux/x86_64)\n").unwrap();
        assert_eq!(v, "2.0.0.8");
        let built = built.unwrap();
        assert_eq!(built, days_from_civil(2026, 12, 7).unwrap());
        assert_eq!(days_left(built, built + 80), 10);
        assert_eq!(days_from_civil(1970, 1, 1), Some(0));
        assert_eq!(days_from_civil(2000, 3, 1), Some(11_017));
        assert!(parse_version("nothing").is_none());
    }

    #[test]
    fn the_version_is_asked_with_soloists_libraries() {
        // Sandboxed, glibc is only in the lib folder: a Soloist that can't
        // find it doesn't run, and a good download would be thrown away.
        let dir = std::env::temp_dir().join(format!("encore-version-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("soloist");
        let script =
            "#!/bin/sh\n[ \"$LD_LIBRARY_PATH\" = /app/lib ] || exit 127\necho 'soloist 2.0.0.30 build 1797314500 (20261215) (g9ed23c064a) (linux/x86_64)'\n";
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (v, built) = version_of(&exe, false, Path::new("/app/lib")).unwrap();
        assert_eq!(v, "2.0.0.30");
        assert_eq!(built, days_from_civil(2026, 12, 15));
        assert!(version_of(&exe, false, Path::new("/elsewhere")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_are_kept_private() {
        let dir = std::env::temp_dir().join(format!("encore-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = Paths::new(&dir, &dir.join("soloist"));
        assert!(!has_key(&p));
        save_key(&p, "  abcdefgh1234 \n").unwrap();
        assert!(has_key(&p));
        assert_eq!(read_key(&p).as_deref(), Some("abcdefgh1234"));
        assert_eq!(std::fs::metadata(&p.key).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(plausible_key("abcdefgh1234") && !plausible_key("has space in it") && !plausible_key("short"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_archive_gives_the_program_and_nothing_outside() {
        let mut tar = tar::Builder::new(Vec::new());
        for (name, body) in [("soloist", &b"#!/bin/sh\n"[..]), ("CHANGELOG.md", b"# x"), ("../evil", b"no"), ("sub/other", b"no")] {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            // set_path refuses "..": write the name in place.
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_cksum();
            tar.append(&h, body).unwrap();
        }
        let raw = tar.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        let archive = gz.finish().unwrap();
        let dir = std::env::temp_dir().join(format!("encore-unpack-{}", std::process::id()));
        unpack(&archive, &dir.join("x")).unwrap();
        let mut names: Vec<_> = std::fs::read_dir(dir.join("x")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["CHANGELOG.md", "soloist"]);
        assert_eq!(std::fs::metadata(dir.join("x/soloist")).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(!dir.join("evil").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_roots_are_pem() {
        let pem = roots_pem();
        assert!(pem.matches("BEGIN CERTIFICATE").count() > 100);
    }
}
