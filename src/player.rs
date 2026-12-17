//! Soloist and what plays: starting it, its WebSocket's news, the sound
//! into Matte's stream, and starting music from the screens.

use crate::nav::Page;
use crate::{exe_dir, post, Encore};
use matte_app::Tone;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tvos_encore::audio::{self, SinkCall};
use tvos_encore::catalog::{self, Item, Kind};
use tvos_encore::manager::{self, Ask, Config, Manager, Status};
use tvos_encore::soloist::{Command, Playback};
use tvos_encore::spotify::Play;
use tvos_encore::ws::{self, News};

/// Where the name phones show is kept.
const NAME_KEY: &str = "device-name";

pub struct Player {
    pub manager: Option<Manager>,
    pub status: Status,
    pub client: Option<ws::Client>,
    pub playback: Playback,
    pub audio: Option<audio::Server>,
    /// The name phones show.
    pub device_name: String,
    /// The expiry warning was shown this run.
    warned: bool,
    /// An episode Soloist was asked to play, and where it should be once
    /// it plays.
    pub seek_to: Option<(String, u64)>,
}

impl Player {
    pub fn new(device_name: String) -> Player {
        Player { manager: None, status: Status::NeedKey, client: None, playback: Playback::default(), audio: None, device_name, warned: false, seek_to: None }
    }

    pub fn ask(&self, a: Ask) {
        if let Some(m) = &self.manager {
            m.ask(a);
        }
    }

    pub fn send(&self, c: Command) {
        log::info!("encore: {c:?}");
        if let Some(cl) = &self.client {
            cl.send(c);
        }
    }

    pub fn need_key(&self) -> bool {
        self.status == Status::NeedKey
    }

    pub fn running(&self) -> bool {
        matches!(self.status, Status::Running { .. })
    }

    pub fn playing_uri(&self) -> String {
        self.playback.item.as_ref().map(|i| i.uri.clone()).unwrap_or_default()
    }

    pub fn play_pause(&self) {
        self.send(if self.playback.playing() { Command::Pause } else { Command::Play });
    }
}

/// Matte supplies the display name at launch. Its hostname loses spaces,
/// case and accents. Older sandboxes have only the placeholder "app".
fn system_name(display: Option<&str>, hostname: Option<&str>) -> String {
    display
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .or_else(|| hostname.map(str::trim).filter(|h| !matches!(*h, "" | "localhost" | "(none)" | "app")))
        .unwrap_or("TV")
        .to_owned()
}

fn default_name() -> String {
    let display = std::env::var("MATTE_DEVICE_NAME").ok();
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").ok();
    system_name(display.as_deref(), hostname.as_deref())
}

pub fn device_name(store: &matte_storage::LocalStorage) -> String {
    store.get_string(NAME_KEY).ok().flatten().filter(|n| !n.trim().is_empty()).unwrap_or_else(default_name)
}

fn save_name(store: &matte_storage::LocalStorage, text: &str) -> std::io::Result<()> {
    match text.trim() {
        "" => store.remove(NAME_KEY).map(|_| ()),
        name => store.set(NAME_KEY, name),
    }
}

pub fn expiry_text(days: i64) -> String {
    if days <= 0 {
        "Spotify's player is out of date and can't update: connect the TV to the internet.".into()
    } else {
        format!("Spotify's player stops working in {days} days unless it updates: keep the TV online.")
    }
}

/// Where Soloist's builds go. Installed the old way: Encore's own folder,
/// next to bin/ and lib/, as Matte runs programs only from apps' folders.
/// Sandboxed: its data, as nothing on a disk runs there (Soloist runs from
/// memory), and its image is read-only.
fn builds_dir(sandboxed: bool, data: &Path) -> PathBuf {
    if sandboxed {
        data.join("soloist")
    } else {
        exe_dir().join("../soloist")
    }
}

impl Encore {
    pub fn start_soloist(&mut self, data: &Path) {
        // The bridge's socket: short, for a Unix socket's path.
        let socket = data.join("run/pulse.sock");
        let post_sink: audio::Post = Arc::new(|call| post(move |e| e.sink(call)));
        match audio::Server::bind(&socket, audio::Posting(post_sink)) {
            Ok(s) => self.player.audio = Some(s),
            Err(err) => log::error!("encore: the sound socket: {err}"),
        }
        if !self.app.has_audio() {
            log::warn!("encore: this Matte has no audio streams; Soloist's sound goes nowhere");
        }
        let config = Config {
            data: data.to_path_buf(),
            builds: builds_dir(self.app.sandboxed(), data),
            lib_dir: exe_dir().join("../lib"),
            pulse_socket: socket,
            device_name: self.player.device_name.clone(),
            soloist: std::env::var_os("ENCORE_SOLOIST").map(PathBuf::from),
            from_memory: self.app.sandboxed(),
            url: manager::release_url().into(),
        };
        self.player.manager = Some(Manager::spawn(config, |s| post(move |e| e.status(s))));
    }

