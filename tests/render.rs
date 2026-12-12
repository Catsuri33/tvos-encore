//! Encore, run headless (no shell, no Soloist, no network): made-up
//! states (`*-demo` steps), made-up Soloist messages (`soloist:<file>`)
//! and the keyboard's answers (`type:<text>`), drawn and shot. What it
//! asks of the shell and of Soloist is in its log.

use std::path::{Path, PathBuf};
use std::process::Command;

const FOCUS: [u8; 3] = [0xFF, 0xFF, 0xFF];
// Matte's text colour (Chalk, #F2EEE7).
const TEXT: [u8; 3] = [0xF2, 0xEE, 0xE7];
const GREEN: [u8; 3] = [0x1D, 0xB9, 0x54];

fn dir() -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("encore-render");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run `script` and shoot the screen: the picture and the log.
fn render(name: &str, script: &str) -> (PathBuf, String) {
    let out = dir().join(format!("{name}.png"));
    let data = dir().join(format!("data-{name}"));
    let _ = std::fs::remove_dir_all(&data);
    let run = Command::new(env!("CARGO_BIN_EXE_tvos-encore"))
        .args(["--headless", "--data", &data.to_string_lossy()])
        .args(["--script", &format!("{script} shot:{}", out.display())])
        .output()
        .expect("run tvos-encore");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{log}");
    (out, log)
}

/// What Encore asked Soloist, in order.
fn asked(log: &str) -> Vec<&str> {
    const COMMANDS: [&str; 10] = ["Play", "PlayUri(", "Pause", "SkipNext", "SkipPrev", "Seek(", "SetShuffle(", "SetRepeat(", "AddToQueue(", "Activate"];
    log.lines().filter_map(|l| l.split("encore: ").nth(1)).filter(|c| COMMANDS.iter().any(|k| c.starts_with(k))).collect()
}

/// What Soloist would send, in a file for a `soloist:` step.
fn message(name: &str, json: &str) -> String {
    let p = dir().join(format!("{name}.json"));
    std::fs::write(&p, json).unwrap();
    format!("soloist:{}", p.display())
}

