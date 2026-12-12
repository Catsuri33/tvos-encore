//! Where the viewer is and what the remote does there.
//!
//! The tabs (Home, Search, Library, Settings) are rows under a tab bar:
//! Up from the first row goes to the bar, Back goes to the bar and then
//! Home. Pages open over the tabs (an album, Now Playing, Up Next, signing
//! in) and Back closes them. Focus moving between tabs never reloads
//! anything: each tab keeps its place.

use crate::music::Search;
use crate::Encore;
use matte_app::{Action, Tone};
use slint::Global;
use std::rc::Rc;
use tvos_encore::catalog::{Item, Kind};
use tvos_encore::manager::{Ask, Status};
use tvos_encore::soloist::{Command, Repeat};
use tvos_encore::spotify::{Detail, Play, Shelf};

/// Where the viewer is.
#[derive(Default)]
pub struct Nav {
    pub tab: Tab,
    /// The focus is on the tab bar (or in the tab's rows).
    pub on_bar: bool,
    pub bar_focus: usize,
    /// Home, Search and Library each keep their place.
    pub grids: [Grid; 3],
    pub settings_focus: usize,
    pub confirm_forget: bool,
    /// Pages over the tabs, the top one on screen.
    pub pages: Vec<Page>,
}

impl Nav {
    pub fn new() -> Nav {
        Nav { on_bar: true, ..Default::default() }
    }

    /// The tab bar's first tab, when setting up ends or the account goes.
    pub fn home(&mut self) {
        self.tab = Tab::Home;
        self.on_bar = true;
        self.bar_focus = 0;
    }

    /// Search found something: its first result, if Search shows.
    pub fn focus_first_result(&mut self) {
        if self.tab == Tab::Search && self.pages.is_empty() {
            self.on_bar = false;
            self.grids[Tab::Search as usize] = Grid { row: 1, ..Default::default() };
        }
    }

    fn focus_bar(&mut self) {
        self.on_bar = true;
        self.bar_focus = self.tab as usize;
    }
}

/// The screen showing (`place` in the UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Setup = 0,
    Status = 1,
    Browse = 3,
    Detail = 4,
    NowPlaying = 5,
    Queue = 6,
    Account = 7,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Home = 0,
    Search = 1,
    Library = 2,
    Settings = 3,
}

impl Tab {
    const ALL: [Tab; 4] = [Tab::Home, Tab::Search, Tab::Library, Tab::Settings];
}

/// The bar's place for what plays, after the tabs.
pub const NOW_PLAYING: usize = 4;

/// A tab's place: the row, and the tile focused in each row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Grid {
    pub row: usize,
    pub cols: Vec<usize>,
    /// Each row's first tile on screen.
    pub firsts: Vec<usize>,
}

/// How long the focus rests on a tile before its page is fetched ahead.
const DWELL: std::time::Duration = std::time::Duration::from_millis(300);

/// Tiles on screen in a shelf at once.
pub const SHELF_SPAN: usize = 5;

impl Grid {
    pub fn col(&self, row: usize) -> usize {
        self.cols.get(row).copied().unwrap_or(0)
    }

    pub fn first(&self, row: usize) -> usize {
        self.firsts.get(row).copied().unwrap_or(0)
    }

    /// Keep it inside `lens` (each row's length).
    fn fit(&mut self, lens: &[usize]) {
        self.cols.resize(lens.len(), 0);
        self.firsts.resize(lens.len(), 0);
        self.row = self.row.min(lens.len().saturating_sub(1));
        for (i, &n) in lens.iter().enumerate() {
            self.cols[i] = self.cols[i].min(n.saturating_sub(1));
            // The focus stays a tile in from either edge while it can.
            let col = self.cols[i];
            let mut first = self.firsts[i].min(n.saturating_sub(SHELF_SPAN));
            if col < first + 1 {
                first = col.saturating_sub(1);
            }
            if col + 2 > first + SHELF_SPAN {
                first = (col + 2).saturating_sub(SHELF_SPAN).min(n.saturating_sub(SHELF_SPAN));
            }
            self.firsts[i] = first;
        }
    }
}

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Shelf = 0,
    Field = 1,
    Words = 2,
    Card = 3,
}

