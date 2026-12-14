# Credits and sources

## Metrolist

Thank you to the [Metrolist team](https://github.com/MetrolistGroup/Metrolist) and [everyone who contributed to the original project](https://github.com/MetrolistGroup/Metrolist/graphs/contributors). Metrolist inspired the library, player, queue and playlist design. The original project also supplied the artwork, icon paths and synthesized audio fixtures described below.

On 14 December 2026, [angrycat67](https://github.com/angrycat67) separated the [Rust desktop implementation](https://github.com/angrycat67/Metrolist-Fork/tree/ea5154e806a4f61ae0356d8df54d6321aad2bfc4/desktop-rust) from a development fork based on [Metrolist at `8d437c7`](https://github.com/MetrolistGroup/Metrolist/tree/8d437c7da00713286edada215d6b93e4e9646516). The standalone project uses Rust and Slint for the Windows client, with its own playback engine, SQLite library, sync logic and Windows integration. Its build, resource paths, tests and packaging now work from the Cargo workspace root.

Metrolist Rust retains the [GNU General Public License version 3](LICENSE) (GPL-3.0-only). This independent project has no affiliation with, funding from, authorization from or endorsement by MetrolistGroup, YouTube, Google LLC, MetroList MLS or their affiliates. Trademarks and service marks belong to their respective owners.

## Artwork and controls

- The window and application artwork in `assets/logo.ico` and `assets/logo.png` comes unchanged from Metrolist's [Windows icon](https://github.com/MetrolistGroup/Metrolist/blob/8d437c7da00713286edada215d6b93e4e9646516/desktopApp/src/desktopMain/resources/logo.ico) and [shared logo](https://github.com/MetrolistGroup/Metrolist/blob/8d437c7da00713286edada215d6b93e4e9646516/shared/src/commonMain/composeResources/drawable/logo.png).
- The 28 button icons in `app/ui/icons` use [Google Material Symbols](https://github.com/google/material-design-icons/tree/10ecc14790612ca8fd164e3f4ffe9c16fc50d5b7/symbols/web) under the [Apache License 2.0](assets/material-symbols/LICENSE). The [Metrolist vector paths](https://github.com/MetrolistGroup/Metrolist/tree/8d437c7da00713286edada215d6b93e4e9646516/shared/src/commonMain/kotlin/com/metrolist/shared/ui/icons) were converted to white SVGs for Slint. Metrolist's [generator](https://github.com/MetrolistGroup/Metrolist/blob/8d437c7da00713286edada215d6b93e4e9646516/scripts/generate_material_symbols.py) records the source revision and variants.

The Home, Discover, Tune and Lyrics controls have original SVGs for this client. The 28 Material Symbols above are unchanged.

## Music services

[LRCLIB](https://lrclib.net/) provides online timed lyrics on request. The app also reads local LRC files. Thanks to the [ytmusicapi](https://github.com/sigma67/ytmusicapi) maintainers for public reference material on [playlist operations](https://github.com/sigma67/ytmusicapi/blob/main/ytmusicapi/mixins/playlists.py) and [search filters](https://github.com/sigma67/ytmusicapi/blob/main/ytmusicapi/parsers/search.py). [Limusic](https://github.com/SimoHypers/limusic) is a reference for playback features and desktop comparisons.

## Audio test fixtures

The AAC and Opus files in `tests/fixtures/ffmpeg` are unchanged [Metrolist test tones](https://github.com/MetrolistGroup/Metrolist/blob/8d437c7da00713286edada215d6b93e4e9646516/docs/test-fixtures.md#audio-decode-fixtures), dedicated to the public domain under [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). Both contain two seconds of a stereo 440 Hz sine wave. To regenerate them with FFmpeg n9.0.2, run these commands in an empty directory.

```sh
ffmpeg -f lavfi -i 'sine=frequency=440:sample_rate=48000:duration=2' -ac 2 -c:a libopus -b:a 128k opus-251.webm
ffmpeg -f lavfi -i 'sine=frequency=440:sample_rate=44100:duration=2' -ac 2 -c:a aac -b:a 128k -movflags +faststart aac-140.m4a
```

## Dependencies

[Slint](https://slint.dev/) powers the interface. SQLite stores the library. [Symphonia](https://github.com/pdeljanov/Symphonia), [ruopus](https://crates.io/crates/ruopus) and [CPAL](https://github.com/RustAudio/cpal) handle decoding and audio output. Microsoft Edge WebView2 provides the sign-in window.

[Cargo.lock](Cargo.lock) records the exact dependency versions. Windows packages include `DEPENDENCIES.txt` and the license files and notices available at crate roots in `THIRD-PARTY-NOTICES.txt`. Before distributing a binary, review these notices and the separate terms for bundled components, including [Symphonia's MPL 2.0](https://www.mozilla.org/MPL/2.0/) and the [Microsoft WebView2 SDK](https://www.nuget.org/packages/Microsoft.Web.WebView2).
