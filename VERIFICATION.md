# Windows verification record

**Experimental build 0.2.0 · 14 December 2026.** This is an unsigned development build. The checks below used isolated profiles and left live accounts unchanged.

## Phase 1, 14 December

The Windows x64 GNU workspace passed Rustfmt, strict Clippy and 37 offline tests. A separate opt-in LRCLIB check retrieved timed lyrics for a public track. The local navigation test created and deleted a playlist in an isolated profile, then checked that the queue and playback settings survived reopening the library.

- Signed-out discovery returned six suggestions, Home and Explore shelves, 50 chart collections and 140 new releases. Opening the first Trending collection returned 20 songs. The first release returned one song. The artist and album checks returned 15 and 30 tracks, and the radio check returned 49 suggestions. These counts vary by region and time.
- A muted Windows output test played AAC followed by Opus on one open output stream. The playback clock reset at the track boundary and seeking worked after the transition. Encoder padding and slow or interrupted downloads can still cause audible gaps.
- Account tests used a simulated service. Personalized Home and cross-device playlist edits still need the signed-in checks below. No live account was accessed or changed.

## Memory and audio checks, 14 December (0.1.0)

The Windows x64 GNU build passed Rustfmt, strict Clippy, 30 offline tests and release packaging. The six new tests cover shared track fields, on-demand HTTP initialization, a large queue round trip, malformed snapshot detection, and two audio output cases. Both Windows PowerShell 5.1 and PowerShell 7.7 passed the synthetic process and comparison checks.

- The [large-library generator](crates/library/examples/seed_profile.rs) produced the same SQLite library, queue, history and playback payloads as the previous data model. The test used a fresh profile for each launch.
- The decoder output probe exercised AAC and Opus at zero gain with pause, seek, resume and rapid skips. Both codecs reported zero underruns after the backward seek. All nine synthesized WAV files matched the previous generator byte for byte after switching to a three-second mixing buffer.
- The off-screen library and queue matched both checked-in screenshots. The renderer also completed a 50,000-song library and queue with artwork.
- The cover cache now holds at most 64 decoded 128 × 128 RGBA images, or 4 MiB of pixel data. Visible rows, decoding buffers and other allocations are separate from this limit.

### Local memory observations

