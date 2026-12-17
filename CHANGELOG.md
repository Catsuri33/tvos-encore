# Changelog

## [Unreleased]

## [0.7.5] - 2026-12-17

- Spotify Connect now uses the name you set in Matte under **Settings > System > Name**.
  Reopen Encore after renaming the TV. Spaces and accents are preserved on supported Matte builds.
- Existing custom names stay in place. Clear **Name on Spotify** in Encore and save
  to follow Matte's name again. Older builds still use the hostname or “TV”.

## [0.7.4] - 2026-12-17

- Encore runs on ARM64 too: the Raspberry Pi 3, 4 and 5. Each release
  builds the sandboxed app for x86-64 and ARM64 on their own runners,
  signs both, and publishes an index of them as `latest`. Matte's App
  Store installs the one for its box. On ARM64 Encore downloads Spotify's
  arm64 Soloist.
- `tools/payload.sh` builds for the machine it runs on (`ENCORE_ARCH`
  for another) into `dist/payload-<arch>`, with `dist/manifest-<arch>.json`.

## [0.7.3] - 2026-12-15

- Adding `GhadiSaab/tvos-encore` as a repository in the App Store installs
  Encore again: `matte-repo.toml` lists the signed sandboxed app, as Matte
  no longer installs packages.
- When Soloist doesn't start, the log says why, not that its crash
  reporter can't run in the sandbox.
- Encore plays at full volume, so the TV's volume is the one that counts:
  Soloist started at 40 each time, which was close to silent.

## [0.7.2] - 2026-12-15

- Sandboxed Encore keeps and starts Soloist 2.0: the version check after
  downloading now passes Soloist's library path, and a Soloist held in
  memory is started through the dynamic loader so Soloist 2.0 no longer
  aborts trying to resolve a memfd `/proc/self/exe`.
- A focused tile now draws a focus ring round its cover (a circle round
  an artist), matching Matte's design system.

## [0.7.1] - 2026-12-12

- Encore is published sandboxed too: each release pushes it to
  `ghcr.io/ghadisaab/encore`, signed with cosign (`cosign.pub`), and
  `sandboxed/matte-repo.toml` lists it for Matte's App Store. It needs a
  Matte with `org.matte.audio.v1` (RichardDorian/Matte#146).
  `tools/payload.sh` builds the payload; `tools/oci.sh` packs it signed
  with a development key, for a box or QEMU without a registry.

## [0.7.0] - 2026-12-12

- Encore runs on Matte, TV OS's new name: it is built with `matte-app`,
  and a release publishes `matte-package.toml` (what Matte's App Store
  reads) instead of `tvos-package.toml`. The repository file is
  `matte-repo.toml`.
- Matte's palette: Encore's screens take the new text colour.
- Encore runs as a sandboxed Matte app too (an OCI artifact,
  `tools/oci.sh`, `manifest.json`), on `matte-sdk`: the same program as
  the package. Sandboxed, Soloist runs from a sealed copy in memory, as
  nothing an app writes may run there, and its sound goes through
  `org.matte.audio.v1`. It needs a Matte with that API and with
  rtnetlink for apps (RichardDorian/Matte#146) for Spotify Connect to
  find the TV.

## [0.6.1] - 2026-12-09

- One row on TV OS's Home instead of two: **Recently Played** (the
  playlists only until anything has played). Encore 0.6.0's playlists
  row goes away the first time Encore runs.
- Home's row is up to date as soon as a song changes: going Home right
  after playing (which closes Encore) no longer leaves it behind.
- A song played from Spotify (on a phone or a computer) no longer shows
  on Home as a blank green card named "Song": Soloist tells the song
  before its name and cover, and Encore now keeps them when they come.
- Encore's tile on Home matches the other apps': a smaller glyph, on a
  gradient like theirs.

## [0.6.0] - 2026-12-09

- Encore on TV OS's Home: a **Recently Played** row and a **Your
  Playlists** row, with covers made for Home's cards, that stay while
  Encore is closed. OK on a card opens Encore on that playlist, album or
  podcast, or plays the song (its page, until the TV was picked once in
  Spotify). Signing out takes the playlists off Home; forgetting the
  account takes both rows and their pictures.
- Encore opens `spotify:` URIs and `open.spotify.com` links from TV OS.
- Podcasts resume where they stopped: Encore notes where an episode is
  while it plays (saved every 10 s, and when it pauses or changes), and
  starting it again picks up a few seconds before. Played to the end, it
  starts over. Episodes not played on the TV take Spotify's resume point
  once you sign in again (the phone page now asks for it).
- Episode rows show what's left and a thin bar, or Played. Home starts
  with **Continue Listening**, with a bar on each tile; TV OS's Home
  row puts those episodes first, with their progress.

## [0.5.0] - 2026-12-08

- Home and the library open with your music at once: what was last
  loaded is kept on the TV and shown while Spotify is asked again.
- Pages you've opened before show at once too, then refresh; one you open
  again within five minutes doesn't ask Spotify at all.
- Rest on an album, a playlist, an artist or a podcast for a moment and
  its page is fetched ahead, so OK opens it filled.
- Covers are kept on the TV (the system takes them back when it needs
  room), and covers scrolled past before their turn aren't fetched.
- Nothing is fetched or redrawn while Encore is covered.
- Moving the focus no longer rebuilds the rows.
- Signing out or forgetting the account empties what Encore kept.
- Under the hood: one Spotify session refresh at a time (two at once
  could sign you out), one connection pool, and one Slint file per screen.

## [0.4.0] - 2026-12-08

- Setting up stays on the TV until it's done: the four steps (the
  Soloist key, your Spotify app, signing in, picking the TV in Spotify)
  are listed and ticked off as each arrives from the phone, instead of
  Home opening after the key as if that were all. Once the phone's part is
  done the TV shows how to pick it in Spotify, then that you're all set.
  **Finish later** (or Back) leaves the rest for Home's cards.
