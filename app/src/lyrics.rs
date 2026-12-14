//! Timed lyrics. Local paths never leave this process.
use anyhow::{Context, Result, ensure};
use metro_core::Track;
use std::{io::Read, path::Path, time::Duration};

#[derive(Debug, PartialEq)]
pub struct Line {
    pub ms: u64,
    pub text: String,
}

fn stamp(s: &str) -> Option<u64> {
    let (min, rest) = s.split_once(':')?;
    let (sec, frac) = rest.split_once('.').unwrap_or((rest, ""));
    if min.is_empty()
        || sec.len() != 2
        || frac.len() > 3
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let sec = sec.parse::<u32>().ok()?;
    if sec >= 60 {
        return None;
    }
    Some(
        u64::from(min.parse::<u32>().ok()?) * 60_000
            + u64::from(sec) * 1000
            + frac.parse::<u64>().unwrap_or(0) * 10u64.pow(3 - frac.len() as u32),
    )
}

fn parse(lrc: &str) -> Vec<Line> {
    let mut lines = vec![];
    let mut offset = 0i64;
    for line in lrc.trim_start_matches('\u{feff}').lines() {
        let mut text = line.trim();
        if let Some(delta) = text
            .strip_prefix("[offset:")
            .and_then(|v| v.strip_suffix(']'))
            .and_then(|v| v.trim().parse::<i32>().ok())
        {
            offset = delta.into();
            continue;
        }
        let mut times = vec![];
        while let Some((tag, rest)) = text.strip_prefix('[').and_then(|v| v.split_once(']'))
            && let Some(ms) = stamp(tag)
        {
            times.push(ms);
            text = rest;
            if times.len() >= 32 {
                break;
            }
        }
        let text = text.trim();
        if text.is_empty() || text.len() > 1500 {
            continue;
        }
        for ms in times {
            if lines.len() >= 4096 {
                break;
            }
            lines.push(Line {
                ms,
                text: text.to_string(),
            });
        }
    }
    for line in &mut lines {
        line.ms = line.ms.saturating_add_signed(-offset);
    }
    lines.sort_by_key(|l| l.ms);
    lines
}

pub fn active(lines: &[Line], seconds: f64) -> i32 {
    lines.partition_point(|l| l.ms <= (seconds * 1000.).round() as u64) as i32 - 1
}

pub fn load(track: &Track) -> Result<Vec<Line>> {
    const LIMIT: u64 = 1024 * 1024;
    let mut bytes = vec![];
    let local = track.id.strip_prefix("file:");
    if let Some(file) = local {
        std::fs::File::open(Path::new(file).with_extension("lrc"))
            .context("Place a matching .lrc file beside the song to see lyrics.")?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
    } else {
        ensure!(
            !track.id.starts_with("sample:"),
            "This instrumental has no lyrics."
        );
        ensure!(
            !track.artist.is_empty(),
            "No artist information for this song."
        );
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .user_agent("Metrolist-Rust/0.1 (https://github.com/angrycat67/Metrolist-Rust)")
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        client
            .get("https://lrclib.net/api/search")
            .query(&[
                ("artist_name", track.artist.as_str()),
                ("track_name", track.title.as_str()),
            ])
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|_| anyhow::anyhow!("Could not reach LRCLIB. Try again later."))?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
    }
    ensure!(bytes.len() as u64 <= LIMIT, "Lyrics file exceeds 1 MiB.");
    let lines = if local.is_some() {
        parse(std::str::from_utf8(&bytes)?)
    } else {
        let results: serde_json::Value = serde_json::from_slice(&bytes)?;
        let best = results
            .as_array()
            .context("Unexpected lyrics response.")?
            .iter()
            .filter_map(|v| {
                let duration = v["duration"].as_f64()?;
                let delta = if track.duration == 0 {
                    0.
                } else {
                    (duration - f64::from(track.duration)).abs()
                };
                (delta <= 5.).then_some((delta, v["syncedLyrics"].as_str()?))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        parse(best.map_or("", |(_, s)| s))
    };
    ensure!(!lines.is_empty(), "No timed lyrics found for this version.");
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "opt-in anonymous LRCLIB request"]
    fn live_timing_only() -> Result<()> {
        let track = Track {
            title: "Yellow".into(),
            artist: "Coldplay".into(),
            duration: 267,
            ..Default::default()
        };
        let lines = load(&track)?;
        assert!(lines.len() > 5 && lines.windows(2).all(|w| w[0].ms <= w[1].ms));
        Ok(())
    }
    #[test]
    fn repeated_tags_offsets_and_seeking() {
        let lines = parse(
            "\u{feff}[ar:Band]\n[00:05.25][00:01.2]Refrain\n[00:70]bad\n[00:03.045]Middle\n[offset:100]",
        );
        assert_eq!(
            lines.iter().map(|l| l.ms).collect::<Vec<_>>(),
            [1100, 2945, 5150]
        );
        assert_eq!(active(&lines, 0.), -1);
        assert_eq!(active(&lines, 5.15), 2);
        assert_eq!(active(&lines, 1.1), 0);
        assert_eq!(parse("[offset:-100]\n[00:00]Line")[0].ms, 100);
    }
}
