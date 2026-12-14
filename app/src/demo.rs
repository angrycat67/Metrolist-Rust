//! Locally synthesized examples. They have no YouTube identity and never sync.
use anyhow::{Context, Result};
use metro_core::{Account, Entry, Library, Playlist, Track};
use std::{f32::consts::TAU, fs, io::Write, path::Path};

const PIECES: [(&str, &str, &str, u32); 9] = [
    ("Amber Hour", "Glass Keys", "Daybreak", 64),
    ("Driftwood", "Soft Current", "Shorelines", 72),
    ("Violet Skies", "Paper Moons", "Slow Orbit", 80),
    ("The Long Way Home", "Glass Keys", "Daybreak", 68),
    ("Rain on the Roof", "Quiet Signal", "Understory", 84),
    ("Tidal Pool", "Soft Current", "Shorelines", 76),
    ("Afterglow", "Paper Moons", "Slow Orbit", 88),
    ("Through the Pines", "Quiet Signal", "Understory", 92),
    ("Last Light", "Glass Keys", "Daybreak", 96),
];

pub fn local() -> &'static Account {
    static PROFILE: std::sync::LazyLock<Account> = std::sync::LazyLock::new(|| Account {
        id: "local".into(),
        channel: "on-device".into(),
    });
    &PROFILE
}

pub fn library() -> Library {
    let songs: Vec<_> = PIECES
        .iter()
        .enumerate()
        .map(|(i, &(title, artist, album, duration))| Track {
            id: format!("sample:{i}").into(),
            title: title.into(),
            artist: artist.into(),
            duration,
            album: album.into(),
            artwork: format!("art:{i}").into(),
        })
        .collect();
    let playlist = |id: &str, title: &str, indices: &[usize]| Playlist {
        id: id.into(),
        title: title.into(),
        editable: true,
        entries: indices
            .iter()
            .enumerate()
            .map(|(i, &idx)| Entry {
                id: format!("seed:{id}:{i}"),
                track: songs[idx].clone(),
            })
            .collect(),
    };
    let playlists = vec![
        playlist("late", "Late Drive", &[2, 0, 3, 6, 8]),
        playlist("coast", "Coastline", &[1, 5, 4, 7]),
    ];
    Library {
        liked: vec![songs[0].clone(), songs[4].clone()],
        songs,
        playlists,
    }
}

pub fn render(folder: &Path, index: usize) -> Result<String> {
    let duration = PIECES.get(index).context("Unknown preview track")?.3;
    let dir = folder.join("Previews");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("keys-v1-{index}.wav"));
    let rate = 24000u32;
    let size = duration * rate * 2;
    if !path.metadata().is_ok_and(|m| m.len() == size as u64 + 44) {
        let temp = dir.join(format!("preview-{:016x}.tmp", fastrand::u64(..)));
        let mut output = fs::File::create_new(&temp)?;
        let mut wav = Vec::with_capacity(44 + size as usize / 128);
        wav.extend(b"RIFF");
        wav.extend((36 + size).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(size.to_le_bytes());
        let base = 110.0 * 2_f32.powf(index as f32 / 12.);
        let chords = [
            [0, 7, 12, 16, 23],
            [-5, 2, 7, 11, 14],
            [-3, 4, 9, 12, 16],
            [-8, -1, 4, 7, 14],
        ];
        // Each note lasts at most three seconds. Once the next beat begins,
        // no later note can affect the prefix we have written to disk.
        let count = (duration * rate) as usize;
        let mut mix = vec![0f32; 3 * rate as usize];
        let mut start = 0;
        for step in 0..128 {
            let chord = chords[(step / 8 + index) % 4];
            let note = if step % 4 == 0 {
                0
            } else {
                1 + (step * (index + 1) + step / 5) % 4
            };
            let frequency = base * 2_f32.powf(chord[note] as f32 / 12.);
            let decay = if note == 0 { 1.2 } else { 2.25 };
            let amplitude = if note == 0 { 0.32 } else { 0.19 };
            for (sample, value) in mix.iter_mut().take(count - start).enumerate() {
                let t = sample as f32 / rate as f32;
                let phase = TAU * frequency * t;
                let envelope = (t * 24.).min(1.) * (-t * decay).exp() * ((3. - t) * 4.).min(1.);
                *value += amplitude * envelope * (phase.sin() + 0.17 * (phase * 2.003).sin());
            }
            let end = count * (step + 1) / 128;
            let frames = end - start;
            for (i, &v) in mix[..frames].iter().enumerate() {
                let fade = ((count - start - i) as f32 / rate as f32 / 3.).min(1.);
                wav.extend(((v * fade * 28000.) as i16).to_le_bytes());
            }
            output.write_all(&wav)?;
            wav.clear();
            mix.copy_within(frames.., 0);
            let tail = mix.len() - frames;
            mix[tail..].fill(0.);
            start = end;
        }
        drop(output);
        fs::rename(temp, &path)?;
    }
    Ok(path.to_string_lossy().into_owned())
}

pub fn landscape(seed: usize) -> Vec<u8> {
    let palettes = [
        [0x66305b, 0xffb35e, 0xffecb5, 0x33133e],
        [0x224771, 0x67d5c7, 0xfcdcab, 0x0e2540],
        [0x322567, 0xd08efe, 0xffebe7, 0x130d46],
        [0xb74230, 0xffcf9b, 0xfff1cf, 0x481321],
        [0x145e61, 0xaeda79, 0xf3f4c8, 0x0e2f38],
        [0x1750a3, 0x80daff, 0xfffcda, 0x041845],
        [0x962c50, 0xff898f, 0xffffd3, 0x350e49],
        [0x486079, 0xb8e9dc, 0xffddaa, 0x131634],
        [0x19104c, 0xff9a67, 0xfefbc7, 0x090d28],
    ];
    let [sky, horizon, sun, ink]: [u32; 4] = palettes[seed % palettes.len()];
    let mut bytes = Vec::with_capacity(128 * 128 * 4);
    let p = seed as f32;
    for y in 0..128 {
        for x in 0..128 {
            let (u, v) = (x as f32 / 128., y as f32 / 128.);
            let (mut a, mut b, mut f) = (sky, horizon, (v * 1.55).min(1.));
            if (u - 0.5 - p.cos() * 0.19).powi(2) + (v - 0.36).powi(2) < 0.026 {
                a = sun;
                b = sun;
            }
            for layer in 0..4 {
                let l = layer as f32;
                let h = 0.49
                    + 0.113 * l
                    + 0.09 * (u * 6. + l * 2.3 + p).sin()
                    + 0.04 * (u * 14. + p + l).cos()
                    + 0.01 * (u * 42. + l).sin();
                if v > h {
                    a = horizon;
                    b = ink;
                    f = 0.35 + 0.2 * l;
                }
            }
            let grain = ((x * 83 + y * 67 + x * y * 13) % 13) as f32 - 6.;
            for shift in [16, 8, 0] {
                let channel = |rgb: u32| ((rgb >> shift) & 255u32) as f32;
                bytes.push((channel(a) * (1. - f) + channel(b) * f + grain) as u8);
            }
            bytes.push(255);
        }
    }
    bytes
}