/// What a tab's rows are made from: when it's the same, so are they.
#[derive(Debug, Clone, PartialEq)]
pub struct RowsKey {
    tab: Tab,
    music: u64,
    signed_in: bool,
    logged_in: bool,
    device_name: String,
}

/// What a card does when picked, other than music.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    SignIn,
    /// How to pick the TV from a phone.
    Pair,
    /// Search these words again.
    Search(String),
}

/// One thing in a row: music, or a card that does something.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Music(Item),
    Act {
        act: Act,
        title: String,
        subtitle: String,
    },
    /// The search field's words.
    Field,
}

impl Entry {
    pub fn item(&self) -> Option<&Item> {
        match self {
            Entry::Music(i) => Some(i),
            _ => None,
        }
    }
}

/// A browse row: what it shows and holds.
#[derive(Debug, Clone)]
pub struct Row {
    pub kind: RowKind,
    pub title: String,
    pub entries: Vec<Entry>,
}

impl Row {
    fn shelf(s: Shelf) -> Row {
        Row { kind: RowKind::Shelf, title: s.title, entries: s.items.into_iter().map(Entry::Music).collect() }
    }

    /// One wide card that does something.
    fn card(act: Act, title: String, subtitle: &str) -> Row {
        Row { kind: RowKind::Card, title: String::new(), entries: vec![Entry::Act { act, title, subtitle: subtitle.into() }] }
    }

    /// How far the focus moves along it: a field has one place to be.
    pub fn len(&self) -> usize {
        self.entries.len().max(usize::from(self.kind == RowKind::Field))
    }
}

/// A page over the tabs.
#[derive(Debug, Clone)]
pub enum Page {
    Detail(Box<DetailPage>),
    /// `row` 0 is the bar (seeking), 1 the controls.
    NowPlaying {
        row: usize,
        col: usize,
    },
    Queue {
        focus: usize,
    },
    Account,
}

impl Page {
    pub fn detail(item: Item) -> Page {
        Page::Detail(Box::new(DetailPage { item, data: None, loading: false, on_list: false, focus: 0 }))
    }

    pub fn now_playing() -> Page {
        Page::NowPlaying { row: 1, col: PLAY }
    }
}

/// A page's name in the cache.
pub fn page_key(item: &Item) -> String {
    format!("page-{}-{}", item.kind.as_str(), item.id())
}

/// The player's controls, left to right.
pub const CONTROLS: usize = 7;
const PLAY: usize = 2;

#[derive(Debug, Clone)]
pub struct DetailPage {
    pub item: Item,
    pub data: Option<Detail>,
    pub loading: bool,
    pub on_list: bool,
    pub focus: usize,
}

/// A page's buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Play,
    Shuffle,
    Like,
    Queue,
    Album,
    Artist,
    Follow,
}

impl DetailPage {
    /// What it is now: Spotify's own words once they come.
    pub fn header(&self) -> &Item {
        self.data.as_ref().map(|d| &d.header).unwrap_or(&self.item)
    }

    /// The songs and episodes, then an artist's albums.
    pub fn list(&self) -> Vec<&Item> {
        self.data.as_ref().map(|d| d.tracks.iter().chain(d.albums.iter()).collect()).unwrap_or_default()
    }

    pub fn albums_at(&self) -> Option<usize> {
        self.data.as_ref().filter(|d| !d.albums.is_empty()).map(|d| d.tracks.len())
    }

    pub fn buttons(&self, signed_in: bool) -> Vec<Button> {
        let h = self.header();
        let mut b = vec![Button::Play];
        match h.kind {
            Kind::Track => {
                if signed_in {
                    b.push(Button::Like);
                }
                b.push(Button::Queue);
                if !h.album_uri.is_empty() {
                    b.push(Button::Album);
                }
                if !h.artist_uri.is_empty() {
                    b.push(Button::Artist);
                }
            }
            Kind::Episode => {
                if !h.album_uri.is_empty() {
                    b.push(Button::Album);
                }
            }
            Kind::Artist => {
                b.push(Button::Shuffle);
                if signed_in {
                    b.push(Button::Follow);
                }
            }
            _ => {
                b.push(Button::Shuffle);
                if signed_in && h.kind != Kind::Collection {
                    b.push(Button::Like);
                }
                if h.kind == Kind::Album && !h.artist_uri.is_empty() {
                    b.push(Button::Artist);
                }
            }
        }
        b
    }
}