These short Windows x64 GNU runs compare the previous [standalone build](https://github.com/angrycat67/Metrolist-Rust/commit/1439b304d28a7078d189fd4f3d17913525ecfa22) with the updated client. Both used isolated local profiles, no sign-in and paused playback. Each run waited 4.5 seconds after the process reached input idle. Values are the mean private working set of the main process in MiB, sampled through Windows performance counters over 8–11 seconds.

| Workload | Previous | Updated | Readings per build |
| --- | ---: | ---: | ---: |
| 50,000 songs and 50,000 queue entries, previous first | 75.64 | 61.30 | 8 |
| Same profile, updated first | 87.05 | 61.28 | 8 |
| Same profile, previous first | 75.23 | 61.23 | 10 |
| Fresh nine-song library | 47.95 | 47.50 | 8 |

Median memory across the three large-profile runs was **75.64 MiB before and 61.28 MiB after**, about 19% lower. A preliminary pair at 79.49 and 64.73 MiB was repeated because only one updated reading came back. The short sample-library run showed little change. CPU readings were noisy, so the results do not establish a CPU improvement.

The synthetic entries have short names and generated artwork. These checks do not cover sustained streaming, account sync, real album artwork or other apps. A comparison against Metrolist and Limusic still needs [matched listening sessions](benchmarks/README.md).

## Initial standalone workspace, 14 December

The independent Windows x64 GNU workspace passed Rustfmt, Clippy with warnings treated as errors, all 24 offline tests and a locked release build. The code, Slint interface, artwork and audio fixtures live in this repository. The [Windows workflow](https://github.com/angrycat67/Metrolist-Rust/actions/workflows/windows.yml) checks the MSVC build separately.

The following observations come from builds that preceded the [initial standalone commit](https://github.com/angrycat67/Metrolist-Rust/commit/1439b304d28a7078d189fd4f3d17913525ecfa22). Live playback and account checks are separate from the offline test suite.

## Recovery and large libraries, 14 December

The Windows GNU release passed 24 offline tests during development based on [Metrolist at `8d437c7`](https://github.com/MetrolistGroup/Metrolist/commit/8d437c7da00713286edada215d6b93e4e9646516). The earlier runs below describe the builds from 13 December.

- The loopback server broke two consecutive responses. Playback recovered the expected bytes and sought outside the buffer. A separate truncated AAC fixture produced an error instead of a normal track end. The Windows output probe exercised both codecs at zero gain, including resume, seek and rapid skips. Physical device loss still needs a manual test.
- SQLite regression cases reproduced a stale first read after reversing an in-flight like or rename, loss of playlist edit access and multiple possible matches for an undone addition. All three failed before the fixes and passed afterwards. The journal still uses two complete reads as its grace period for delayed writes.
- Reduced service fixtures cover 100 continuation pages, empty intermediate pages, multiple track shelves, separate visitor contexts and unrelated removal identifiers. No signed-in requests ran. Verify session expiry by cancelling the sign-in dialog, trying another channel and then returning to the original one. Check that only the last attempt resumes sync.
- The anonymous `listen` example returned 25 results per search. AAC and Opus each played at zero gain for at least two seconds at the start, after seeking to 65 seconds and after seeking back to 5 seconds. No underruns were counted during these short samples. Neither probe simulates live network loss.
- The `preview` example used the production Slint row models and artwork workers. Three 1210 × 820 renders of a synthetic 50,000-song library and 50,000-entry queue produced identical PNGs. The first off-screen frame took 475, 223 and 201 ms after model construction. The nine-song library matched the existing screenshot byte for byte. These observations exclude data loading, Windows presentation and scrolling. They cannot establish a performance gain.
- In the extracted Windows app, a separate synthetic SQLite profile exposed 50,000 library songs and 50,000 queue entries. End reached song 50,000. Ctrl+J opened the queue around the selected occurrence and Escape kept the same library rows visible. Page Up, Home and Page Down then moved through the list. These generated rows were for navigation only. Audio checks used the fixtures and public streams described above.

## Initial checks, 13 December

- Upstream source at [3955255693c0cbc1803c88cbb4ab5492fb2dbb22](https://github.com/MetrolistGroup/Metrolist/commit/3955255693c0cbc1803c88cbb4ab5492fb2dbb22). Reference package [Metrolist 14.1.0 for Windows x64](https://github.com/MetrolistGroup/Metrolist/releases/tag/v14.1.0), verified SHA-256 `836e9d11451da98c27f74394ac0cc3ee2dfed1640c73b39d483e2cd5e892ecc2`.
- Local Windows x64 machine, 16 logical processors, 15.6 GiB physical memory, Intel Iris Xe, 1920 × 1080 at 59 Hz as reported by Windows, Balanced power plan. Rust 1.100.1, GNU x64 toolchain, GCC 14.1.0. Slint 1.14.1 with its software renderer.
- The workspace includes locked Rust dependencies. For individual file hashes use `SHA256SUMS.txt` inside the package. The sidecar binds the ZIP. The `desktop-rust` CI job targets MSVC, which has not been tested here.

## Local capabilities checked

The GNU release passed formatting, strict Clippy and all 16 offline tests. An extracted portable build opened with an isolated profile and only Windows system folders on PATH. All eight manifest entries matched their hashes. The app exposed nine library tracks and named controls to Windows accessibility. The initial window was subsequently reduced to 1140 × 680 logical pixels for scaled laptop displays.

### Playback restoration

The follow-up build uses upstream base `8d437c7da00713286edada215d6b93e4e9646516`. An offline test upgraded a v1 database with a pending like. It saved a queue with duplicate songs, updated the position alone and reopened the database. The second copy, muted volume, repeat setting and recent songs survived. Other channels and accounts had empty queues and history. Clearing either list preserved the other and the pending like. A simulated full disk rolled back both the queue and its position.

The muted Windows output probe reopened the local AAC and Opus fixtures directly at 0.75 seconds, then exercised paused seek, resume, backseek and rapid skips. It reported zero underruns after both backseeks. Retrying a live expired stream and unplugging a physical audio device remain unverified.

### Capability checks

| Area | Evidence | Remaining verification |
| --- | --- | --- |
| Audio | Decoded upstream 440 Hz M4A/AAC and WebM/Opus samples. Exercised Windows output at zero app gain, pause, seek, resume, rapid skip and queue occurrence identity. Final repeated fixture probes reported zero underruns after backseek. A loopback test covers range reads, early decoding and interrupted transfers. | Listen at normal volume. Exercise loss of the active audio device, long sessions, slow connections and sudden disconnects. |
| Library | SQLite tests cover persistence, duplicate song occurrences, uncertain additions, undo, multiple profiles and channels, rename conflict, permission loss, rejected edits, incomplete snapshots and disk-full rollback. | Complete the cross-device checks below. Metadata storage is local and separate from audio. |
| Service | Offline fixtures cover account identity, incomplete pages, continuation tokens, distinct occurrence IDs, trusted media host and track selection. | Verify authenticated account menus, brand channels, large libraries, multi-page playlists and expired sessions. |
| Session | Synthetic DPAPI round-trip, tamper detection and forget check on Windows. | Interactive WebView2 sign-in, browser-component failure, verified identity across restart and sign-out. |
| Interface | A native window opened with an isolated profile. Inspected rendered library and queue layouts at 1210 × 820 using the documentation renderer. | Full keyboard and accessibility review, Windows scaling, large-library scrolling and manual interaction matrix. |

## Live public playback

The opt-in `listen` example used no account. Search returned 25 results for “classical piano”. It resolved a direct stream for a result longer than 90 seconds. The Windows output callback consumed decoded frames at zero app gain. Each case continued for at least two seconds at each position. There were no counted underruns in those short segments.

| Stream | Initial callback | Seek to 65 s | Seek back to 5 s |
| --- | ---: | ---: | ---: |
| WebM/Opus | 2.319 s | 1.798 s | 1.238 s |
| M4A/AAC | 1.155 s | 0.156 s | 0.150 s |

These are single observations from the release-mode diagnostic executable. Timing starts at the play or seek request after stream lookup. It excludes search, stream resolution and sound travelling to the listener. The initial AAC attempt timed out before the fragmented MP4 index reader was added. The corrected reader uses segment offsets and passed the repeated operation. Run with `--live --aac` or `--live --opus` to select a format. Client changes, network conditions and catalog availability can affect future runs.

## Required account checks

Use an authorized test account and disposable playlist. Validate changes through the phone and the Windows library after a fresh read. No live authenticated reads or writes were performed during this run.

1. Sign in, browse a multi-page playlist, close, reopen and verify the channel.
2. Disconnect. Like a track and append it to the playlist. Restart before reconnecting. Verify both edits are still shown and reach the phone exactly once after reconnect.
3. Remove the occurrence on the phone, refresh Windows and verify the like remains. Test unlike separately. Intentionally append two copies and remove the second, checking both order and count.
4. Interrupt an acknowledged write before its response reaches Windows. Check reconciliation before retry. Then rename a list differently on both devices. Confirm both choices resolve the conflict and unrelated edits keep moving.
5. Switch profiles with pending edits. Verify no transmission until the original identity returns. Check permission loss, revoked sign-in and partial reads. Restore the original test state.
6. Rehearse a portable upgrade preserving the entire profile, pending changes and session. Try a clean machine with no developer tools.
7. Open personalized Home. Create a private disposable playlist, add two copies of one song and a different song, move one copy and delete the playlist. Verify each change on a second device.

## Performance status

**Cross-app comparison pending.** A checksum-verified reference app started in an isolated portable folder. A single startup observation reached Windows input idle after 1,251 ms. Main-process private bytes were 413,884,416 about six seconds later. That metric excludes helpers and includes nonresident allocations. The reference profile was empty. Those numbers cannot establish library readiness, steady playback memory, frame pacing or a gain.

Use the [paired measurement protocol](benchmarks/README.md) on matching account state, audio and display settings before deciding whether to release. Record startup to a selectable song, playback private working set across helpers, frame timing, CPU, audio onset, transitions and battery behavior. Repeat in a separate session and retain raw results.
