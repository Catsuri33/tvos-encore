//! Setting up and the Spotify account: the phone's page (its QR code and
//! what comes back through the relay), Soloist's key, the household's
//! Spotify app, signing in and out, forgetting everything.

use crate::nav::Page;
use crate::{post, Encore};
use matte_app::Tone;
use tvos_encore::catalog::{self, Library};
use tvos_encore::error::Error;
use tvos_encore::manager::{self, Ask, Status};
use tvos_encore::oauth;
use tvos_encore::pair::{self, Pairing, Steps};
use tvos_encore::spotify::Catalog;

/// Set once setting up was finished, or left for later.
pub const SETUP_DONE_KEY: &str = "setup-done";

pub struct Account {
    /// The session every Web API request uses (see `oauth::Shared`).
    pub session: oauth::Shared,
    /// Whether there is one: the UI thread's copy, never waiting on a
    /// refresh.
    signed_in: bool,
    /// The household's own Spotify app.
    pub client_id: String,
    /// The phone's page, listening, and its address for the QR code.
    pub pairing: Option<Pairing>,
    pub url: String,
    /// Setting up: the steps stay on screen, ticked off as the phone
    /// sends each, until the last is done or the viewer leaves it for later.
    pub setup: bool,
    /// Setting a new key while one works.
    pub changing_key: bool,
}

/// One step of setting up, as the screen lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct SetupStep {
    pub title: String,
    pub detail: String,
    pub done: bool,
}

impl Account {
    pub fn new(session: Option<oauth::Session>, client_id: String, setup: bool) -> Account {
        Account { signed_in: session.is_some(), session: oauth::Shared::new(session), client_id, pairing: None, url: String::new(), setup, changing_key: false }
    }

    pub fn signed_in(&self) -> bool {
        self.signed_in
    }

    /// Signed in with `session`, or out with `None`.
    pub fn set_session(&mut self, session: Option<oauth::Session>) {
        self.signed_in = session.is_some();
        self.session.set(session);
    }

    fn unpair(&mut self) {
        self.pairing = None;
        self.url.clear();
    }
}

impl Encore {
    /// Soloist's state changed: setting up follows it.
    pub fn soloist_changed(&mut self) {
        if self.player.need_key() {
            self.open_setup_page();
        } else if self.account.setup
            && !self.account.signed_in()
            && self.account.pairing.is_none()
            && matches!(self.player.status, Status::Downloading { .. } | Status::Starting | Status::Running { .. })
        {
            // Back in the middle of setting up: the phone's steps left.
            self.pair(Steps { key: false, account: true });
        }
    }

    /// The setup screen's QR code: the key, and the sign-in if not yet.
    fn open_setup_page(&mut self) {
        if !self.account.pairing.as_ref().is_some_and(|p| p.steps().key) {
            self.pair(Steps { key: true, account: !self.account.signed_in() });
        }
    }

    /// Listen for the phone, asking it for `steps`.
    fn pair(&mut self, steps: Steps) {
        self.account.pairing = None;
        if matte_app::headless() {
            self.account.url = crate::demo::PAIR_URL.into();
            return;
        }
        match Pairing::start(&self.player.device_name, steps, self.account.client_id.trim(), |m| post(move |e| e.paired(m))) {
            Ok(p) => {
                self.account.url = p.url().to_string();
                self.account.pairing = Some(p);
            }
            Err(err) => {
                log::error!("encore: the phone's page: {err}");
                self.account.url.clear();
            }
        }
    }

    pub fn unpair(&mut self) {
        self.account.unpair();
    }

    /// What the phone sent.
    fn paired(&mut self, m: pair::Message) {
        if let Some(key) = m.key {
            self.key(key);
        }
        if let Some(id) = m.client_id.map(|c| c.trim().to_string()).filter(|c| !c.is_empty()) {
            self.save_client_id(id);
        }
        if let Some(code) = m.code {
            self.sign_in(code);
        }
    }

    /// A key, from the phone or the keyboard.
    pub fn key(&mut self, key: String) {
        if !manager::plausible_key(&key) {
            self.app.flash("That doesn't look like a key", Tone::Warning);
            return;
        }
        self.account.changing_key = false;
        if self.account.signed_in() {
            self.unpair();
        }
        // Setting up, the steps on screen say so.
        if !self.account.setup {
            self.app.flash("Key saved", Tone::Success);
        }
        self.player.ask(Ask::Key(key));
    }

    pub fn change_key(&mut self) {
        self.account.changing_key = true;
        self.open_setup_page();
    }

    /// The steps of setting up, in order: each one's title, what it's at,
    /// and whether it's done.
    pub fn setup_steps(&self) -> [SetupStep; 4] {
        let status = &self.player.status;
        let key = *status != Status::NeedKey && !self.account.changing_key;
        let signed_in = self.account.signed_in();
        let app = !self.account.client_id.trim().is_empty() || signed_in;
        let picked = self.player.playback.logged_in;
        let key_detail = match status {
            Status::NeedKey => "From Spotify for Developers, on the phone's page".to_string(),
            Status::Downloading { bytes } if *bytes > 0 => format!("Saved. Getting Spotify's player, {:.1} MB so far…", *bytes as f64 / 1e6),
            Status::Downloading { .. } => "Saved. Getting Spotify's player…".into(),
            Status::Starting => "Saved. Starting Spotify's player…".into(),
            _ => "Saved".into(),
        };
        let pick_detail = if picked {
            "Done: it plays from the remote now".to_string()
        } else if signed_in && !self.player.running() {
            "Once Spotify's player is ready".into()
        } else {
            "In Spotify on your phone, tap the devices icon and choose it. Only once.".into()
        };
        [
            SetupStep { title: "Your Soloist key".into(), detail: key_detail, done: key },
            SetupStep {
                title: "Your Spotify app".into(),
                detail: if app { "Sent to the TV".into() } else { "Made once on Spotify's site, then sent to the TV".into() },
                done: app,
            },
            SetupStep {
                title: "Sign in to Spotify".into(),
                detail: if signed_in { "Signed in".into() } else { "For Home, search and your library".into() },
                done: signed_in,
            },
            SetupStep { title: format!("Pick “{}” in Spotify", self.player.device_name), detail: pick_detail, done: picked },
        ]
    }