- No "Key saved" or "Signed in" toasts while setting up: the steps say so.
- The search field spans the page, quieter at rest; focused, it lifts like
  everything else and says what OK does.

## [0.3.9] - 2026-12-08

- The phone page has a step for User Management: Spotify only lets the
  accounts listed there use your app, so you add the account that will
  sign in, right after making the app.
- Signed in with an account your app doesn't list? Home and Library now
  say to add it under User Management, instead of asking you to check the
  TV's connection.
- TV OS's decision for Encore is 0041 now.

## [0.3.8] - 2026-12-08

- Each household uses its own Spotify app: Encore no longer has a built-in
  client ID. The phone page now has three steps on the same Spotify site,
  the Soloist key, your app (made in a minute with copy buttons, named
  after you) and the sign-in. The TV keeps the app's client ID, and
  forgets it with the rest of the account.

## [0.3.7] - 2026-12-08

- Setting up works from any network: the phone page moved to GitHub
  Pages, and what it sends (the Soloist key, the sign-in) reaches the TV
  through ntfy.sh, sealed with a key only the QR code holds. The TV no
  longer serves a page on the home network.
- One scan does it all: the page opens your Soloist key on Spotify, pastes
  it with one tap, then signs you in to Spotify.
- Not on the built-in app's list? The page walks you through your own free
  Spotify app, named after you, and the TV keeps its client ID. The TV
  never asks for a client ID with the remote any more.
- The QR codes have bigger squares, easier to scan from the couch.

## [0.3.6] - 2026-12-08

- Releases have Encore's Spotify client ID built in: signing in is only
  scanning the code and agreeing on the phone, no ID to type.

## [0.3.5] - 2026-12-08

- Shelves keep only the tiles that show, and one more each side, in the
  window: with fifty playlists and fifty albums the library draws a
  frame in 9 ms instead of 16, and a press costs 0.15 ms instead of 0.37.

## [0.3.4] - 2026-12-08

- A long list (Liked Songs, a big playlist) keeps only the rows around
  the focus in the window: with 500 songs a full frame draws in 20 ms
  instead of 39, as fast as a 9-song album, and a press costs 0.17 ms.

## [0.3.3] - 2026-12-08

