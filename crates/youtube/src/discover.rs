//! Read-only recommendation pages. Never use a partial feed as an account snapshot.
use crate::{
    Error, Profile, Result, Youtube,
    parse::{self, array, find, text},
};
use metro_core::Track;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub enum Feed {
    Home,
    Explore,
    Charts,
    Releases,
    Browse(String),
    Artists(String),
    Albums(String),
    Radio(String),
}

#[derive(Clone, Debug)]
pub enum Item {
    Song(Track),
    Collection {
        id: String,
        title: String,
        subtitle: String,
        artwork: String,
    },
}

impl Item {
    pub fn song(&self) -> Option<&Track> {
        if let Self::Song(t) = self {
            Some(t)
        } else {
            None
        }
    }
    fn key(&self) -> &str {
        match self {
            Self::Song(t) => &t.id,
            Self::Collection { id, .. } => id,
        }
    }
}

fn item(row: &Value) -> Option<Item> {
    if let Some(id) = row["videoId"].as_str().filter(|s| !s.is_empty()) {
        return Some(Item::Song(Track {
            id: id.into(),
            title: parse::title(row).ok()?.into(),
            artist: text(&row["longBylineText"]).into(),
            album: text(&row["album"]).into(),
            duration: parse::duration(&text(&row["lengthText"])).unwrap_or_default(),
            artwork: parse::artwork(row).into(),
        }));
    }
    let title = parse::title(row).ok()?;
    let nav = &row["navigationEndpoint"]["browseEndpoint"];
    let label = &parse::flex(row, 0)["runs"][0]["navigationEndpoint"]["browseEndpoint"];
    for endpoint in [nav, label] {
        if let Some(id) = endpoint["browseId"].as_str() {
            let kind = if id.starts_with("UC") {
                "Artist"
            } else if id.starts_with("MPRE") || id.starts_with("OLAK") {
                "Album"
            } else if id.starts_with("VL") {
                "Playlist"
            } else {
                continue;
            };
            let mut subtitle = text(&row["subtitle"]);
            if subtitle.is_empty() {
                subtitle = text(parse::flex(row, 1));
            }
            if subtitle.is_empty() {
                subtitle = kind.to_owned();
            }
            return Some(Item::Collection {
                id: id.to_string(),
                title,
                subtitle,
                artwork: parse::artwork(row),
            });
        }
    }
    let mut song = parse::track(row).ok()?;
    if song.artist.is_empty() {
        song.artist = text(&row["subtitle"]).into();
    }
    Some(Item::Song(song))
}

fn collect(root: &Value, feed: &Feed) -> Vec<Item> {
    // Traverse rendered content only. Menu endpoints and side panels can refer
    // to completely different tracks from the visible playlist.
    fn visit(v: &Value, feed: &Feed, seen: &mut HashSet<String>, out: &mut Vec<Item>) {
        if out.len() >= 240 {
            return;
        }
        match v {
            Value::Array(rows) => {
                for row in rows {
                    visit(row, feed, seen, out);
                }
            }
            Value::Object(obj) => {
                for (key, val) in obj {
                    match key.as_str() {
                        "musicTwoRowItemRenderer"
                        | "musicResponsiveListItemRenderer"
                        | "playlistPanelVideoRenderer" => {
                            if let Some(candidate) = item(val) {
                                let keep = match feed {
                                    Feed::Artists(_) => {
                                        matches!(&candidate,Item::Collection{id,..} if id.starts_with("UC"))
                                    }
                                    Feed::Albums(_) => {
                                        matches!(&candidate,Item::Collection{id,..} if id.starts_with("MPRE")||id.starts_with("OLAK"))
                                    }
                                    Feed::Radio(seed) => {
                                        candidate.song().is_some() && candidate.key() != seed
                                    }
                                    _ => true,
                                };
                                if keep && seen.insert(candidate.key().to_owned()) {
                                    out.push(candidate);
                                }
                            }
                        }
                        "menu" | "navigationEndpoint" | "overlay" | "header" | "background"
                        | "trackingParams" => (),
                        _ => visit(val, feed, seen, out),
                    }
                }
            }
            _ => (),
        }
    }
    let mut items = vec![];
    visit(root, feed, &mut HashSet::new(), &mut items);
    items
}