    /// Setting up is over, done or left for later: Home.
    pub fn finish_setup(&mut self) {
        self.account.setup = false;
        if !self.player.need_key() && self.account.signed_in() {
            self.unpair();
        }
        if let Err(err) = self.app.local_storage().set(SETUP_DONE_KEY, b"1") {
            log::warn!("encore: setting up couldn't be marked done: {err}");
        }
        self.nav.pages.retain(|p| !matches!(p, Page::Account));
        self.nav.home();
        self.open_pending_link();
    }

    /// Forget the key, the account and what played here.
    pub fn forget(&mut self) {
        self.nav.confirm_forget = false;
        self.unpair();
        self.app.flash("The account was forgotten", Tone::Info);
        self.music.recent = Library::default();
        self.music.catalog = Catalog::default();
        self.music.fresh = false;
        self.music.search = Default::default();
        self.music.touch();
        self.account.set_session(None);
        self.forget_cache();
        self.forget_home();
        self.nav.pages.clear();
        self.images.clear();
        self.nav.home();
        let store = self.app.local_storage();
        self.account.client_id.clear();
        self.account.setup = true;
        for key in [catalog::RECENT_KEY, oauth::SESSION_KEY, oauth::CLIENT_ID_KEY, crate::music::SEARCHES_KEY, SETUP_DONE_KEY] {
            if let Err(err) = store.remove(key) {
                log::warn!("encore: {key} couldn't be removed: {err}");
            }
        }
        self.player.ask(Ask::Forget);
        if self.player.manager.is_none() {
            // Headless: nothing else will say so.
            self.status(Status::NeedKey);
        }
    }

    /// Sign in, or out.
    pub fn spotify_account(&mut self) {
        if self.account.signed_in() {
            self.account.set_session(None);
            self.music.catalog = Catalog::default();
            self.music.fresh = false;
            self.music.search.results.clear();
            self.music.touch();
            self.forget_cache();
            self.publish_home();
            if let Err(err) = self.app.local_storage().remove(oauth::SESSION_KEY) {
                log::warn!("encore: the sign-out couldn't be saved: {err}");
            }
            self.app.flash("Signed out of Spotify", Tone::Info);
            return;
        }
        if !self.account.pairing.as_ref().is_some_and(|p| p.steps().account) {
            self.pair(Steps { key: false, account: true });
        }
        self.open(Page::Account);
    }

    /// The user's own Spotify app, from the phone: kept for signing in
    /// again later.
    fn save_client_id(&mut self, id: String) {
        if id == self.account.client_id {
            return;
        }
        if let Err(err) = self.app.local_storage().set(oauth::CLIENT_ID_KEY, id.as_bytes()) {
            log::warn!("encore: the client ID couldn't be saved: {err}");
        }
        self.account.client_id = id;
    }

    /// The phone's sign-in code, for a session.
    fn sign_in(&mut self, code: String) {
        let Some(verifier) = self.account.pairing.as_ref().map(|p| p.verifier().to_string()) else { return };
        let client_id = self.account.client_id.trim().to_string();
        self.web.run(move || {
            let result = oauth::exchange(&client_id, &verifier, &code);
            post(move |e| match result {
                Ok(session) => {
                    e.nav.pages.retain(|p| !matches!(p, Page::Account));
                    if !e.player.need_key() {
                        e.unpair();
                    }
                    e.save_session(&session);
                    e.account.set_session(Some(session));
                    if !e.account.setup {
                        e.app.flash("Signed in to Spotify", Tone::Success);
                    }
                    e.load_catalog();
                }
                Err(err) => {
                    log::warn!("encore: Spotify sign-in failed: {err}");
                    e.app.flash("Spotify sign-in failed: try again from the phone", Tone::Warning);
                }
            });
        });
    }

    /// What was kept of the account's music (its catalog, its pages, the
    /// covers): never shown to another account.
    fn forget_cache(&self) {
        if let Err(err) = self.app.cache_storage().clear() {
            log::warn!("encore: the cache couldn't be emptied: {err}");
        }
    }

    fn save_session(&self, session: &oauth::Session) {
        if let Err(err) = self.app.local_storage().set_json(oauth::SESSION_KEY, session) {
            log::warn!("encore: the Spotify session couldn't be saved: {err}");
        }
    }

    /// A request refreshed the session: keep the new one, unless the
    /// viewer signed out meanwhile.
    pub fn session_refreshed(&mut self, session: oauth::Session) {
        if self.account.signed_in() {
            self.save_session(&session);
        }
    }

    /// A request couldn't get a session.
    pub fn session_failed(&mut self, err: &Error) {
        if matches!(err, Error::SignIn(_)) {
            // The refresh token is spent: the account has to sign in again.
            log::warn!("encore: the Spotify session ended: {err}");
        }
    }
}
