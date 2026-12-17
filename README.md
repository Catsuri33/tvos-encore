# Encore for Matte

Spotify on a [Matte](https://github.com/RichardDorian/Matte) box, made for
the remote. Browse your music, search Spotify, open an album, an artist
or a podcast and play it on the TV, or pick the TV in Spotify on your
phone like any speaker. The sound is Spotify's own player, **Soloist**,
going through Matte's audio.

Every picture below is the real app, rendered headlessly from made-up
music (`tools/screenshots.sh`): no VM, no Spotify account, no network.

## Home

Shelves of your music: what you played recently, your playlists, what's
on repeat, your top artists, saved albums and podcasts. The focused tile
lifts and grows; the tab bar slides away as you scroll down and comes
back when you go up. What plays is always one press away, top right.

![Home](docs/screenshots/home.png)

![Home, further down: your songs and top artists](docs/screenshots/home-shelves.png)

## Now Playing

The cover over a blurred, dimmed copy of itself. Shuffle, previous,
play/pause, next, repeat (off, all, one), like the song and Up Next. Up
from the controls focuses the bar: Left and Right seek ten seconds.

![Now Playing](docs/screenshots/playing.png)

| Seeking | Up Next |
| --- | --- |
| ![Seeking](docs/screenshots/seek.png) | ![Up Next](docs/screenshots/queue.png) |

## Albums, playlists, artists, podcasts

Each opens as a page with its picture's colours behind it: Play, Shuffle,
Save to your library, the artist, Follow. Down goes to the songs; the header slides away as the
list takes the screen. OK on a song plays the album or playlist from that
song; Menu adds it to Up Next.

![An album](docs/screenshots/album.png)

| Down the list | An artist |
| --- | --- |
| ![An album's songs](docs/screenshots/album-tracks.png) | ![An artist](docs/screenshots/artist.png) |

Podcasts pick up where they stopped. Encore notes where an episode is
while it plays, so starting it again resumes there, a few seconds back
(from the start once it was played to the end). Episodes Encore hasn't
played take Spotify's own resume point. Their rows show what's left
with a thin bar, or Played; Home has **Continue Listening** with the
ones under way, and so does Matte's Home row.

| A podcast's episodes | Continue Listening |
| --- | --- |
| ![A podcast's episodes](docs/screenshots/podcast.png) | ![Continue Listening](docs/screenshots/continue.png) |

## Search and your library

Search songs, artists, albums, playlists, podcasts and episodes, or paste
an `open.spotify.com` link. Recent searches are kept for a quick repeat.
The library has Liked Songs, your playlists, albums, followed artists and
podcasts.

![Search results](docs/screenshots/search.png)

| Recent searches | Your library |
| --- | --- |
| ![Recent searches](docs/screenshots/search-start.png) | ![Your library](docs/screenshots/library.png) |

## On Matte's Home

Encore puts one row on Matte's Home, under the apps, that stays there
while Encore is closed: **Recently Played**, podcasts under way first,
then what played on the TV, then what the account played elsewhere
(**Your Playlists** until anything has played). It's up to date the
moment a song changes, so going Home right after shows it. Each card is
the cover on its own blurred colours. OK on a card opens Encore right
there: a playlist, an album or a podcast on its page, a song playing.
Encore also opens `spotify:` URIs and `open.spotify.com` links that
other apps hand to Matte. Forgetting the account takes the row away.

## Name on Spotify

Encore uses the name from **Matte Settings > System > Name** when it starts.
After renaming your TV, reopen Encore to see the new name in Spotify Connect.
Older Matte versions use the hostname when available, otherwise “TV”.

To use a different name just for Spotify, set **Name on Spotify** in Encore's
settings. Clear the field and save to follow Matte's name again.

## Setting up

One QR code, scanned once, on Wi-Fi or mobile data, and one Spotify
site for everything. The TV lists the four steps and ticks each one off
as it arrives from the phone; it stays on them until the last is done (or
you choose **Finish later**), so nobody takes the first tick for the end:

1. **Soloist's key** makes the TV a Spotify Connect speaker. Open Encore and
   scan the code: the phone page opens your key on Spotify for Developers
   (a Premium account generates one once), you tap **Copy**, come back and
   tap **Paste** and **Send to the TV**. Or type it with the remote.
2. **Your Spotify app**, on the same page and the same Spotify site: the
   page walks you through making a free app named after you (copy buttons
   for every field) and sends its client ID to the TV, which keeps it.
3. **Sign in to Spotify**, still on that page, for Home's shelves, search
   and your library. No password is typed on the TV. (Later: Settings >
   Spotify account shows a code for just this step.)
4. **Pick the TV once from a phone.** Soloist signs in through Spotify
   Connect: in Spotify, tap the devices icon and choose the TV. It's the
   only way Spotify lets Soloist sign in (step 3 is for Encore's screens,
   not the player). It keeps that session, so from then on everything can
   start from the remote.

The phone page lives on GitHub Pages (`docs/pair/`). What it sends back,
the key or the sign-in code, goes through the public relay
[ntfy.sh](https://ntfy.sh) on a random topic, sealed with AES-GCM under a
key that only the QR code holds (after its `#`, which browsers never
send). The relay sees only noise; the TV and the phone need not share a
network.

| The code | The key is in, the rest to go |
| --- | --- |
| ![Setting up](docs/screenshots/setup.png) | ![The steps ticked off](docs/screenshots/setup-key.png) |

| The last step: pick the TV | Signing in again later |
| --- | --- |
| ![Pick the TV in Spotify](docs/screenshots/setup-pick.png) | ![Sign in to Spotify](docs/screenshots/account.png) |

| Before the first pick | Settings |
| --- | --- |
| ![Pick the TV once](docs/screenshots/pair.png) | ![Settings](docs/screenshots/settings.png) |

In Matte's virtual machine (`just run-qemu`), the VM sits on libvirt's
`virbr0` bridge with the host, so Spotify on the host sees the TV's
Spotify Connect speaker over mDNS. Phones on the LAN don't reach that
bridge: pick the TV from Spotify on the host.

### The Spotify Web API client

Search, the library and Home use Spotify's Web API with Authorization Code
+ PKCE. Encore has no client ID of its own: each household makes its own
free app on Spotify for Developers (step 2 above), so nobody waits on
anyone's list, and no secret is involved (PKCE needs none). Spotify allows
a Development Mode app only the accounts added under **User Management**
(up to five), so the phone page has a step for it: add the Spotify account
that will sign in on the TV. Any app needs this redirect URI:

```text
https://ghadisaab.github.io/tvos-encore/oauth-callback/
```

That page hands the code back to the TV through the same sealed relay.

Encore uses only what Spotify's Web API allows apps in Development Mode
since February 2026: an artist's popular songs come from search, saving
and following go through `/me/library`, and Spotify lists the songs of
your own playlists only (others still play). There
is no client secret anywhere, and the refresh token stays on the TV.

## How it works

- **One player.** Every song plays in Soloist, Spotify's official headless
  Connect receiver. When the TV is one of the signed-in account's
  devices, Encore starts music through the Web API so an album plays from
  the song you chose, with its queue; otherwise Soloist plays the URI
  itself. Nothing is reverse-engineered.
- **Soloist isn't in the package.** Spotify doesn't allow redistributing
  it: Encore downloads it from Spotify's CDN, about 15 MB, the first time,
  checks for a new build every three days and keeps the last one that
  worked. A build stops working 90 days after it was made; Encore warns
  two weeks before if it can't update.
- **The sound goes through Matte's player**, like a video's: the output
  you chose, Bluetooth, volume, delay. Soloist plays through PulseAudio,
  which Matte doesn't have; Encore carries its own `lib/libpulse.so.0`
  ([pulse-bridge](pulse-bridge/)), the part of PulseAudio's API Soloist
  uses, handing the samples to a Matte live audio stream. Only Soloist
  loads it.
- **Fast on a TV.** The screen's lists are models Encore keeps and changes
  row by row, so a key press moves the focus and rebuilds nothing. Covers
  are fetched four at a time off the UI thread, only near the focus,
  decoded at the size they're drawn, and cached. Only geometry animates,
  on Matte's motion curve, and Reduce Motion is honoured.
- **The music stops when you leave Encore.** Matte apps run only while
  they're on screen.

The code: `src/main.rs` (state, Soloist, the Web API), `src/nav.rs`
(pages and the remote), `src/draw.rs` (the screen), `src/images.rs`
(covers), `src/spotify.rs` (the Web API), `ui/main.slint` (the window).

It needs a Matte with audio streams for apps (decision 0041 in Matte).

## The remote

| Key | Does |
| --- | --- |
| Arrows, OK | Move, open, play |
| Back | Close a page; on a tab, go to the tab bar; on Home's bar, leave |
| Menu | On a song: add it to Up Next. In Now Playing: Up Next |
| Play/Pause, ⏩, ⏪ | Anywhere: play or pause, next, previous |
| Info | Now Playing |

## Install

From Matte: **App Store** > Encore > Install. Or add this repository in
**App Store > Repositories > Add**: `GhadiSaab/tvos-encore`.

Encore is a sandboxed Matte app, `ghcr.io/ghadisaab/encore`, signed with
[`cosign.pub`](cosign.pub): it runs in its own container, with no access
to the rest of the TV. It needs a Matte with the audio stream for
sandboxed apps (`org.matte.audio.v1`,
[RichardDorian/Matte#146](https://github.com/RichardDorian/Matte/pull/146)).
Soloist runs from memory there: nothing an app writes may run.

Matte no longer installs the `.tar.gz` package that releases also carry.

## Build

```sh
cargo test --workspace          # the bridge, a made-up Soloist end to end, headless renders
tools/package.sh                # dist/tvos-encore-<version>-x86_64-linux-gnu.tar.gz
tools/screenshots.sh            # docs/screenshots/
cargo run --example pair        # the phone setup from a terminal: QR code, relay, real sign-in
```

`fake-soloist` (src/bin/) is a made-up Soloist for the tests: it serves
the WebSocket API and plays a tone through the bridge. It isn't packaged.
Running Encore with `ENCORE_SOLOIST=/path/to/soloist` uses that Soloist
instead of downloading one.

`cargo run --example pair` runs the phone setup without Matte: it prints
the QR code in the terminal and signs in for real. With no
`--client-id`, the phone page shows what a new TV shows: the guide to
making your Spotify app. `--key` asks for a Soloist key too (it is
only counted, never shown).

## License

GPL-3.0-or-later. Soloist is Spotify's, under Spotify's terms, and isn't
part of this repository or its packages.