/// The screen's pixels, RGB, 1920 × 1080.
fn load(png_path: &Path) -> Vec<u8> {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(png_path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!((info.width, info.height), (1920, 1080));
    buf
}

fn pixel(png_path: &Path, x: u32, y: u32) -> [u8; 3] {
    let buf = load(png_path);
    let i = ((y * 1920 + x) * 3) as usize;
    [buf[i], buf[i + 1], buf[i + 2]]
}

/// The text field the keyboard opened with.
fn keyboard(log: &str) -> &str {
    log.lines().find(|l| l.contains(r#""type":"text-input""#)).unwrap_or_else(|| panic!("no keyboard: {log}"))
}

#[test]
fn without_a_key_it_shows_the_code_and_offers_the_keyboard() {
    let (p, _) = render("setup", "");
    assert_eq!(pixel(&p, 1280, 216), FOCUS, "the QR code's white panel");
    assert_eq!(pixel(&p, 1300, 236), [0; 3], "the code's corner is dark");
    assert_eq!(pixel(&p, 700, 740), FOCUS, "Type the key has the focus");
    let (_, log) = render("setup-type", "ok");
    let ask = keyboard(&log);
    assert!(ask.contains(r#""title":"Soloist key""#) && ask.contains(r#""secret":true"#), "{ask}");
}

#[test]
fn a_phone_picking_the_tv_opens_now_playing() {
    let (p, _) = render("playing", "playing-demo");
    assert_eq!(pixel(&p, 1193, 750), FOCUS, "play/pause is focused");
    assert_ne!(pixel(&p, 470, 490), pixel(&p, 1500, 300), "the cover is drawn over the backdrop");
    // 1:23 of 3:35: the bar is filled to there and not beyond.
    let filled = 880 + (890.0 * 83.0 / 215.0) as u32;
    assert_eq!(pixel(&p, filled - 10, 643), TEXT, "played");
    assert_ne!(pixel(&p, filled + 10, 643), TEXT, "to come");
}

#[test]
fn the_player_s_controls_ask_soloist() {
    let (_, log) = render("controls", "playing-demo left left ok right ok right ok right ok right ok");
    assert_eq!(asked(&log), ["SetShuffle(false)", "SkipPrev", "Pause", "SkipNext", "SetRepeat(Context)"], "{log}");
    // Up: the bar; Right seeks ten seconds on.
    let (_, log) = render("seek", "playing-demo up right");
    assert_eq!(asked(&log), ["Seek(93000)"], "{log}");
    // The remote's media keys, from anywhere.
    let (_, log) = render("media-keys", "playing-demo back play-pause fast-forward rewind");
    assert_eq!(asked(&log), ["Pause", "SkipNext", "SkipPrev"], "{log}");
}

#[test]
fn home_plays_songs_in_their_album_and_opens_the_rest() {
    let (p, _) = render("home", "playing-demo back");
    assert_eq!(pixel(&p, 760, 50), FOCUS, "the Home tab is focused");
    // The first tile: an album, its page, Play.
    let (_, log) = render("home-album", "playing-demo back down ok ok");
    assert!(log.contains(r#"Context { context_uri: "spotify:album:citylights", offset_uri: "" }"#), "{log}");
    assert_eq!(asked(&log), [r#"PlayUri("spotify:album:citylights")"#, "SetShuffle(false)"], "{log}");
    // On repeat, the third shelf: a song plays at once, in its album.
    let (_, log) = render("home-song", "playing-demo back down down down ok");
    assert!(log.contains(r#"Context { context_uri: "spotify:album:citylights", offset_uri: "spotify:track:nightdrive" }"#), "{log}");
    // Menu on a song: up next.
    let (_, log) = render("home-queue", "playing-demo back down down down right menu");
    assert_eq!(asked(&log), [r#"AddToQueue("spotify:track:morninglight")"#], "{log}");
}

#[test]
fn a_page_plays_from_any_song_and_shuffles() {
    let (_, log) = render("album-song", "album-demo down down ok");
    assert!(log.contains(r#"offset_uri: "spotify:track:t1citylights""#), "{log}");
    let (_, log) = render("album-shuffle", "album-demo right ok");
    assert_eq!(asked(&log), [r#"PlayUri("spotify:album:citylights")"#, "SetShuffle(true)"], "{log}");
    let (_, log) = render("album-queue", "album-demo down menu");
    assert_eq!(asked(&log), [r#"AddToQueue("spotify:track:t0citylights")"#], "{log}");
    // An artist: top songs as a list, then their albums open.
    let (_, log) = render("artist-play", "artist-demo ok");
    assert!(log.contains(r#"Uris { uris: ["spotify:track:nightdrive""#), "{log}");
    // Down to the end: the last album.
    let (p, _) = render("artist-album", &format!("artist-demo{} ok", " down".repeat(20)));
    assert_eq!(pixel(&p, 700, 470), FOCUS, "the album's Play button");
    // Back closes pages, one at a time.
    let (p, _) = render("album-back", "playing-demo back down ok back");
    assert_eq!(pixel(&p, 246, 400), pixel(&render("home-tile", "playing-demo back down").0, 246, 400), "home again, where it was");
}

#[test]
fn search_finds_music_and_opens_links() {
    let (_, log) = render("search-keyboard", "playing-demo back right ok");
    assert!(keyboard(&log).contains(r#""title":"Search Spotify or paste a link""#), "{log}");
    let (_, log) = render("search-song", "playing-demo back right ok type:neon ok");
    assert!(log.contains(r#"offset_uri: "spotify:track:neonrain""#), "{log}");
    let (_, log) = render("search-link", "playing-demo back right ok type:https://open.spotify.com/album/4aawyAB9vmqN3uQ7FjRGTy ok");
    assert!(log.contains(r#"PlayUri("spotify:album:4aawyAB9vmqN3uQ7FjRGTy")"#), "{log}");
    // A recent search, again.
    let (_, log) = render("search-again", "home-demo right down down ok ok");
    assert!(log.contains(r#"offset_uri: "spotify:track:nightdrive""#), "{log}");
}

#[test]
fn the_library_opens_liked_songs() {
    let (_, log) = render("library-liked", "library-demo down ok ok");
    assert!(log.contains(r#"Uris { uris: ["spotify:track:nightdrive""#), "{log}");
}

#[test]
fn soloist_s_messages_change_what_is_drawn() {
    // Paused by the phone: OK on play/pause plays.
    let paused = message("paused", r#"{"type":"playback_changed","status":"paused"}"#);
    let (_, log) = render("paused", &format!("playing-demo {paused} ok"));
    assert_eq!(asked(&log), ["Play"], "{log}");
    // Another phone took over: Now Playing closes.
    let away = message("away", r#"{"type":"device_changed","is_active":false,"device_name":"Living room"}"#);
    let (p, _) = render("away", &format!("playing-demo {away}"));
    assert_eq!(pixel(&p, 760, 50), FOCUS, "Home's tab");
    // Something it doesn't know is ignored.
    let new = message("new", r#"{"type":"something_new","x":1}"#);
    let (p, _) = render("unknown", &format!("playing-demo {new}"));
    assert_eq!(pixel(&p, 1193, 750), FOCUS);
}

#[test]
fn settings_rename_sign_in_and_forget_after_asking() {
    let settings = "waiting-demo right right right down";
    let (p, log) = render("settings", settings);
    assert_eq!(pixel(&p, 500, 300), FOCUS, "the first row");
    assert!(!log.contains("text-input"));
    let (_, log) = render("rename", &format!("{settings} ok"));
    assert!(keyboard(&log).contains(r#""initial":"Living room""#), "{log}");
    // Sign in: a code for the phone, never a keyboard.
    let (p, log) = render("sign-in", &format!("{settings} down ok"));
    assert!(!log.contains("text-input"), "{log}");
    assert_eq!(pixel(&p, 1280, 216), FOCUS, "the QR code's white panel");
    // Forget: the first OK only asks; Up or Back says no.
    for no in ["", "up", "back"] {
        let (_, log) = render("forget-no", &format!("{settings} down down down ok {no}"));
        assert!(!log.contains("forgotten"), "{no}: {log}");
    }
    let (p, log) = render("forget", &format!("{settings} down down down ok ok"));
    assert!(log.contains("The account was forgotten"), "{log}");
    assert_eq!(pixel(&p, 1280, 216), FOCUS, "setting up again");
    // Back: the bar; Back on Home leaves.
    let (_, log) = render("leave", "waiting-demo back");
    assert!(log.contains(r#""type":"close""#), "{log}");
}

#[test]
fn an_account_spotify_refuses_is_told_to_add_it_under_user_management() {
    let (p, log) = render("not-listed", "not-listed-demo");
    assert!(!log.contains("panicked"), "{log}");
    assert_eq!(pixel(&p, 760, 50), FOCUS, "Home's tab");
}

#[test]
fn trouble_is_said_with_a_way_out() {
    let (p, log) = render("failed", "failed-demo");
    assert_eq!(pixel(&p, 400, 660), FOCUS, "Try again");
    assert!(!log.contains("Retry"));
    let (p, _) = render("bad-key", "bad-key-demo ok");
    assert_eq!(pixel(&p, 1280, 216), FOCUS, "the code again");
    let (p, _) = render("downloading", "downloading-demo");
    assert_eq!(pixel(&p, 100, 604), TEXT, "busy");
    // Never paired: Home says how, before anything else.
    let (p, _) = render("pair", "waiting-demo down");
    assert_eq!(pixel(&p, 90, 240), FOCUS, "the pairing card's focus ring");
}

#[test]
fn setting_up_stays_until_every_step_is_done() {
    // The key is in: the steps stay, with the code for the rest.
    let (p, log) = render("setup-key", "setup-key-demo");
    assert_eq!(pixel(&p, 1280, 216), FOCUS, "the code, for the phone's steps left");
    assert_eq!(pixel(&p, 106, 378), GREEN, "step 1 ticked");
    assert!(!log.contains("Key saved"), "no toast: the steps say it");
    // The phone's part done: pick the TV, no code.
    let (p, _) = render("setup-pick", "setup-pick-demo");
    assert_ne!(pixel(&p, 1280, 216), FOCUS, "no code once the phone's steps are done");
    // Picked: all set; OK goes to Home.
    let (p, _) = render("setup-done", "setup-done-demo");
    assert_eq!(pixel(&p, 106, 630), GREEN, "step 4 ticked");
    let (p, _) = render("setup-finish", "setup-done-demo ok");
    assert_eq!(pixel(&p, 760, 50), FOCUS, "Home's tab");
    // Left for later: Home, with the pairing card first.
    let (p, _) = render("setup-later", "setup-key-demo back");
    assert_ne!(pixel(&p, 1280, 216), FOCUS, "setup left");
}

#[test]
fn a_song_is_remembered_with_its_name_which_soloist_tells_after_its_uri() {
    // Soloist tells a new song's URI first, its name a moment later.
    let bare = message("track-bare", r#"{"type":"track_changed","item":{"uri":"spotify:track:later","entity_type":"track"}}"#);
    let named = message(
        "track-named",
        r#"{"type":"track_changed","item":{"uri":"spotify:track:later","entity_type":"track","decorations":{"identity":{"name":"Named Later"}}}}"#,
    );
    render("track-named", &format!("{bare} {named}"));
    let data = dir().join("data-track-named");
    let saved = walk(&data).into_iter().find(|p| p.ends_with("recent-music")).map(|p| std::fs::read_to_string(p).unwrap());
    let saved = saved.unwrap_or_else(|| panic!("nothing remembered in {}", data.display()));
    assert!(saved.contains("Named Later"), "{saved}");
    assert_eq!(saved.matches("spotify:track:later").count(), 1, "once, with its name: {saved}");
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            found.extend(walk(&p));
        } else {
            found.push(p);
        }
    }
    found
}