impl Youtube {
    pub fn discover(&self, feed: &Feed) -> Result<Vec<Item>> {
        let (path, body) = match feed {
            Feed::Artists(q) | Feed::Albums(q) => {
                let kind = if matches!(feed, Feed::Artists(_)) {
                    "Ig"
                } else {
                    "IY"
                };
                (
                    "search",
                    json!({"query":q,"params":format!("EgWKAQ{kind}AWoMEA4QChADEAQQCRAF")}),
                )
            }
            Feed::Radio(id) => (
                "next",
                json!({"videoId":id,"playlistId":format!("RDAMVM{id}"),"isAudioOnly":true,"enablePersistentPlaylistPanel":true}),
            ),
            _ => {
                let id = match feed {
                    Feed::Home => "FEmusic_home",
                    Feed::Explore => "FEmusic_explore",
                    Feed::Charts => "FEmusic_charts",
                    Feed::Releases => "FEmusic_new_releases_albums",
                    Feed::Browse(id) => id,
                    _ => unreachable!(),
                };
                ("browse", json!({"browseId":id}))
            }
        };
        let data = self.post(path, Profile::Music, body)?;
        let root = if matches!(feed, Feed::Radio(_)) {
            find(&data, "playlistPanelRenderer").unwrap_or(&data["contents"])
        } else {
            &data["contents"]
        };
        if root.is_null() {
            return Err(Error::Incomplete);
        }
        let mut result = collect(root, feed);
        if let Feed::Browse(id) = feed
            && id.starts_with("MPRE")
        {
            let artist = find(&data, "musicResponsiveHeaderRenderer")
                .map(|v| text(&v["straplineTextOne"]))
                .unwrap_or_default();
            for entry in &mut result {
                if let Item::Song(t) = entry
                    && t.artist.is_empty()
                {
                    t.artist = artist.as_str().into();
                }
            }
        }
        Ok(result)
    }

    pub fn suggestions(&self, query: &str) -> Result<Vec<String>> {
        let data = self.post(
            "music/get_search_suggestions",
            Profile::Music,
            json!({"input":query}),
        )?;
        let mut result = vec![];
        for block in array(&data["contents"]) {
            for row in array(&block["searchSuggestionsSectionRenderer"]["contents"]) {
                let label = text(&row["searchSuggestionRenderer"]["suggestion"]);
                if !label.is_empty() && !result.contains(&label) {
                    result.push(label);
                }
                if result.len() >= 6 {
                    return Ok(result);
                }
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_home_preserves_navigation_and_filtering() {
        let data = json!({"contents":[
            {"musicTwoRowItemRenderer":{"title":"Artist","navigationEndpoint":{"browseEndpoint":{"browseId":"UCartist"}}}},
            {"musicTwoRowItemRenderer":{"title":"LP","navigationEndpoint":{"browseEndpoint":{"browseId":"MPRE123"}}}},
            {"musicResponsiveListItemRenderer":{"title":"Single","playlistItemData":{"videoId":"video"}}},
            {"musicResponsiveListItemRenderer":{"title":"Other shelf","playlistItemData":{"videoId":"video"}}}
        ]});
        let items = collect(&data, &Feed::Home);
        assert_eq!(items.len(), 3);
        assert_eq!(items[2].song().unwrap().title, "Single");
        assert_eq!(
            collect(&data, &Feed::Albums("LP".into()))[0].key(),
            "MPRE123"
        );
        assert_eq!(
            collect(&data, &Feed::Artists("x".into()))[0].key(),
            "UCartist"
        );
    }

    #[test]
    fn radio_skips_seed_and_menu_rows() {
        let data = json!({"contents":[
            {"playlistPanelVideoRenderer":{"videoId":"seed","title":"Start"}},
            {"playlistPanelVideoRenderer":{"videoId":"next","title":"Next","lengthText":"3:09"}},
            {"menu":{"playlistPanelVideoRenderer":{"videoId":"other","title":"No"}}}
        ]});
        let items = collect(&data, &Feed::Radio("seed".into()));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].song().unwrap().duration, 189);
    }
}