impl Encore {
    pub fn screen(&self) -> Screen {
        if self.account.changing_key {
            return Screen::Setup;
        }
        match self.player.status {
            Status::NeedKey => Screen::Setup,
            // Setting up, getting Soloist is one of the steps on screen.
            Status::Downloading { .. } | Status::Starting | Status::Running { .. } if self.account.setup => Screen::Setup,
            Status::Running { .. } => match self.nav.pages.last() {
                None => Screen::Browse,
                Some(Page::Detail(_)) => Screen::Detail,
                Some(Page::NowPlaying { .. }) => Screen::NowPlaying,
                Some(Page::Queue { .. }) => Screen::Queue,
                Some(Page::Account) => Screen::Account,
            },
            _ => Screen::Status,
        }
    }

    /// The rows of a tab: made again only when what they're made of
    /// changed, so a key press costs no copying of shelves.
    pub fn rows(&self, tab: Tab) -> Rc<Vec<Row>> {
        let key = RowsKey {
            tab,
            music: self.music.version,
            signed_in: self.account.signed_in(),
            logged_in: self.player.playback.logged_in,
            device_name: self.player.device_name.clone(),
        };
        if let Some((k, rows)) = &*self.rows.borrow() {
            if *k == key {
                return rows.clone();
            }
        }
        let rows = Rc::new(self.make_rows(tab));
        *self.rows.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    fn make_rows(&self, tab: Tab) -> Vec<Row> {
        let mut rows = Vec::new();
        let signed_in = self.account.signed_in();
        let music = &self.music;
        let sign_in = || Row::card(Act::SignIn, "Sign in to Spotify".into(), "Bring your playlists, albums, artists and podcasts to the TV.");
        match tab {
            Tab::Home => {
                if !self.player.playback.logged_in {
                    rows.push(Row::card(
                        Act::Pair,
                        format!("Pick “{}” once from your phone", self.player.device_name),
                        "In Spotify, tap the devices icon and choose this TV. Then play everything from here.",
                    ));
                }
                if !signed_in {
                    rows.push(sign_in());
                }
                // Podcasts to go back to.
                let continuing: Vec<Item> = music.episodes.continuing().take(12).map(|p| p.item.clone()).collect();
                if !continuing.is_empty() {
                    rows.push(Row::shelf(Shelf { title: "Continue Listening".into(), items: continuing }));
                }
                let mut shelves = music.catalog.home();
                // What played here, when Spotify has no history to give.
                if !shelves.iter().any(|s| s.title == "Recently played") && !music.recent.recent.is_empty() {
                    shelves.insert(0, Shelf { title: "Recently played".into(), items: music.recent.recent.clone() });
                }
                rows.extend(shelves.into_iter().map(Row::shelf));
            }
            Tab::Search => {
                let Search { query, results, history, .. } = &music.search;
                rows.push(Row {
                    kind: RowKind::Field,
                    title: if query.is_empty() { "Songs, artists, albums, podcasts".into() } else { query.clone() },
                    entries: if query.is_empty() { Vec::new() } else { vec![Entry::Field] },
                });
                if !signed_in {
                    rows.push(sign_in());
                } else if results.is_empty() && !history.is_empty() {
                    let words = history.iter().take(6).map(|q| Entry::Act { act: Act::Search(q.clone()), title: q.clone(), subtitle: String::new() }).collect();
                    rows.push(Row { kind: RowKind::Words, title: "Recent searches".into(), entries: words });
                }
                rows.extend(results.iter().cloned().map(Row::shelf));
            }
            Tab::Library => {
                if !signed_in {
                    rows.push(sign_in());
                    if !music.recent.recent.is_empty() {
                        rows.push(Row::shelf(Shelf { title: "Played on this TV".into(), items: music.recent.recent.clone() }));
                    }
                } else {
                    rows.extend(music.catalog.library().into_iter().map(Row::shelf));
                }
            }
            Tab::Settings => {}
        }
        rows
    }

    /// Under the rows: what's going on, or why there's nothing.
    pub fn rows_note(&self, tab: Tab) -> String {
        let signed_in = self.account.signed_in();
        let music = &self.music;
        match tab {
            Tab::Home | Tab::Library if signed_in && music.loading && !music.catalog.loaded => "Loading your music…".into(),
            Tab::Home | Tab::Library if signed_in && music.error.is_some() => {
                music.error.as_ref().map(crate::music::catalog_message).unwrap_or_default().into()
            }
            Tab::Search if music.search.searching => "Searching…".into(),
            Tab::Search if !music.search.error.is_empty() => music.search.error.clone(),
            Tab::Search if signed_in && !music.search.query.is_empty() && music.search.results.is_empty() => {
                format!("Nothing on Spotify for “{}”. Try other words.", music.search.query)
            }
            Tab::Home if !signed_in && music.recent.recent.is_empty() && self.player.playback.logged_in => {
                "Play something from Spotify on your phone and it shows up here.".into()
            }
            _ => String::new(),
        }
    }

    pub fn open(&mut self, page: Page) {
        // One Now Playing: going there again brings it to the top.
        if matches!(page, Page::NowPlaying { .. }) {
            if matches!(self.nav.pages.last(), Some(Page::NowPlaying { .. })) {
                return;
            }
            self.nav.pages.retain(|p| !matches!(p, Page::NowPlaying { .. } | Page::Queue { .. }));
        }
        let load = matches!(page, Page::Detail(_));
        self.nav.pages.push(page);
        if load {
            self.load_detail();
        }
    }

    fn load_detail(&mut self) {
        if !self.account.signed_in() {
            return;
        }
        let cache = self.app.cache_storage().clone();
        let Some(Page::Detail(d)) = self.nav.pages.last_mut() else { return };
        if matte_app::headless() {
            d.data = Some(crate::demo::detail(&d.item));
            return;
        }
        let kept = page_key(&d.item);
        // Fetched lately (or while its tile had the focus): as it is.
        if let Some(fresh) = self.music.pages.fresh(&kept) {
            d.data = Some(fresh.clone());
            d.loading = false;
            let uris = [d.item.uri.clone(), fresh.header.uri.clone()];
            for uri in uris {
                self.check_saved(&uri);
            }
            return;
        }
        // Opened before: on screen at once, from the cache, while Spotify
        // is asked again.
        d.data = cache.get_json::<Detail>(&kept).ok().flatten();
        d.loading = true;
        let item = d.item.clone();
        self.check_saved(&item.uri);
        let key = (item.uri.clone(), item.kind);
        self.web(
            move |api| api.detail(&item),
            move |e, r| {
                let data = r.map_err(|err| log::warn!("encore: a page: {err}")).ok();
                if let Some(data) = &data {
                    if let Err(err) = e.app.cache_storage().set_json(&kept, data) {
                        log::warn!("encore: a page couldn't be kept: {err}");
                    }
                    e.music.pages.put(kept, data.clone());
                }
                // The page may have closed or another opened since.
                let Some(d) = e.nav.pages.iter_mut().rev().find_map(|p| match p {
                    Page::Detail(d) if (d.item.uri.clone(), d.item.kind) == key && d.loading => Some(d),
                    _ => None,
                }) else {
                    return;
                };
                d.loading = false;
                let Some(data) = data else { return };
                // A link opened bare: its URI as Spotify names it.
                let uri = data.header.uri.clone();
                d.data = Some(data);
                // The list may have changed under the focus.
                let n = d.list().len();
                if d.on_list {
                    if n == 0 {
                        d.on_list = false;
                        d.focus = 0;
                    } else {
                        d.focus = d.focus.min(n - 1);
                    }
                }
                e.check_saved(&uri);
            },
        );
    }

    /// The music focused in a tab's rows, if any.
    fn focused_item(&self) -> Option<Item> {
        if self.screen() != Screen::Browse || self.nav.on_bar || self.nav.tab == Tab::Settings {
            return None;
        }
        let rows = self.rows(self.nav.tab);
        let grid = &self.nav.grids[self.nav.tab as usize];
        rows.get(grid.row)?.entries.get(grid.col(grid.row))?.item().cloned()
    }

    /// The focus moved: if it rests on an album, a playlist, an artist or
    /// a podcast, fetch its page ahead, so OK opens it filled.
    pub fn focus_moved(&mut self) {
        let Some(item) = self.focused_item().filter(|i| !i.kind.plays() && self.account.signed_in()) else {
            self.dwell.stop();
            return;
        };
        let key = page_key(&item);
        if self.music.pages.fresh(&key).is_some() || self.music.pages.fetching.contains(&key) {
            return;
        }
        self.dwell.start(slint::TimerMode::SingleShot, DWELL, move || {
            crate::with(|e| {
                if e.focused_item().is_some_and(|i| page_key(&i) == key) {
                    e.fetch_page_ahead(item.clone());
                }
            })
        });
    }

    fn fetch_page_ahead(&mut self, item: Item) {
        let key = page_key(&item);
        if !self.music.pages.fetching.insert(key.clone()) {
            return;
        }
        self.web(
            move |api| api.detail(&item),
            move |e, r| {
                e.music.pages.fetching.remove(&key);
                if let Ok(data) = r {
                    if let Err(err) = e.app.cache_storage().set_json(&key, &data) {
                        log::warn!("encore: a page couldn't be kept: {err}");
                    }
                    e.music.pages.put(key, data);
                }
            },
        );
    }

    pub fn action(&mut self, a: Action) {
        // The media keys, wherever Encore is.
        match a {
            Action::PlayPause => return self.player.play_pause(),
            Action::Play => return self.player.send(Command::Play),
            Action::Pause => return self.player.send(Command::Pause),
            Action::FastForward => return self.player.send(Command::SkipNext),
            Action::Rewind => return self.player.send(Command::SkipPrev),
            Action::Info if self.player.playback.has_track() && self.screen() != Screen::Setup => return self.open(Page::now_playing()),
            _ => {}
        }
        match self.screen() {
            Screen::Setup => self.setup_action(a),
            Screen::Status => self.status_action(a),
            Screen::Browse => self.browse_action(a),
            Screen::Detail => self.detail_action(a),
            Screen::NowPlaying => self.now_playing_action(a),
            Screen::Queue => self.queue_action(a),
            Screen::Account => {
                if a == Action::Back {
                    self.nav.pages.pop();
                    if !self.player.need_key() {
                        self.unpair();
                    }
                }
            }
        }
    }

    fn setup_action(&mut self, a: Action) {
        let need_key = self.player.need_key() || self.account.changing_key;
        match a {
            Action::Ok if need_key => self.type_key(),
            // The key is in: done, or the rest later (Home says how).
            Action::Ok => self.finish_setup(),
            Action::Back if self.account.changing_key => {
                self.account.changing_key = false;
                self.unpair();
            }
            Action::Back if need_key => self.app.close(),
            Action::Back => self.finish_setup(),
            _ => {}
        }
    }

    fn status_action(&mut self, a: Action) {
        match (a, &self.player.status) {
            (Action::Ok, Status::BadKey) => self.change_key(),
            (Action::Ok, Status::Failed(_)) => self.player.ask(Ask::Retry),
            (Action::Back, _) => self.app.close(),
            _ => {}
        }
    }

    // -- Browse ------------------------------------------------------------

    fn browse_action(&mut self, a: Action) {
        if self.nav.on_bar {
            return self.bar_action(a);
        }
        if self.nav.tab == Tab::Settings {
            return self.settings_action(a);
        }
        let rows = self.rows(self.nav.tab);
        let lens: Vec<usize> = rows.iter().map(Row::len).collect();
        let tab = self.nav.tab;
        let grid = &mut self.nav.grids[tab as usize];
        grid.fit(&lens);
        let row = grid.row;
        match a {
            Action::Up if row == 0 => self.nav.focus_bar(),
            Action::Up => grid.row -= 1,
            Action::Down => grid.row = (row + 1).min(lens.len().saturating_sub(1)),
            Action::Left => grid.cols[row] = grid.cols[row].saturating_sub(1),
            Action::Right => grid.cols[row] = (grid.cols[row] + 1).min(lens[row].saturating_sub(1)),
            Action::Back => self.nav.focus_bar(),
            Action::Ok => {
                let col = grid.col(row);
                match rows.get(row) {
                    Some(r) if r.kind == RowKind::Field => self.type_search(),
                    Some(r) => {
                        if let Some(entry) = r.entries.get(col).cloned() {
                            self.activate(entry);
                        }
                    }
                    None => {}
                }
            }
            // Menu on a song: add it to Up Next.
            Action::Menu => {
                if let Some(item) = rows.get(row).and_then(|r| r.entries.get(grid.col(row))).and_then(Entry::item).cloned() {
                    self.add_to_queue(&item);
                }
            }
            _ => {}
        }
        self.nav.grids[tab as usize].fit(&lens);
    }

    fn bar_action(&mut self, a: Action) {
        let last = if self.player.playback.has_track() { NOW_PLAYING } else { Tab::Settings as usize };
        let nav = &mut self.nav;
        nav.bar_focus = nav.bar_focus.min(last);
        match a {
            Action::Left => nav.bar_focus = nav.bar_focus.saturating_sub(1),
            Action::Right => nav.bar_focus = (nav.bar_focus + 1).min(last),
            Action::Down | Action::Ok if nav.bar_focus == NOW_PLAYING => {
                if a == Action::Ok {
                    self.open(Page::now_playing());
                }
            }
            Action::Down | Action::Ok => {
                let has_rows = nav.tab == Tab::Settings || !self.rows(self.nav.tab).is_empty();
                if has_rows {
                    self.nav.on_bar = false;
                    if self.nav.tab == Tab::Search && a == Action::Ok && self.music.search.query.is_empty() {
                        self.nav.grids[Tab::Search as usize].row = 0;
                        self.type_search();
                    }
                }
            }
            Action::Back if nav.tab != Tab::Home => {
                nav.tab = Tab::Home;
                nav.bar_focus = 0;
            }
            Action::Back => self.app.close(),
            _ => {}
        }
        // The tab follows the focus along the bar.
        if let Some(&tab) = Tab::ALL.get(self.nav.bar_focus) {
            if tab != self.nav.tab {
                self.nav.tab = tab;
                self.nav.confirm_forget = false;
                if tab != Tab::Settings && tab != Tab::Search && !self.music.fresh {
                    self.load_catalog();
                }
            }
        }
    }

    /// OK on a card: a song plays (in its album), the rest open.
    pub fn activate(&mut self, entry: Entry) {
        let item = match entry {
            Entry::Act { act: Act::SignIn, .. } => return self.spotify_account(),
            Entry::Act { act: Act::Pair, .. } => return self.app.flash("Open Spotify on your phone and pick this TV from the devices list", Tone::Info),
            Entry::Act { act: Act::Search(q), .. } => return self.run_search(&q),
            Entry::Field => return self.type_search(),
            Entry::Music(item) => item,
        };
        match item.kind {
            Kind::Track => {
                let play = if item.album_uri.is_empty() {
                    Play::Uris { uris: vec![item.uri.clone()], offset: 0 }
                } else {
                    Play::Context { context_uri: item.album_uri.clone(), offset_uri: item.uri.clone() }
                };
                self.play(play, item.uri.clone(), false, 0);
            }
            Kind::Episode => {
                let at = self.music.episodes.start_at(&item);
                self.play(Play::Uris { uris: vec![item.uri.clone()], offset: 0 }, item.uri.clone(), false, at);
            }
            _ => self.open(Page::detail(item)),
        }
    }

    pub fn setting_rows(&self) -> Vec<crate::SettingRow> {
        let row = |label: &str, value: &str, description: &str, icon: slint::SharedString, tone: i32| crate::SettingRow {
            label: label.into(),
            value: value.into(),
            description: description.into(),
            icon,
            kind: 0,
            tone,
            ..Default::default()
        };
        let icons = crate::Icons::get(&self.ui);
        vec![
            row("Name on Spotify", &self.player.device_name, "What phones show in their list of devices", icons.get_tv(), 0),
            if self.account.signed_in() {
                row("Spotify account", "Signed in", "Your music on the TV. OK signs out", icons.get_check_circle(), 1)
            } else {
                row("Spotify account", "Sign in", "Search and your library, with a phone sign-in", icons.get_phone(), 0)
            },
            row("Soloist key", "Set", "Set a new key, from your phone or with the remote", icons.get_keyboard(), 0),
            if self.nav.confirm_forget {
                row("Press OK again to forget everything", "", "The key, the account and what played here go", icons.get_alert(), 3)
            } else {
                row("Forget this TV's account", "", "The key, the account and what played here go", icons.get_alert(), 3)
            },
        ]
    }

    fn settings_action(&mut self, a: Action) {
        let n = self.setting_rows().len();
        let nav = &mut self.nav;
        match a {
            Action::Up if nav.settings_focus == 0 => nav.focus_bar(),
            Action::Up => nav.settings_focus -= 1,
            Action::Down => nav.settings_focus = (nav.settings_focus + 1).min(n - 1),
            Action::Back => nav.focus_bar(),
            Action::Ok => match nav.settings_focus {
                0 => self.type_name(),
                1 => self.spotify_account(),
                2 => self.change_key(),
                _ if nav.confirm_forget => return self.forget(),
                _ => return nav.confirm_forget = true,
            },
            _ => {}
        }
        self.nav.confirm_forget = false;
    }

    // -- A page ------------------------------------------------------------

    fn detail_action(&mut self, a: Action) {
        let signed_in = self.account.signed_in();
        let Some(Page::Detail(d)) = self.nav.pages.last_mut() else { return };
        let buttons = d.buttons(signed_in);
        let n = d.list().len();
        match a {
            Action::Back => {
                self.nav.pages.pop();
            }
            Action::Left if !d.on_list => d.focus = d.focus.saturating_sub(1),
            Action::Right if !d.on_list => d.focus = (d.focus + 1).min(buttons.len() - 1),
            Action::Down if !d.on_list && n > 0 => {
                d.on_list = true;
                d.focus = 0;
            }
            Action::Down if d.on_list => d.focus = (d.focus + 1).min(n.saturating_sub(1)),
            Action::Up if d.on_list && d.focus == 0 => d.on_list = false,
            Action::Up if d.on_list => d.focus -= 1,
            Action::Ok if !d.on_list => {
                let b = buttons[d.focus.min(buttons.len() - 1)];
                let page = (**d).clone();
                self.button(&page, b);
            }
            Action::Ok => {
                let page = (**d).clone();
                self.play_from_list(&page, page.focus);
            }
            Action::Menu if d.on_list => {
                if let Some(item) = d.list().get(d.focus).map(|i| (*i).clone()) {
                    self.add_to_queue(&item);
                }
            }
            _ => {}
        }
    }

    fn button(&mut self, d: &DetailPage, b: Button) {
        let h = d.header().clone();
        match b {
            Button::Play | Button::Shuffle => {
                let shuffle = b == Button::Shuffle;
                let tracks: Vec<String> = d.data.as_ref().map(|x| x.tracks.iter().map(|t| t.uri.clone()).collect()).unwrap_or_default();
                let context = d.data.as_ref().map(|x| x.context_uri.clone()).filter(|c| !c.is_empty());
                let (play, fallback) = match (h.kind.plays(), context) {
                    (true, _) => (Play::Uris { uris: vec![h.uri.clone()], offset: 0 }, h.uri.clone()),
                    (_, Some(c)) => (Play::Context { context_uri: c.clone(), offset_uri: String::new() }, c),
                    (_, None) if !tracks.is_empty() => {
                        let first = tracks[0].clone();
                        (Play::Uris { uris: tracks, offset: 0 }, first)
                    }
                    // Not loaded (signed out): Soloist plays the URI itself.
                    _ => (Play::Context { context_uri: h.uri.clone(), offset_uri: String::new() }, h.uri.clone()),
                };
                // An episode's page: it resumes.
                let at = self.music.episodes.start_at(&h);
                self.play(play, fallback, shuffle, at);
            }
            Button::Like | Button::Follow => self.toggle_saved(&h),
            Button::Queue => self.add_to_queue(&h),
            Button::Album => {
                let kind = if h.kind == Kind::Episode { Kind::Show } else { Kind::Album };
                self.open(Page::detail(Item { uri: h.album_uri.clone(), kind, ..Default::default() }));
            }
            Button::Artist => self.open(Page::detail(Item { uri: h.artist_uri.clone(), kind: Kind::Artist, ..Default::default() })),
        }
    }

    /// OK on a list's row: a song plays from there in its context; an
    /// artist's album opens.
    fn play_from_list(&mut self, d: &DetailPage, i: usize) {
        let Some(data) = d.data.as_ref() else { return };
        if i >= data.tracks.len() {
            if let Some(album) = data.albums.get(i - data.tracks.len()) {
                self.open(Page::detail(album.clone()));
            }
            return;
        }
        let track = &data.tracks[i];
        let play = if data.context_uri.is_empty() {
            Play::Uris { uris: data.tracks.iter().map(|t| t.uri.clone()).collect(), offset: i }
        } else {
            Play::Context { context_uri: data.context_uri.clone(), offset_uri: track.uri.clone() }
        };
        let at = self.music.episodes.start_at(track);
        self.play(play, track.uri.clone(), false, at);
    }

    // -- Now Playing and Up Next ------------------------------------------

    fn now_playing_action(&mut self, a: Action) {
        let Some(Page::NowPlaying { row, col }) = self.nav.pages.last_mut() else { return };
        let player = &self.player;
        match (a, *row) {
            (Action::Back, _) => {
                self.nav.pages.pop();
            }
            (Action::Up, _) => *row = 0,
            (Action::Down, _) => *row = 1,
            (Action::Left | Action::Right, 0) => {
                let step = if a == Action::Left { -10_000.0 } else { 10_000.0 };
                let dur = player.playback.item.as_ref().and_then(|i| i.duration_ms()).unwrap_or(0) as f64;
                let at = (player.playback.position.at(self.now()) + step).clamp(0.0, dur.max(0.0));
                player.send(Command::Seek(at as u64));
            }
            (Action::Ok, 0) => player.play_pause(),
            (Action::Left, _) => *col = col.saturating_sub(1),
            (Action::Right, _) => *col = (*col + 1).min(CONTROLS - 1),
            (Action::Menu, _) => self.open(Page::Queue { focus: 0 }),
            (Action::Ok, _) => match *col {
                0 => player.send(Command::SetShuffle(!player.playback.shuffle)),
                1 => player.send(Command::SkipPrev),
                PLAY => player.play_pause(),
                3 => player.send(Command::SkipNext),
                4 => player.send(Command::SetRepeat(Repeat::parse(&player.playback.repeat).next())),
                5 => {
                    let uri = player.playing_uri();
                    if uri.starts_with("spotify:track:") {
                        self.toggle_saved(&Item { uri, kind: Kind::Track, ..Default::default() });
                    }
                }
                _ => self.open(Page::Queue { focus: 0 }),
            },
            _ => {}
        }
    }

    fn queue_action(&mut self, a: Action) {
        let n = self.player.playback.upcoming.len();
        let Some(Page::Queue { focus }) = self.nav.pages.last_mut() else { return };
        match a {
            Action::Back => {
                self.nav.pages.pop();
            }
            Action::Up => *focus = focus.saturating_sub(1),
            Action::Down => *focus = (*focus + 1).min(n.saturating_sub(1)),
            Action::Ok => {
                let item = self.player.playback.upcoming.get(*focus).and_then(|q| Item::from_entity(&q.item));
                if let Some(item) = item {
                    self.open(Page::detail(item));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shelf_scrolls_to_keep_a_tile_either_side_of_the_focus() {
        let mut g = Grid::default();
        g.fit(&[20]);
        assert_eq!(g.first(0), 0);
        for col in 0..20 {
            g.cols[0] = col;
            g.fit(&[20]);
            let first = g.first(0);
            assert!(col >= first, "{col} shows");
            assert!(col < first + SHELF_SPAN, "{col} shows");
            if col > 0 && col < 18 {
                assert!(col > first && col + 1 < first + SHELF_SPAN, "{col} has a neighbour shown: first {first}");
            }
        }
        assert_eq!(g.first(0), 15, "never past the end");
        g.fit(&[3]);
        assert_eq!((g.col(0), g.first(0)), (2, 0), "a short shelf doesn't scroll");
    }
}
