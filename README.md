# Metrolist Rust

**Metrolist Rust** is an independent, unofficial Rust reimplementation of [Metrolist](https://github.com/MetrolistGroup/Metrolist), built with Rust and Slint for native desktop performance, lower resource consumption and smooth playback.

This experimental **Windows x64** client plays local music and YouTube Music streams. You can search your library, edit playlists, and pick up where you left off. Local playback works without an account. Signed-in sync is experimental, and [comparative performance is still unverified](VERIFICATION.md#performance-status).

Maintained by [angrycat67](https://github.com/angrycat67). The original app, design and artwork are credited to the [Metrolist team and contributors](https://github.com/MetrolistGroup/Metrolist/graphs/contributors). See the [full credits and asset sources](CREDITS.md).

![Metrolist Rust showing the local sample library](screenshots/library.png)

## Build on Windows

Install [stable Rust](https://rustup.rs/) with Rustfmt and Clippy, plus the Visual Studio C++ build tools and Windows SDK for MSVC. The GNU toolchain also works with MinGW-w64, GCC, `ar` and `windres` on PATH. Open PowerShell and run these commands.

```powershell
git clone https://github.com/angrycat67/Metrolist-Rust.git
cd Metrolist-Rust
.\Build.ps1 -Check
```

The script checks formatting, runs Clippy and the offline tests, then builds and packages the app. It uses Rust on PATH or a project-local installation in `.tools`. Once dependencies are cached, add `-Offline`. The Cargo workspace includes all the app sources, assets and test fixtures.

Find the unpacked app, portable ZIP and SHA-256 checksum in `dist`. The [Windows workflow](https://github.com/angrycat67/Metrolist-Rust/actions/workflows/windows.yml) also produces unsigned MSVC builds.

## Try the portable build

1. Extract the complete ZIP to a writable folder. Keep `WebView2Loader.dll` alongside `metrolist-rust.exe` when included.
2. Run `metrolist-rust.exe`. The app is unsigned. Nine original synthesized tracks and two editable playlists are in the local profile. Audio is generated on first play. **Open files** adds links to music on this PC. Leave the source files in place.
3. Select a song to play the list from that row. The heart changes its liked state. The list with a plus adds a copy to a playlist. The list with a note appends to the queue. Open the queue from the bottom bar to move or remove individual copies. Select the pencil beside an editable playlist title to rename it.
4. Press **Ctrl+K**, enter a query and press **Enter**. Search covers the current profile’s library, liked songs and playlist tracks. YouTube Music results appear below local matches when connected. A connection is required for streaming.

With the library focused, use **Up** and **Down** to select a row, **Enter** to play it, and **Space** to play or pause. **Home**, **End**, **Page Up** and **Page Down** jump through long lists. **Ctrl+J** toggles the queue at the current song. Press **Escape** to close it.

![The playback queue with the current song selected](screenshots/queue.png)

**Account warning.** The [upstream project](https://github.com/MetrolistGroup/Metrolist#readme) warns that unofficial access may violate YouTube’s terms and put an account at risk. Use a dedicated test account and a disposable playlist for verification. Live signed-in behavior remains experimental. No account is needed for local playback.

## Find music

**Home** combines recent plays, likes and songs on this PC. With a signed-in account it opens your YouTube Music recommendations. **Explore** opens the public catalog, including **Trending** and **New releases**. Select a collection to see its contents. The back arrow returns to the previous page. Discovery shows the first available shelves, up to 240 items.

**Search** offers suggestions after two characters. After a short pause the app sends the typed query to YouTube Music, including when signed out. Press **Enter** or select a suggestion, then use **Songs**, **Artists** or **Albums** to switch results. Artist and album rows open their own pages. Play all skips collection links.

## Manage playlists

Open **Playlists** and choose **New playlist**. Use the arrows on a song to move that occurrence. The trash button beside the playlist name asks for confirmation before deletion. The minus button beside a song removes just that occurrence.

Local playlists stay on this PC. Signed-in creation, deletion and reordering require a connection, an editable playlist where applicable, and a fully synced account. New online playlists are private. The app verifies the account and reads back the playlist after a change. If confirmation fails, refresh before trying again. Structural changes are never automatically resubmitted.

## Playback options and lyrics

Open the sliders button beside **Refresh**. **Automatic** prefers Opus, **Data saver** selects the lowest known bitrate and **Highest** selects the highest available bitrate among supported direct streams. A change applies to the next stream. **Song radio** opens recommendations for the current online song. **Autoplay** is off by default. Turn it on to add up to 20 new recommendations when an online queue approaches its end. Quality and autoplay are saved per profile.

The player prepares the next song near the end of playback. When it is ready, both tracks use one audio stream for a gapless transition. A slow connection, an unsupported format or padding already encoded into the source may still produce an audible gap.

**Ctrl+L** opens timed lyrics. Select a line to seek. For local music, put a UTF-8 file like `Song.lrc` next to `Song.flac`. For online tracks, opening the panel sends the song title and artist to [LRCLIB](https://lrclib.net/) to find a timed version. The panel follows the current song until closed. No account cookies or local paths go to LRCLIB.

## Resume listening

Reopen the app and press **Play** to continue from the saved position. Playback starts paused, even if you closed the window during a song. The app remembers the queue order, selected copy of a repeated song, volume, mute and repeat mode per account and channel on this PC. Closing the window saves the position. During playback the app also saves it about every 15 seconds.

The player retries short network interruptions and reopens the default Windows output if a device disconnects. If playback still stops, reconnect and press **Play**. The player requests a fresh stream and tries the last position. Select the song in the queue to start it from the beginning.

**Recent** keeps up to 150 distinct songs for the current profile on this PC. Select the trash icon there and confirm **Clear history** to remove the local list. This leaves the queue and YouTube Music history intact. Clear the queue separately in the queue drawer. Signing out keeps the profile's listening data on disk for the next sign-in.

## Profiles and sync

Open **Sign in** and choose a method.

- **Open browser & import** opens YouTube Music in your default browser and opens the token form in the app. Follow the import steps below.
- **Use a token** opens the token form directly. It accepts your own Metrolist **Advanced Login** export, YouTube Music request headers, or a session JSON object.
- **Google sign-in window** opens YouTube Music in a private Microsoft Edge WebView2 window. Select **Sign in** on the YouTube Music page. Google may stop sign-in in embedded browsers. If it stalls, close the window and use your regular browser. If the window cannot open, install the [Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). See [Google's browser requirements](https://support.google.com/accounts/answer/7675428).

Both methods verify the active account before saving the session or sending library edits. The app protects the verified session with Windows DPAPI. Logging out removes the saved session and returns to local music.

When a session expires, automatic sync pauses. Open the account menu or press **Refresh**, then choose a sign-in method. The app checks the account and channel before replacing the saved session. Cancelling or choosing another channel leaves the current profile in place. Use **Sign out** to switch profiles.

### Import a browser session

Paste a Metrolist **Advanced Login** export if you already have one. It preserves the selected Google account index.

1. In your regular browser, sign in at [YouTube Music](https://music.youtube.com/) and select the channel you want to use.
2. Open Developer Tools, choose **Network**, then open **Library** in YouTube Music. Select a successful `POST` request to `music.youtube.com/youtubei/v1/browse`.
3. Copy the **request headers** from that request. You can also paste just the `Cookie` header with `X-Goog-AuthUser` on its own line when present. The browser guide shows where to find the headers in Chrome, Edge and Firefox. [ytmusicapi browser authentication guide](https://ytmusicapi.readthedocs.io/en/stable/setup/browser.html)
4. Paste into Metrolist Rust and select **Verify token**. Keep these headers private. They can grant access to your session.

Data lives in `%LOCALAPPDATA%\MetrolistRust`. Set `METROLIST_RUST_PROFILE` to an absolute folder before launch to isolate a test. SQLite stores metadata, filenames and pending edits, partitioned by account and channel. Signed-out changes stay local. Synthesized audio is in `Previews`. Online media URLs are resolved at playback time. There is no offline streaming cache.

An amber dot indicates a pending edit. The app saves the edit before changing the visible library. Signed-in profiles refresh on startup, after changes, on request and periodically. Uncertain writes are reconciled against complete reads before retry. Failed reads retain the last complete snapshot. An explicit rejection offers retry or discard. A conflicting rename shows both names. Other changes can continue. Sign back into the same account and channel to resume pending edits.

If you undo a playlist addition while it is syncing and several new copies appear, the app cannot tell which one you meant to remove. Discard that pending change, check the playlist and remove the intended copy yourself.

Keep only one process per profile. Close the app before copying its data or replacing the program. Preserve the entire profile, including SQLite sidecars. An encrypted session is tied to its Windows user. Never share profiles, sessions, browser data or signed audio URLs.

## Development

To run each build step separately, use PowerShell at the repository root with Rust on PATH.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --release --locked -- -D warnings
cargo test --workspace --release --locked
cargo build --workspace --release --locked
.\packaging\windows\Package.ps1
```

The GNU package includes the WebView2 loader. Use the unpacked executable for testing. The Windows workflow skips live YouTube Music checks.

## Manual checks

- `cargo run --release --locked -p metro-youtube --example discovery -- --live` checks anonymous suggestions, feeds, details and radio. It prints counts only.
- `cargo test --release --locked -p metrolist-rust live_timing_only -- --ignored` checks LRCLIB timings for a public test title without printing lyrics.

- `cargo run --release --locked -p metro-audio --example output_probe` exercises the default output device at zero gain with upstream AAC and Opus fixtures. Append `-- --audible` for a listening check.
- `cargo run --release --locked -p metro-youtube --example anonymous -- --live` performs a public search and a one-byte audio request.
- `cargo run --release --locked -p metrolist-rust --example listen -- --live` runs public playback at zero gain and seeks forward and back. Append `--aac` or `--opus` to request a particular codec. Neither live command accepts a session or writes to an account.
- `cargo run --release --locked -p metrolist-rust --example preview -- target/preview.png` renders the sample catalog for documentation. Append `--queue` to include the drawer or `--large --queue` for a synthetic 50,000-song library and queue. The diagnostic uses the app's row models and artwork workers. Its off-screen timer starts after model construction and excludes startup and display presentation.
- The [measurement protocol](benchmarks/README.md) covers large local libraries and separate comparisons against Metrolist and [Limusic](https://github.com/SimoHypers/limusic). See the [verification record](VERIFICATION.md) for results and outstanding checks.

## Scope and notices

The app supports direct AAC and Opus URLs supplied by YouTube Music. Availability varies by track and region. Protected, signature-only and SABR-only formats are unsupported. Repeated copies require distinct remote occurrence IDs. Signed-in library reads and cross-device recovery need further validation. Video, casting, device pairing, listening rooms and other operating systems are deferred.

Metrolist Rust is licensed under [GPL-3.0-only](LICENSE). Google Material Symbols are covered by the [Apache 2.0 license](assets/material-symbols/LICENSE). The portable package includes the [credits](CREDITS.md), dependency list, available crate notices and file hashes.

This project has no affiliation with or endorsement from MetrolistGroup, YouTube, Google LLC, MetroList MLS or their affiliates. All trademarks belong to their respective owners.
