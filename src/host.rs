//! What Encore asks of Matte, installed either way: the old way (a package
//! in `/data/apps`, `matte-app`, the shell's socket on fd 3) or sandboxed
//! (an OCI app, `matte-sdk`, the system's APIs in `$MATTE_API_DIR`).
//!
//! [`Host`] has the methods of `matte_app::App` that Encore uses, so the
//! rest of Encore doesn't tell the two apart; [`Event`] is what either
//! says, in Encore's terms. Headless (tests, screenshots) is the old way's.

use crate::platform;
use matte_app::{Action, Channel, ChannelKind, TextRequest, Tone};
use matte_storage::{CacheStorage, LocalStorage};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use tvos_encore::audio::Pipe;

/// What Matte says, for Encore.
#[derive(Debug)]
pub enum Event {
    Action(Action),
    Open(Option<String>),
    ReduceMotion(bool),
    /// Covered (false) or uncovered by the system.
    Visible(bool),
    /// The audio stream asked for: its pipe.
    AudioStarted(Pipe),
    /// It ended, with why for the viewer.
    AudioEnded(Option<String>),
    /// The keyboard's answer to request `id` (`None`: cancelled).
    Text {
        id: u32,
        text: Option<String>,
    },
    Stop,
}

/// Encore's link to Matte (cheap to clone; the UI thread's).
#[derive(Clone)]
pub struct Host(Rc<Inner>);

struct Inner {
    kind: Kind,
    data: PathBuf,
    local: LocalStorage,
    cache: CacheStorage,
}

enum Kind {
    Installed(matte_app::App),
    Sandboxed {
        app: &'static matte_sdk::App,
        /// The keyboard's requests: matte-sdk has one at a time, unnamed.
        next_text: Cell<u32>,
        text: Cell<u32>,
    },
}

/// What handles [`Event`]s ([`Host::on_event`]).
type Handler = Rc<dyn Fn(Event)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// Sandboxed: the folders the system gives (decision 0038 in Matte).
const DATA: &str = "/data";
const VALUES: &str = "/data/values";
const CACHED: &str = "/cache/values";

/// Connect to Matte, before any Slint component is made.
pub fn start() -> Result<Host, String> {
    let headless = std::env::args().any(|a| a == "--headless");
    if std::env::var_os("MATTE_API_DIR").is_none() || headless {
        let app = matte_app::start().map_err(|e| e.to_string())?;
        let inner =
            Inner { data: app.data_dir().to_path_buf(), local: app.local_storage().clone(), cache: app.cache_storage().clone(), kind: Kind::Installed(app) };
        return Ok(Host(Rc::new(inner)));
    }
    Stderr::install();
    let app: &'static matte_sdk::App = Box::leak(Box::new(matte_sdk::App::connect().map_err(|e| format!("the system's APIs: {e}"))?));
    platform::install(app);
    let inner = Inner {
        data: PathBuf::from(DATA),
        local: LocalStorage::new(VALUES),
        cache: CacheStorage::new(CACHED),
        kind: Kind::Sandboxed { app, next_text: Cell::new(1), text: Cell::new(0) },
    };
    Ok(Host(Rc::new(inner)))
}

/// Sandboxed, the log is the app's standard error (appd keeps it:
/// `matte-appctl logs`), in the old way's format. `RUST_LOG` (the
/// manifest's `env`) sets the level: info by default.
struct Stderr;

impl Stderr {
    fn install() {
        let level = match std::env::var("RUST_LOG").unwrap_or_default().to_ascii_lowercase().as_str() {
            "error" => log::LevelFilter::Error,
            "warn" => log::LevelFilter::Warn,
            "debug" => log::LevelFilter::Debug,
            "trace" => log::LevelFilter::Trace,
            "off" => log::LevelFilter::Off,
            _ => log::LevelFilter::Info,
        };
        if log::set_logger(&Stderr).is_ok() {
            log::set_max_level(level);
        }
    }
}

