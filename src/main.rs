//! Encore: Spotify on Matte (decision 0041 in Matte).
//!
//! The same program runs installed the old way (`matte-app`) or sandboxed
//! (an OCI app on `matte-sdk`): `host.rs` is the difference.
//!
//! Spotify's Soloist plays: Encore downloads and runs it, hands its sound
//! to Matte's audio stream and is its screen. Around it, a TV music app on
//! Spotify's Web API: Home, Search, the library, albums, playlists,
//! artists and podcasts, Now Playing and Up Next.
//!
//! `Encore` holds four parts, each with its own state, and joins them:
//! - `player.rs`: Soloist, what plays, the sound.
//! - `account.rs`: setting up, the phone's page, the Spotify account.
//! - `music.rs`: the viewer's music, search, the library, likes.
//! - `nav.rs`: where the viewer is and what the remote does there.
//!
//! And around them: `draw.rs` (the state on screen, changing only what
//! changed), `images.rs` (covers), `work.rs` (threads for the network),
//! `demo.rs` (made-up states for headless screenshots and tests).

mod account;
mod demo;
mod draw;
mod home;
mod host;
mod images;
mod music;
mod nav;
// Matte's file as it is: `platform::app` goes unused here, and its
// handler's type is spelled out.
#[allow(dead_code, clippy::type_complexity)]
mod platform;
mod player;
mod work;

use account::Account;
use host::{Event, Host};
use images::Images;
use matte_app::TextRequest;
use music::Music;
use nav::{Nav, Page};
use player::Player;
use std::cell::RefCell;
use tvos_encore::catalog::{self, Item, Library};
use tvos_encore::error::Result;
use tvos_encore::{oauth, spotify};
use work::Pool;

slint::include_modules!();

/// The system keyboard, open for one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Key,
    Name,
    Search,
}

pub struct Encore {
    pub app: Host,
    pub ui: EncoreWindow,

    pub player: Player,
    pub account: Account,
    pub music: Music,
    pub nav: Nav,

    pub images: Images,
    /// The focus resting on a tile: its page is fetched ahead.
    dwell: slint::Timer,
    /// Encore's rows on Matte's Home.
    home: home::Home,
    /// The tabs' rows as last made, and what they were made from.
    rows: RefCell<Option<(nav::RowsKey, std::rc::Rc<Vec<nav::Row>>)>>,
    /// The Web API's requests.
    web: Pool,
    /// Covers, fetched and decoded.
    fetch: Pool,
    /// On screen (not covered by the keyboard or the player): covers,
    /// the clock and fetching ahead wait while it isn't.
    pub visible: bool,
    /// The keyboard's request, and what it's for.
    pub input: Option<(u32, Input)>,
    /// The clock positions are read at: the wall clock, or, headless, a
    /// fixed one.
    pub now_ms: Option<f64>,
    pub view: draw::View,
}

thread_local! {
    static ENCORE: RefCell<Option<Encore>> = const { RefCell::new(None) };
}

fn with(f: impl FnOnce(&mut Encore)) {
    ENCORE.with(|e| {
        if let Ok(mut e) = e.try_borrow_mut() {
            if let Some(e) = e.as_mut() {
                f(e);
            }
        }
    });
}

/// Run `f` on the UI thread, then draw.
fn post(f: impl FnOnce(&mut Encore) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        with(|e| {
            f(e);
            e.draw();
        })
    });
}

fn main() {
    let app = match host::start() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("tvos-encore: {e}");
            std::process::exit(1);
        }
    };
    let ui = EncoreWindow::new().expect("the window");
    ui.set_reduce_motion(app.reduce_motion());
    let data = app.data_dir().to_path_buf();
    let store = app.local_storage();
    let device_name = store.get_string(player::NAME_KEY).ok().flatten().filter(|n| !n.trim().is_empty()).unwrap_or_else(player::default_name);
    let recent = store.get_json::<Library>(catalog::RECENT_KEY).ok().flatten().unwrap_or_default();
    let episodes = store.get_json::<tvos_encore::episodes::Episodes>(tvos_encore::episodes::KEY).ok().flatten().unwrap_or_default();
    let history = store.get_json::<Vec<String>>(music::SEARCHES_KEY).ok().flatten().unwrap_or_default();
    let client_id = store.get_string(oauth::CLIENT_ID_KEY).ok().flatten().filter(|id| !id.trim().is_empty()).unwrap_or_default();
    let session = store.get_json::<oauth::Session>(oauth::SESSION_KEY).unwrap_or_else(|err| {
        log::warn!("encore: the Spotify account couldn't be read: {err}");
        None
    });
    let setup = session.is_none() && store.get_string(account::SETUP_DONE_KEY).ok().flatten().is_none();
    // The music as last loaded, on screen at once; Spotify is asked again
    // as soon as Soloist is up.
    let kept = if session.is_some() { app.cache_storage().get_json::<spotify::Catalog>(music::CATALOG_KEY).ok().flatten() } else { None };
    let view = draw::View::new(&ui);
    let encore = Encore {
        app: app.clone(),
        ui: ui.clone_strong(),
        player: Player::new(device_name),
        account: Account::new(session, client_id, setup),
        music: Music { catalog: kept.unwrap_or_default(), episodes, ..Music::new(recent, history) },
        nav: Nav::new(),
        images: Images::default(),
        rows: RefCell::new(None),
        home: home::Home::default(),
        dwell: slint::Timer::default(),
        web: Pool::new("web", 4),
        fetch: Pool::new("covers", images::RUNNING),
        visible: true,
        input: None,
        now_ms: None,
        view,
    };
    ENCORE.with(|e| *e.borrow_mut() = Some(encore));

    if matte_app::headless() {
        // No Soloist, no network: the screens, with made-up states
        // (src/demo.rs).
        with(|e| {
            e.now_ms = Some(0.0);
            e.player.device_name = "Living room".into();
            e.status(tvos_encore::manager::Status::NeedKey);
        });
        app.on_script_step(|step| {
            let mut handled = false;
            with(|e| {
                handled = demo::step(e, step);
                // The demo sets the music's parts directly.
                e.music.touch();
                e.draw();
            });
            handled
        });
    } else {
        with(|e| e.start_soloist(&data));
    }

    app.on_event(|event| {
        with(|e| {
            e.event(event);
            e.draw();
        })
    });
    // Where the song is, twice a second, while it shows.
    let ticker = slint::Timer::default();
    ticker.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(500), || with(|e| e.draw_position()));
    // Where an episode is, noted while it plays.
    let noter = slint::Timer::default();
    noter.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(5), || {
        with(|e| {
            if e.player.playback.playing() {
                e.note_episode();
                e.draw();
            }
        })
    });
    with(|e| {
        e.draw();
        // Home's rows as they are now (the shell may hold older ones).
        e.publish_home();
    });
    ui.show().expect("show the window");
    if let Err(e) = app.run() {
        eprintln!("tvos-encore: {e}");
    }
    with(|e| e.shutdown());
}

