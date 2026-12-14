//! Opt-in anonymous read-only smoke test of search → media → decoder → CPAL.
use anyhow::{Context, Result, bail, ensure};
use metro_audio::{Event, Player};
use metro_youtube::{AudioFormat, Youtube};
use std::{
    thread,
    time::{Duration, Instant},
};

fn await_audio(player: &mut Player, offset: f64) -> Result<()> {
    let start = Instant::now();
    let mut started = false;
    while start.elapsed() < Duration::from_secs(25) {
        match player.poll() {
            Some(Event::Started | Event::Transition) => {
                println!(
                    "First decoded device callback after {:?} at offset {offset:.1} s",
                    start.elapsed()
                );
                started = true;
            }
            Some(Event::Ended) => bail!("Unexpected end of audio"),
            Some(Event::Error(e)) => bail!("{e}"),
            None => (),
        }
        if started && player.position() > offset + 2.0 {
            println!(
                "Playback advanced past {:.2} s with {} underruns",
                player.position(),
                player.underruns()
            );
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    bail!("Timed out waiting for playback")
}

fn main() -> Result<()> {
    ensure!(
        std::env::args().nth(1).as_deref() == Some("--live"),
        "Run with --live to perform an anonymous streaming check."
    );
    let youtube = Youtube::new(None)?;
    let results = youtube.search("classical piano")?;
    let track = results
        .iter()
        .find(|t| t.duration > 90)
        .context("No suitable result")?;
    let start = Instant::now();
    let format = match std::env::args().nth(2).as_deref() {
        Some("--aac") => AudioFormat::Aac,
        Some("--opus") => AudioFormat::Opus,
        _ => AudioFormat::Automatic,
    };
    println!("Requested format {format:?}");
    let (url, ua) = youtube.stream_as(&track.id, format)?;
    println!(
        "{} results. Stream resolved in {:?}. App output muted.",
        results.len(),
        start.elapsed()
    );
    let mut player = Player::default();
    player.set_volume(0.);
    player.play_remote(url, ua);
    await_audio(&mut player, 0.)?;
    for offset in [65., 5.] {
        player.seek(offset);
        await_audio(&mut player, offset)?;
    }
    player.stop();
    Ok(())
}