impl log::Log for Stderr {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::max_level()
    }

    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("tvos-encore {}: {}", r.level().as_str().to_ascii_lowercase(), r.args());
        }
    }

    fn flush(&self) {}
}

fn deliver(e: Event) {
    let h = HANDLER.with(|h| h.borrow().clone());
    if let Some(h) = h {
        h(e);
    }
}

/// An action's name as the shell sends it ("up", "play-pause"...).
fn action(name: &str) -> Option<Action> {
    serde_json::from_value(serde_json::Value::String(name.into())).ok()
}

fn sdk_tone(t: Tone) -> matte_sdk::Tone {
    match t {
        Tone::Success => matte_sdk::Tone::Success,
        Tone::Info => matte_sdk::Tone::Info,
        Tone::Warning => matte_sdk::Tone::Warning,
    }
}

/// The old way's row on Home, as a sandboxed app publishes it.
pub fn publish_of(c: &Channel) -> matte_sdk::content::Publish {
    use matte_sdk::content::{Item, Kind, Publish};
    let kind = match c.kind {
        ChannelKind::Featured => Kind::Featured,
        ChannelKind::ContinueWatching => Kind::ContinueWatching,
        ChannelKind::UpNext => Kind::UpNext,
        ChannelKind::Trending => Kind::Trending,
        _ => Kind::Other,
    };
    Publish {
        id: c.id.clone(),
        kind,
        title: Some(c.title.clone()).filter(|t| !t.is_empty()),
        items: c
            .items
            .iter()
            .map(|i| Item {
                id: i.id.clone(),
                title: i.title.clone(),
                subtitle: Some(i.subtitle.clone()).filter(|s| !s.is_empty()),
                uri: i.uri.clone(),
                picture: i.image.clone(),
                progress: i.progress.map(f64::from),
                featured: None,
            })
            .collect(),
    }
}

/// The old way's keyboard request, as a sandboxed app asks it. The empty
/// field's hint has no place in it.
pub fn request_of(r: &TextRequest) -> matte_sdk::RequestText {
    let some = |s: &str| Some(s.to_string()).filter(|s| !s.is_empty());
    matte_sdk::RequestText {
        title: r.title.clone(),
        max_length: r.max_len as i64,
        secret: r.secret,
        subtitle: some(&r.subtitle),
        initial: some(&r.initial),
        min_length: Some(r.min_len as i64).filter(|n| *n > 0),
        done_label: some(&r.done_label),
        layout: None,
    }
}

impl Host {
    /// Sandboxed (an OCI app): nothing on a disk may run, and the box's
    /// own name isn't Encore's to see.
    pub fn sandboxed(&self) -> bool {
        matches!(self.0.kind, Kind::Sandboxed { .. })
    }

    pub fn data_dir(&self) -> &Path {
        &self.0.data
    }

    pub fn local_storage(&self) -> &LocalStorage {
        &self.0.local
    }

    pub fn cache_storage(&self) -> &CacheStorage {
        &self.0.cache
    }

    /// Fewer animations, as the viewer asked (only the old way says).
    pub fn reduce_motion(&self) -> bool {
        match &self.0.kind {
            Kind::Installed(app) => app.preferences().reduce_motion,
            Kind::Sandboxed { .. } => false,
        }
    }