impl Encore {
    fn event(&mut self, event: Event) {
        match event {
            Event::Action(action) => {
                self.action(action);
                self.focus_moved();
            }
            Event::Open(Some(uri)) => self.open_link(&uri),
            Event::ReduceMotion(r) => self.ui.set_reduce_motion(r),
            Event::Visible(v) => {
                self.visible = v;
                if !v {
                    self.dwell.stop();
                }
            }
            Event::AudioStarted(pipe) => {
                if let Some(a) = &self.player.audio {
                    a.started(pipe);
                }
            }
            Event::AudioEnded(Some(err)) => {
                // The player stopped it: tell the phone it is paused.
                self.app.flash(err, matte_app::Tone::Warning);
                self.player.send(tvos_encore::soloist::Command::Pause);
            }
            Event::Text { id, text } => self.text_entered(id, text),
            Event::Stop => self.shutdown(),
            _ => {}
        }
    }

    // -- The keyboard ----------------------------------------------------

    fn keyboard(&mut self, input: Input, request: TextRequest) {
        let id = self.app.text_input(request);
        self.input = Some((id, input));
    }

    pub fn type_key(&mut self) {
        self.keyboard(
            Input::Key,
            TextRequest {
                title: "Soloist key".into(),
                subtitle: "From Spotify for Developers".into(),
                secret: true,
                min_len: 8,
                max_len: 512,
                done_label: "Save".into(),
                ..Default::default()
            },
        );
    }

    pub fn type_search(&mut self) {
        self.keyboard(
            Input::Search,
            TextRequest {
                title: "Search Spotify or paste a link".into(),
                subtitle: "Songs, artists, albums, playlists and podcasts".into(),
                initial: self.music.search.query.clone(),
                min_len: 1,
                max_len: 512,
                done_label: "Search".into(),
                ..Default::default()
            },
        );
    }

    pub fn type_name(&mut self) {
        self.keyboard(
            Input::Name,
            TextRequest {
                title: "Name on Spotify".into(),
                subtitle: "What phones show".into(),
                initial: self.player.device_name.clone(),
                max_len: 64,
                done_label: "Save".into(),
                empty_hint: "Empty: this TV's own name".into(),
                ..Default::default()
            },
        );
    }

    pub fn text_entered(&mut self, id: u32, text: Option<String>) {
        let Some((asked, input)) = self.input else { return };
        if asked != id {
            return;
        }
        self.input = None;
        let Some(text) = text else { return };
        match input {
            Input::Key => self.key(text),
            Input::Name => self.rename(&text),
            Input::Search => match catalog::spotify_uri(&text) {
                Ok(uri) => self.open(Page::detail(Item::from_uri(uri))),
                Err(_) => self.run_search(&text),
            },
        }
    }

    // -- Off the UI thread ----------------------------------------------

    /// Ask Spotify's Web API on the web pool (the shared session refreshed
    /// first if it's old), then `done` on the UI thread. Nothing headless.
    pub fn web<T: Send + 'static>(
        &self,
        job: impl FnOnce(&spotify::Api) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Encore, Result<T>) + Send + 'static,
    ) {
        if !self.account.signed_in() || matte_app::headless() {
            return;
        }
        let session = self.account.session.clone();
        self.web.run(move || {
            let result = session.fresh().map(|(s, refreshed)| (job(&spotify::Api::new(s.access_token.clone())), refreshed.then_some(s)));
            post(move |e| match result {
                Ok((r, refreshed)) => {
                    if let Some(s) = refreshed {
                        e.session_refreshed(s);
                    }
                    done(e, r)
                }
                Err(err) => {
                    e.session_failed(&err);
                    done(e, Err(err))
                }
            });
        });
    }

    /// Fetch the covers asked for since the last time, nearest first.
    pub fn fetch_pictures(&mut self) {
        if matte_app::headless() || !self.visible {
            return;
        }
        for (url, size) in self.images.start() {
            let cache = self.app.cache_storage().clone();
            self.fetch.run(move || {
                let r = images::fetch(&url, size, &cache);
                post(move |e| e.images.finished((url, size), r));
            });
        }
    }

    pub fn now(&self) -> f64 {
        self.now_ms.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0)
    }
}

/// The folder Encore's program is in (bin/ in the package).
fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default()
}