    pub fn shutdown(&mut self) {
        self.note_episode();
        // Home's row as it is now (Home stops Encore).
        self.publish_home();
        self.player.client = None;
        self.account.pairing = None;
        if let Some(mut m) = self.player.manager.take() {
            m.stop();
        }
        self.player.audio = None;
    }

    /// The bridge's stream, for the system's.
    fn sink(&mut self, call: SinkCall) {
        match call {
            SinkCall::Start { rate, channels } => self.app.audio_start(rate, channels),
            SinkCall::Pause => self.app.audio_pause(),
            SinkCall::Resume => self.app.audio_resume(),
            SinkCall::Stop => self.app.audio_stop(),
        }
    }

    /// What the manager says about Soloist.
    pub fn status(&mut self, s: Status) {
        if let (Status::Running { ws, .. }, false) = (&s, matte_app::headless()) {
            let addr = *ws;
            self.player.playback = Playback::default();
            self.player.client = Some(ws::Client::spawn(addr, |n| post(move |e| e.news(n))));
        } else {
            self.player.client = None;
        }
        if let Status::Running { days_left: Some(d), .. } = &s {
            if *d <= manager::WARN_DAYS && !self.player.warned {
                self.player.warned = true;
                self.app.notify(expiry_text(*d), Tone::Warning);
            }
        }
        self.player.status = s;
        self.soloist_changed();
        if self.player.running() && !self.music.fresh {
            self.load_catalog();
        }
        self.open_pending_link();
    }

    /// What Soloist's WebSocket says.
    pub fn news(&mut self, n: News) {
        match n {
            News::Connected => {
                self.player.send(Command::GetAuthState);
                self.player.send(Command::GetState);
                self.player.send(Command::GetQueue(50));
            }
            News::Event(ev) => {
                use tvos_encore::soloist::Event as E;
                // An episode playing: where it was, in case it changes.
                let was = self
                    .player
                    .playback
                    .item
                    .as_ref()
                    .and_then(Item::from_entity)
                    .filter(|i| i.kind == Kind::Episode)
                    .map(|i| (i, self.player.playback.position.at(self.now()) as u64));
                let had_track = self.player.playback.has_track();
                let old_uri = self.player.playing_uri();
                let new_queue = matches!(ev, E::TrackChanged { .. } | E::ContextChanged { .. });
                if !self.player.playback.apply(ev) {
                    return;
                }
                let uri = self.player.playing_uri();
                if uri != old_uri {
                    // The episode that played: where it stopped.
                    if let Some((item, at)) = &was {
                        self.note_episode_at(item, *at, true);
                    }
                    self.check_saved(&uri);
                }
                // What plays, in the recent list: Soloist tells the URI
                // first and its name and cover a moment later.
                self.remember_playing();
                // An episode resuming through Soloist alone: there now.
                if let Some((want, at)) = self.player.seek_to.clone() {
                    if want == uri && self.player.playback.playing() {
                        self.player.seek_to = None;
                        self.player.send(Command::Seek(at));
                    }
                }
                // Where an episode is (paused, sought).
                if self.player.seek_to.is_none() {
                    self.note_episode();
                }
                if new_queue {
                    self.player.send(Command::GetQueue(50));
                }
                // A phone picked the TV: show what plays, unless the
                // viewer is somewhere in the app.
                if !had_track && self.player.playback.has_track() && self.nav.pages.is_empty() && self.nav.on_bar && !self.account.setup {
                    self.open(Page::now_playing());
                }
                if !self.player.playback.has_track() {
                    self.nav.pages.retain(|p| !matches!(p, Page::NowPlaying { .. } | Page::Queue { .. }));
                }
            }
            News::Disconnected(why) => log::warn!("encore: Soloist's WebSocket: {why}"),
        }
        self.open_pending_link();
    }

    fn remember_playing(&mut self) {
        let Some(item) = self.player.playback.item.as_ref().and_then(Item::from_entity) else {
            return;
        };
        // Not before it has a name; once only (Soloist says a lot).
        if item.title.is_empty() || self.music.recent.recent.first() == Some(&item) {
            return;
        }
        self.music.recent.remember(item);
        self.music.touch();
        if let Err(err) = self.app.local_storage().set_json(catalog::RECENT_KEY, &self.music.recent) {
            log::warn!("encore: recent music couldn't be saved: {err}");
        }
        self.publish_home();
    }