    /// Set what handles [`Event`]s. Sandboxed, the audio stream's news
    /// starts coming too.
    pub fn on_event(&self, f: impl Fn(Event) + 'static) {
        HANDLER.with(|h| *h.borrow_mut() = Some(Rc::new(f)));
        match &self.0.kind {
            Kind::Installed(app) => app.on_event(|e| {
                use matte_app::{AudioEvent, Event as E};
                let e = match e {
                    E::Action { action, .. } => Event::Action(action),
                    E::Open(uri) => Event::Open(uri),
                    E::Preferences(p) => Event::ReduceMotion(p.reduce_motion),
                    E::Visible(v) => Event::Visible(v),
                    E::Audio(AudioEvent::Started { path }) => Event::AudioStarted(Pipe::Path(path)),
                    E::Audio(AudioEvent::Ended { error }) => Event::AudioEnded(error),
                    E::TextEntered { id, text } => Event::Text { id, text },
                    E::Stop => Event::Stop,
                    _ => return,
                };
                deliver(e);
            }),
            Kind::Sandboxed { app, .. } => {
                let host = self.clone();
                platform::on_event(move |e| {
                    use matte_sdk::Event as E;
                    let e = match e {
                        E::Action(name) => match action(&name) {
                            Some(a) => Event::Action(a),
                            None => return,
                        },
                        E::Open(uri) => Event::Open(uri),
                        E::Visible(v) => Event::Visible(v),
                        E::Text(text) => match &host.0.kind {
                            Kind::Sandboxed { text: id, .. } => Event::Text { id: id.get(), text },
                            Kind::Installed(_) => return,
                        },
                        E::Stop => Event::Stop,
                        _ => return,
                    };
                    deliver(e);
                });
                // The stream's news, read on a thread of its own, handled
                // on the UI thread.
                match app.audio_events() {
                    Ok(events) => {
                        let _ = std::thread::Builder::new().name("encore-audio-events".into()).spawn(move || {
                            for e in events {
                                let e = match e {
                                    matte_sdk::AudioEvent::Started(pipe) => Event::AudioStarted(Pipe::File(pipe)),
                                    matte_sdk::AudioEvent::Ended(why) => Event::AudioEnded(why),
                                };
                                let _ = slint::invoke_from_event_loop(move || deliver(e));
                            }
                        });
                    }
                    Err(e) => log::error!("encore: the audio stream's news: {e}"),
                }
            }
        }
    }

    /// Headless only: the script's own steps (src/demo.rs).
    pub fn on_script_step(&self, f: impl FnMut(&str) -> bool + 'static) {
        if let Kind::Installed(app) = &self.0.kind {
            app.on_script_step(f);
        }
    }

    pub fn run(&self) -> Result<(), String> {
        match &self.0.kind {
            Kind::Installed(app) => app.run().map_err(|e| e.to_string()),
            Kind::Sandboxed { .. } => slint::run_event_loop().map_err(|e| e.to_string()),
        }
    }

    /// The viewer is done with Encore (Back on its first screen).
    pub fn close(&self) {
        match &self.0.kind {
            Kind::Installed(app) => app.close(),
            Kind::Sandboxed { app, .. } => warn(app.request_quit(), "quitting"),
        }
    }

    /// A toast, not kept.
    pub fn flash(&self, text: impl Into<String>, tone: Tone) {
        match &self.0.kind {
            Kind::Installed(app) => app.flash(text, tone),
            Kind::Sandboxed { app, .. } => warn(app.notify(&text.into(), sdk_tone(tone), false), "a toast"),
        }
    }

    /// A toast kept in Quick settings' notifications.
    pub fn notify(&self, text: impl Into<String>, tone: Tone) {
        match &self.0.kind {
            Kind::Installed(app) => app.notify(text, tone),
            Kind::Sandboxed { app, .. } => warn(app.notify(&text.into(), sdk_tone(tone), true), "a notification"),
        }
    }

    pub fn publish(&self, channel: Channel) {
        match &self.0.kind {
            Kind::Installed(app) => app.publish(channel),
            Kind::Sandboxed { app, .. } => warn(app.publish(&publish_of(&channel)), "Home's row"),
        }
    }

    pub fn unpublish(&self, id: impl Into<String>) {
        match &self.0.kind {
            Kind::Installed(app) => app.unpublish(id),
            Kind::Sandboxed { app, .. } => warn(app.unpublish(&id.into()), "Home's row"),
        }
    }

