//! Manual Windows audio-device probe. Output is muted unless --audible is supplied.
use anyhow::{Result, bail, ensure};
use metro_audio::{Event, Player, Queue};
use metro_core::Track;
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn wait(player: &mut Player, until: fn(&Event) -> bool) -> Result<Duration> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        match player.poll() {
            Some(Event::Error(message)) => bail!("{message}"),
            Some(event) if until(&event) => return Ok(start.elapsed()),
            Some(event) => bail!("Unexpected audio event {event:?}"),
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    bail!("No response from the default audio device")
}

fn main() -> Result<()> {
    let audible = std::env::args().any(|arg| arg == "--audible");
    let mut player = Player::default();
    player.set_volume(if audible { 0.15 } else { 0.0 });
    println!("Player gain {}. System volume unchanged.", player.volume());
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/ffmpeg");
    let mut queue = Queue::default();
    for name in ["aac-140.m4a", "opus-251.webm", "aac-140.m4a"] {
        queue.push(Track {
            id: name.into(),
            ..Track::default()
        });
    }
    let source = |queue: &Queue| {
        fixtures
            .join(queue.current().unwrap().track.id.as_str())
            .to_string_lossy()
            .into_owned()
    };
    let started = |event: &Event| matches!(event, Event::Started);
    let ended = |event: &Event| matches!(event, Event::Ended);
    loop {
        let name = &queue.current().unwrap().track.id;
        player.play(source(&queue));
        let delay = wait(&mut player, started)?;
        println!("{name} first device callback after {delay:?}");
        player.stop();
        player.play_at(source(&queue), 0.75);
        wait(&mut player, started)?;
        ensure!(player.position() >= 0.75, "Resume lost the saved position");
        player.pause();
        player.seek(1.25);
        thread::sleep(Duration::from_millis(200));
        ensure!(
            player.is_paused() && player.position() == 1.25,
            "Paused seek moved"
        );
        player.resume();
        let forward = wait(&mut player, started)?;
        player.seek(0.25);
        let backward = wait(&mut player, started)?;
        let remaining = wait(&mut player, ended)?;
        println!(
            "{name} resumed after {forward:?}, seek back {backward:?}, played to end {remaining:?}, {} PCM underruns after backseek",
            player.underruns()
        );
        if !queue.advance() || queue.index() == Some(2) {
            break;
        }
    }

    let active = queue.current().unwrap().id;
    queue.move_to(2, 1);
    ensure!(
        queue.current().unwrap().id == active,
        "Queue reorder changed the active copy"
    );
    ensure!(
        !queue.remove(0) && queue.current().unwrap().id == active,
        "Removed the wrong copy"
    );
    for _ in 0..6 {
        player.play(source(&queue));
        if !queue.advance() {
            queue.previous();
        }
    }
    player.play(source(&queue));
    wait(&mut player, started)?;
    wait(&mut player, ended)?;
    println!("Rapid skips completed with one final playback.");
    player.play(fixtures.join("aac-140.m4a").to_string_lossy().into_owned());
    player.prepare_next(
        fixtures
            .join("opus-251.webm")
            .to_string_lossy()
            .into_owned(),
        None,
    );
    wait(&mut player, started)?;
    wait(&mut player, |e| matches!(e, Event::Transition))?;
    ensure!(player.position() < 0.5, "Next song kept predecessor time");
    player.seek(0.8);
    wait(&mut player, started)?;
    wait(&mut player, ended)?;
    println!("Same-stream AAC to Opus transition and successor seek passed.");
    Ok(())
}