- The audio bridge no longer corrupts memory when Soloist frees its main
  loop while a stream's sender is still finishing: the sender keeps the
  loop's job queue alive itself (about 1 run in 75 of the bridge's test
  crashed before; none in 600 since).
- Like, save and follow send the URIs in the address, as Spotify's
  reference says, and in a JSON body if Spotify refuses that, as its
  migration guide shows.
- Checked from TV OS's App Store in QEMU: found, installed, set up with a
  key from the phone page, Soloist downloaded and talking.

## [0.3.2] - 2026-12-08

- Setting up without an address for a phone, the screen's other half
  has a soft glow instead of nothing.
- Checked on TV OS in QEMU from the release package: the key from the
  phone page, Soloist's download from Spotify, Home, the keyboard and
  Settings.

## [0.3.1] - 2026-12-08

Follows Spotify's Web API as it is for apps since February 2026.

- Like, follow and save through `/me/library`: albums, playlists and
  podcasts can now be saved to your library from their page.
- An artist's popular songs come from search (Spotify took away top
  tracks).
- A playlist that isn't yours says why its songs aren't listed; Play
  starts it all the same. Your own load 50 at a time, up to 500.
- New releases are gone from Home: Spotify no longer offers them.
- An artist's page has no empty line where a subtitle was.

## [0.3.0] - 2026-12-08

A TV music app for Spotify, made for the remote.

- A tab bar (Home, Search, Library, Settings) that slides away as you
  scroll, and what plays always one press away.
- Home: shelves of recently played music, your playlists, what's on
  repeat, top artists, saved albums and podcasts.
- Pages for albums, playlists, artists and podcasts over their cover's
  colours: Play, Shuffle, Follow, go to the artist; a song plays from
  there in its album or playlist.
- A full-screen Now Playing: seeking, shuffle, repeat, Liked Songs, Up
  Next.
- Search across songs, artists, albums, playlists, podcasts and episodes,
  with recent searches; `open.spotify.com` links open their page.
- Your library: Liked Songs, playlists, albums, followed artists,
  podcasts. Long playlists and Liked Songs list up to 500 songs.
- Playing starts from the TV once it has been picked from a phone a
  single time; music starts through the Web API in its context when the
  TV is the account's device, through Soloist alone otherwise.
- Spotify sign-in with Authorization Code + PKCE through a phone QR code.
- Faster: lists change row by row, covers load near the focus, four at a
  time, at the size they're drawn.

## [0.2.0] - 2026-12-07

- Home with recently played music and a persistent mini-player.
- Browse the full queue, open item details, play a Spotify URI and add
  tracks to the queue.
- Open an `open.spotify.com` link from the TV keyboard.
- Lower live-audio latency between Soloist, Encore and TV OS.

## [0.1.1] - 2026-12-07

- The App Store can install Encore through its stable release.
- QEMU setup advertises the host's forwarded LAN address in the QR.
- If phone setup has no reachable IPv4 address, use the remote to enter
  the key.

## [0.1.0] - 2026-12-07

### Added

- The TV as a Spotify Connect speaker, with Spotify's Soloist player:
  pick the TV in the Spotify app on a phone and the music plays here.
- Setting up from the phone: a QR code opens a page on the home network
  where the Soloist key is pasted. Or type it with the remote.
- What plays: the cover, the artists, the album, where it is, what comes
  next; shuffle, previous, play or pause, next and repeat, and the
  remote's media keys.
- Soloist is downloaded from Spotify on the TV, checked for a new build
  every three days, and the last build that worked is kept. Encore warns
  two weeks before a build stops working if it can't update.
- Settings: the name phones show, a new key, forgetting the account.

[0.1.1]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.1.1
[0.2.0]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.2.0
[0.3.0]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.0
[0.1.0]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.1.0
[0.3.1]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.1
[0.3.2]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.2
[0.3.3]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.3
[0.3.4]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.4
[0.3.5]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.5
[0.3.6]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.6
[0.3.7]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.7
[0.3.8]: https://github.com/GhadiSaab/tvos-encore/releases/tag/v0.3.8