    /// Ask for text with the system keyboard: [`Event::Text`] answers
    /// with the id returned.
    pub fn text_input(&self, request: TextRequest) -> u32 {
        match &self.0.kind {
            Kind::Installed(app) => app.text_input(request),
            Kind::Sandboxed { app, next_text, text } => {
                let id = next_text.get();
                next_text.set(id.wrapping_add(1).max(1));
                text.set(id);
                warn(app.request_text_with(&request_of(&request)), "the keyboard");
                id
            }
        }
    }

    /// The system plays Encore's own sound (decision 0041 in Matte).
    pub fn has_audio(&self) -> bool {
        match &self.0.kind {
            Kind::Installed(app) => app.has_feature(matte_app::audio::FEATURE),
            // Its manifest asks for org.matte.audio.v1: a box without it
            // doesn't install Encore.
            Kind::Sandboxed { .. } => true,
        }
    }

    pub fn audio_start(&self, rate: u32, channels: u16) {
        match &self.0.kind {
            Kind::Installed(app) => app.audio_start(rate, channels),
            Kind::Sandboxed { app, .. } => warn(app.audio_start(rate, channels), "starting the sound"),
        }
    }

    pub fn audio_pause(&self) {
        match &self.0.kind {
            Kind::Installed(app) => app.audio_pause(),
            Kind::Sandboxed { app, .. } => warn(app.audio_pause(), "pausing the sound"),
        }
    }

    pub fn audio_resume(&self) {
        match &self.0.kind {
            Kind::Installed(app) => app.audio_resume(),
            Kind::Sandboxed { app, .. } => warn(app.audio_resume(), "resuming the sound"),
        }
    }

    pub fn audio_stop(&self) {
        match &self.0.kind {
            Kind::Installed(app) => app.audio_stop(),
            Kind::Sandboxed { app, .. } => warn(app.audio_stop(), "stopping the sound"),
        }
    }
}

fn warn<E: std::fmt::Display>(r: Result<(), E>, what: &str) {
    if let Err(e) = r {
        log::warn!("encore: {what}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matte_app::ContentItem;

    #[test]
    fn actions_come_by_their_shell_names() {
        assert_eq!(action("up"), Some(Action::Up));
        assert_eq!(action("play-pause"), Some(Action::PlayPause));
        assert_eq!(action("back"), Some(Action::Back));
        assert_eq!(action("no-such-key"), None);
    }

    #[test]
    fn home_rows_say_the_same_sandboxed() {
        let c = Channel {
            id: "recent".into(),
            kind: ChannelKind::ContinueWatching,
            title: "Recently Played".into(),
            items: vec![ContentItem {
                id: "a".into(),
                title: "Night Drive".into(),
                subtitle: String::new(),
                uri: "spotify:album:a".into(),
                image: Some("/data/home/a.jpg".into()),
                progress: Some(0.5),
                ..Default::default()
            }],
        };
        let p = publish_of(&c);
        assert_eq!(p.id, "recent");
        assert_eq!(p.kind, matte_sdk::content::Kind::ContinueWatching);
        assert_eq!(p.title.as_deref(), Some("Recently Played"));
        let i = &p.items[0];
        assert_eq!((i.subtitle.as_deref(), i.picture.as_deref(), i.progress), (None, Some("/data/home/a.jpg"), Some(0.5)));
    }

    #[test]
    fn the_keyboard_asks_the_same_sandboxed() {
        let r = TextRequest { title: "Soloist key".into(), secret: true, min_len: 8, max_len: 512, done_label: "Save".into(), ..Default::default() };
        let q = request_of(&r);
        assert_eq!((q.title.as_str(), q.secret, q.max_length, q.min_length), ("Soloist key", true, 512, Some(8)));
        assert_eq!((q.subtitle, q.initial, q.done_label.as_deref()), (None, None, Some("Save")));
    }
}
