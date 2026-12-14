//! Anonymous, read-only smoke test. Only prints counts, never queries an account.
use metro_youtube::{Feed, Item, Youtube};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() != Some("--live") {
        return Err("Use --live for public requests".into());
    }
    let client = Youtube::new(None)?;
    let q = "classical piano";
    println!("suggestions {:?}", client.suggestions(q).map(|v| v.len()));
    let song = client.search(q)?.into_iter().next().ok_or("No seed")?;
    let mut missing = 0;
    for (name, feed) in [
        ("home", Feed::Home),
        ("explore", Feed::Explore),
        ("charts", Feed::Charts),
        ("new", Feed::Releases),
        ("artists", Feed::Artists(q.into())),
        ("albums", Feed::Albums(q.into())),
        ("radio", Feed::Radio(song.id.to_string())),
    ] {
        match client.discover(&feed) {
            Ok(v) => {
                let songs = v.iter().filter(|i| i.song().is_some()).count();
                println!("{name} {songs} songs and {} collections", v.len() - songs);
                if v.is_empty() {
                    missing += 1;
                }
                if matches!(
                    feed,
                    Feed::Artists(_) | Feed::Albums(_) | Feed::Charts | Feed::Releases
                ) && let Some(Item::Collection { id, .. }) = v.first()
                {
                    let page = client.discover(&Feed::Browse(id.clone()))?;
                    println!(
                        "{name} first detail {} songs",
                        page.iter().filter(|i| i.song().is_some()).count()
                    );
                    if !page.iter().any(|i| i.song().is_some()) {
                        missing += 1;
                    }
                }
            }
            Err(e) => {
                println!("{name} {e}");
                missing += 1;
            }
        }
    }
    if missing > 0 {
        return Err(format!("{missing} feeds unavailable").into());
    }
    Ok(())
}
