//! Opt-in, signed-out search and one-byte stream probe. Never print a media URL.
use metro_youtube::Youtube;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--live") {
        return Err(
            "Usage: cargo run -p metro-youtube --example anonymous -- --live [query]".into(),
        );
    }
    let query = args.next().unwrap_or_else(|| "classical piano".into());
    let youtube = Youtube::new(None)?;
    let start = Instant::now();
    let results = youtube.search(&query)?;
    println!(
        "Anonymous song search returned {} results in {:?}",
        results.len(),
        start.elapsed()
    );
    let first = results.first().ok_or("No results to probe")?;
    let start = Instant::now();
    youtube.probe_stream(&first.id, |result| println!("{result}"))?;
    println!(
        "Received the first audio byte with HTTP 206 in {:?}",
        start.elapsed()
    );
    Ok(())
}
