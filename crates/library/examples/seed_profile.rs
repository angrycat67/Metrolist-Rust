//! Create a disposable, paused local catalog for repeatable Windows memory checks.
use anyhow::{Context, Result, ensure};
use metro_core::{Account, Library, Track};
use metro_library::{Progress, Store};
use std::{fs, path::PathBuf};

fn main() -> Result<()> {
    let folder = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("Provide a new profile directory")?,
    );
    ensure!(folder.is_absolute(), "Use an absolute path for the profile");
    fs::create_dir(&folder).context("Use a new directory under an existing parent")?;
    let account = Account {
        id: "local".into(),
        channel: "on-device".into(),
    };
    let mut store = Store::open(folder.join("library.sqlite3"))?;
    let songs: Vec<_> = (0..50_000)
        .map(|i| Track {
            id: format!("file:fixture-{i:05}.flac").into(),
            title: format!("Night train · {i:05}").into(),
            artist: format!("Artist {}", i % 500).into(),
            album: format!("Album {}", i / 12).into(),
            duration: 180,
            artwork: format!("art:{}", i / 12).into(),
        })
        .collect();
    store.save_playback(
        &account,
        &Progress {
            index: Some(24_999),
            duration: 180.,
            ..Progress::default()
        },
        Some(&songs),
        Some(&[]),
    )?;
    store.seed(
        &account,
        Library {
            songs,
            ..Library::default()
        },
    )?;
    println!(
        "Created a 50,000-song library and paused queue in {}",
        folder.display()
    );
    Ok(())
}