    /// The name phones show, from the keyboard.
    pub fn rename(&mut self, text: &str) {
        if !text.trim().is_empty() && text.trim() == self.player.device_name {
            return;
        }
        let store = self.app.local_storage();
        if let Err(err) = save_name(store, text) {
            log::warn!("encore: could not save the Spotify name: {err}");
            self.app.flash("Couldn't save the name", Tone::Warning);
            return;
        }
        let name = device_name(store);
        if name != self.player.device_name {
            self.player.device_name = name.clone();
            self.player.ask(Ask::Rename(name));
        }
    }

    /// Start music on the TV: through the Web API, in its context, when
    /// the TV is one of the signed-in account's devices; Soloist alone
    /// otherwise (`fallback`, a URI Soloist plays).
    /// Where an episode playing is: noted, and saved every 10 s while it
    /// plays (at once when it pauses, changes or finishes).
    pub fn note_episode(&mut self) {
        let Some(item) = self.player.playback.item.as_ref().and_then(Item::from_entity) else { return };
        let at = self.player.playback.position.at(self.now()) as u64;
        self.note_episode_at(&item, at, !self.player.playback.playing());
    }

    fn note_episode_at(&mut self, item: &Item, at_ms: u64, now: bool) {
        if item.kind != Kind::Episode {
            return;
        }
        let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let changed = self.music.episodes.note(item, at_ms, item.duration_ms, when);
        if changed {
            self.music.touch();
        }
        let due = self.music.episodes_saved.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(10));
        if changed || now || due {
            self.music.episodes_saved = Some(std::time::Instant::now());
            if let Err(err) = self.app.local_storage().set_json(tvos_encore::episodes::KEY, &self.music.episodes) {
                log::warn!("encore: where the episode is couldn't be saved: {err}");
            }
        }
        if changed {
            self.publish_home();
        }
    }

    /// Start `play`; `at_ms` into its first song or episode (an episode
    /// resuming).
    pub fn play(&mut self, play: Play, fallback: String, shuffle: bool, at_ms: u64) {
        if !self.player.playback.logged_in && !matte_app::headless() {
            self.app.flash(format!("Pick “{}” once in Spotify on your phone first", self.player.device_name), Tone::Warning);
            return;
        }
        log::info!("encore: {play:?}");
        let soloist = move |e: &mut Encore| {
            if !e.player.playback.active {
                e.player.send(Command::Activate);
            }
            // Soloist starts it from the top: seek once it's playing.
            e.player.seek_to = (at_ms > 0).then(|| (fallback.clone(), at_ms));
            e.player.send(Command::PlayUri(fallback));
            e.player.send(Command::SetShuffle(shuffle));
        };
        if !self.account.signed_in() || matte_app::headless() {
            soloist(self);
        } else {
            let name = self.player.device_name.clone();
            self.web(
                move |api| api.play_on(&name, &play, at_ms),
                move |e, r| match r {
                    Ok(()) => {
                        e.player.seek_to = None;
                        e.player.send(Command::SetShuffle(shuffle));
                    }
                    Err(err) => {
                        log::info!("encore: playing through Soloist alone: {err}");
                        soloist(e);
                    }
                },
            );
        }
        self.open(Page::now_playing());
    }

    pub fn add_to_queue(&mut self, item: &Item) {
        if item.queueable() {
            self.player.send(Command::AddToQueue(item.uri.clone()));
            self.app.flash(format!("“{}” is up next", item.title), Tone::Success);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotify_shows_the_matte_name_with_accents_and_spaces() {
        assert_eq!(system_name(Some("Télé du salon"), Some("tele-du-salon")), "Télé du salon");
        assert_eq!(system_name(Some("Bedroom TV"), None), "Bedroom TV");
    }

    #[test]
    fn older_boxes_fall_back_to_the_hostname_or_tv() {
        assert_eq!(system_name(Some("  "), Some("living-room\n")), "living-room");
        for hostname in [None, Some("app"), Some("localhost"), Some("(none)"), Some(" ")] {
            assert_eq!(system_name(None, hostname), "TV");
        }
    }

    #[test]
    fn clearing_a_custom_name_restores_automatic_naming() {
        let dir = std::env::temp_dir().join(format!("encore-name-{}", std::process::id()));
        let store = matte_storage::LocalStorage::new(&dir);
        save_name(&store, "  My speaker  ").unwrap();
        assert_eq!(device_name(&store), "My speaker");
        save_name(&store, " ").unwrap();
        assert!(!store.contains(NAME_KEY));
        assert_eq!(device_name(&store), default_name());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
