//! Reduced InnerTube response shapes shared by search, saved music and playlists.
//! Fail closed on unrecognized pages so a partial scan cannot erase the last
//! complete snapshot, even if YouTube returned HTTP 200.
use crate::{Error, Result};
use metro_core::{Playlist, Track};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};

pub(crate) fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(crate) fn find<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(obj) => obj
            .get(key)
            .or_else(|| obj.values().find_map(|v| find(v, key))),
        Value::Array(items) => items.iter().find_map(|v| find(v, key)),
        _ => None,
    }
}

pub(crate) fn text(v: &Value) -> String {
    if let Some(s) = v.as_str().or_else(|| v["simpleText"].as_str()) {
        return s.trim().to_owned();
    }
    array(&v["runs"])
        .iter()
        .filter_map(|r| r["text"].as_str())
        .collect::<String>()
        .trim()
        .to_owned()
}

fn nonempty(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty())
}

pub(crate) fn duration(s: &str) -> Option<u32> {
    let mut parts = s.trim().split(':');
    let mut seconds = parts.next()?.parse::<u32>().ok()?;
    let mut count = 0;
    for part in parts {
        let number = part.parse::<u32>().ok()?;
        if number >= 60 || count >= 2 {
            return None;
        }
        count += 1;
        seconds = seconds.checked_mul(60)?.checked_add(number)?;
    }
    (count > 0).then_some(seconds)
}

pub(crate) fn flex(row: &Value, index: usize) -> &Value {
    &row["flexColumns"][index]["musicResponsiveListItemFlexColumnRenderer"]["text"]
}

pub(crate) fn title(row: &Value) -> Result<String> {
    [flex(row, 0), &row["title"], &row["secondTitle"]]
        .into_iter()
        .map(text)
        .find(|title| !title.is_empty())
        .ok_or(Error::Incomplete)
}

pub(crate) fn artwork(row: &Value) -> String {
    let Some(images) = find(&row["thumbnail"], "thumbnails")
        .or_else(|| find(&row["thumbnailRenderer"], "thumbnails"))
    else {
        return String::new();
    };
    let candidates = array(images);
    let url = candidates
        .iter()
        .find(|img| img["width"].as_u64().unwrap_or_default() >= 160)
        .or_else(|| candidates.last())
        .and_then(|img| img["url"].as_str())
        .unwrap_or_default();
    if reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some_and(|name| {
                [".googleusercontent.com", ".ytimg.com", ".ggpht.com"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
            })
    }) {
        url.to_owned()
    } else {
        String::new()
    }
}

pub(crate) fn watch_endpoints(row: &Value) -> impl Iterator<Item = &Value> {
    [
        &row["navigationEndpoint"]["watchEndpoint"],
        &row["onTap"]["watchEndpoint"],
        &row["playNavigationEndpoint"]["watchEndpoint"],
        &row["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]
            ["playNavigationEndpoint"]["watchEndpoint"],
        &flex(row, 0)["runs"][0]["navigationEndpoint"]["watchEndpoint"],
    ]
    .into_iter()
}

fn removals(row: &Value) -> impl Iterator<Item = (&Value, &Value)> {
    array(&row["menu"]["menuRenderer"]["items"])
        .iter()
        .flat_map(|item| {
            let endpoint =
                &item["menuServiceItemRenderer"]["serviceEndpoint"]["playlistEditEndpoint"];
            array(&endpoint["actions"])
                .iter()
                .filter(|action| action["action"] == "ACTION_REMOVE_VIDEO")
                .map(move |action| (endpoint, action))
        })
}

pub(crate) fn track(row: &Value) -> Result<Track> {
    let id = nonempty(&row["playlistItemData"]["videoId"])
        .or_else(|| watch_endpoints(row).find_map(|watch| nonempty(&watch["videoId"])))
        .or_else(|| nonempty(&find(&row["overlay"], "watchEndpoint")?["videoId"]))
        .or_else(|| nonempty(&find(flex(row, 0), "watchEndpoint")?["videoId"]))
        .or_else(|| removals(row).find_map(|(_, action)| nonempty(&action["removedVideoId"])))
        .ok_or(Error::Incomplete)?;
    let mut artists = Vec::new();
    let mut album = String::new();
    let mut length = duration(&text(
        &row["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"],
    ));
    let metadata = array(&row["flexColumns"])
        .iter()
        .skip(1)
        .map(|v| &v["musicResponsiveListItemFlexColumnRenderer"]["text"])
        .chain([&row["subtitle"]]);
    for run in metadata.flat_map(|v| array(&v["runs"])) {
        let path = &run["navigationEndpoint"]["browseEndpoint"];
        let browse = path["browseId"].as_str().unwrap_or_default();
        let s = text(&run["text"]);
        if s.is_empty() {
            continue;
        }
        if browse.starts_with("UC") || browse.starts_with("FEmusic_library_privately_owned_artist")
        {
            artists.push(s);
        } else if browse.starts_with("MPRE") || browse.starts_with("FEmusic_release_detail") {
            album = s;
        } else if length.is_none() {
            length = duration(&s);
        }
    }
    if artists.is_empty() {
        let labels = text(flex(row, 1));
        if let Some(first) = labels
            .split(['•', '·'])
            .map(str::trim)
            .find(|s| !s.is_empty() && duration(s).is_none())
        {
            artists.push(first.to_owned());
        }
    }
    if album.is_empty() {
        album = text(flex(row, 2));
    }
    Ok(Track {
        id: id.into(),
        title: title(row)?.into(),
        artist: artists.join(", ").into(),
        album: album.into(),
        duration: length.unwrap_or_default(),
        artwork: artwork(row).into(),
    })
}

/// A menu can contain edits for other playlists. Never use one of those IDs
/// to remove a copy, or silently choose between conflicting occurrence IDs.
pub(crate) fn occurrence<'a>(
    row: &'a Value,
    playlist: &str,
    video: &str,
) -> Result<Option<&'a str>> {
    let matches = |endpoint: &Value| {
        nonempty(&endpoint["playlistId"])
            .is_none_or(|id| id.strip_prefix("VL").unwrap_or(id) == playlist)
    };
    let watches = watch_endpoints(row)
        .filter(|watch| matches(watch) && nonempty(&watch["videoId"]).is_none_or(|v| v == video))
        .map(|watch| &watch["playlistSetVideoId"]);
    let actions = removals(row)
        .filter(|(endpoint, action)| {
            matches(endpoint) && nonempty(&action["removedVideoId"]).is_none_or(|v| v == video)
        })
        .map(|(_, action)| &action["setVideoId"]);
    let mut candidates = [
        &row["playlistItemData"]["playlistSetVideoId"],
        &row["playlistSetVideoId"],
    ]
    .into_iter()
    .chain(watches)
    .chain(actions)
    .filter_map(nonempty);
    let id = candidates.next();
    if candidates.any(|candidate| Some(candidate) != id) {
        return Err(Error::Incomplete);
    }
    Ok(id)
}

pub(crate) fn playlist(row: &Value) -> Result<Option<Playlist>> {
    let browse = nonempty(&row["navigationEndpoint"]["browseEndpoint"]["browseId"])
        .or_else(|| nonempty(&row["onTap"]["browseEndpoint"]["browseId"]))
        .or_else(|| nonempty(&row["playNavigationEndpoint"]["browseEndpoint"]["browseId"]))
        .or_else(|| nonempty(&row["playNavigationEndpoint"]["watchPlaylistEndpoint"]["playlistId"]))
        .or_else(|| nonempty(&find(flex(row, 0), "browseEndpoint")?["browseId"]))
        .or_else(|| nonempty(&find(&row["title"], "browseEndpoint")?["browseId"]));
    let Some(browse) = browse else {
        if [
            "createPlaylistEndpoint",
            "createPlaylistServiceEndpoint",
            "createPlaylistDialogRenderer",
            "musicCreatePlaylistDialogRenderer",
        ]
        .iter()
        .any(|key| find(row, key).is_some())
        {
            return Ok(None);
        }
        return Err(Error::Incomplete);
    };
    let id = browse.strip_prefix("VL").unwrap_or(browse);
    if matches!(id, "LM" | "SE" | "RDPN" | "FEmusic_library_create_playlist")
        || id.starts_with("LM:")
        || id.starts_with("MPRE")
    {
        return Ok(None);
    }
    if id.is_empty() {
        return Err(Error::Incomplete);
    }
    Ok(Some(Playlist {
        id: id.to_owned(),
        title: title(row)?,
        ..Playlist::default()
    }))
}

pub(crate) fn playlist_title(root: &Value) -> Option<String> {
    ["musicResponsiveHeaderRenderer", "musicDetailHeaderRenderer"]
        .iter()
        .filter_map(|key| find(root, key))
        .map(|header| text(&header["title"]))
        .find(|title| !title.is_empty())
}

pub(crate) fn editable_id(id: &str) -> bool {
    !matches!(id, "" | "LM" | "SE" | "liked" | "downloaded")
        && !["VL", "MPRE", "OLAK", "RD", "FE", "MPSP", "LP", "LM:"]
            .iter()
            .any(|prefix| id.starts_with(prefix))
}

pub(crate) fn editable(root: &Value) -> bool {
    match root {
        Value::Object(obj) => {
            obj.contains_key("musicEditablePlaylistDetailHeaderRenderer")
                || obj.contains_key("editPlaylistEndpoint")
                || matches!(
                    obj.get("action").and_then(Value::as_str),
                    Some("ACTION_REMOVE_VIDEO" | "ACTION_MOVE_VIDEO_BEFORE")
                )
                || obj.values().any(editable)
        }
        Value::Array(a) => a.iter().any(editable),
        _ => false,
    }
}

/// Each independent browse has its own visitor context, even when several
/// playlists are fetched concurrently from the same sign-in.
#[derive(Default)]
pub(crate) struct Pager {
    playlist: bool,
    visitor: Option<String>,
    pending: VecDeque<String>,
    seen: HashSet<String>,
}

impl Pager {
    pub(crate) fn new(playlist: bool) -> Self {
        Self {
            playlist,
            ..Self::default()
        }
    }

    pub(crate) fn is_first(&self) -> bool {
        self.seen.is_empty()
    }

    pub(crate) fn visitor(&self) -> Option<&str> {
        self.visitor.as_deref()
    }

    pub(crate) fn read<'a>(&mut self, root: &'a Value) -> Result<Vec<&'a Value>> {
        if array(&root["alerts"]).iter().any(|alert| {
            alert["alertRenderer"]["type"] == "ERROR"
                || alert["alertWithButtonRenderer"]["type"] == "ERROR"
        }) {
            return Err(Error::Incomplete);
        }
        if self.is_first() {
            if !root["contents"].is_object() {
                return Err(Error::Incomplete);
            }
            if self.playlist {
                self.visitor = nonempty(&root["responseContext"]["visitorData"]).map(str::to_owned);
            }
        } else if !root["continuationContents"].is_object()
            && ![
                "onResponseReceivedActions",
                "onResponseReceivedCommands",
                "onResponseReceivedEndpoints",
            ]
            .iter()
            .any(|key| root[*key].is_array())
        {
            return Err(Error::Incomplete);
        }
        let page = Page::read(root, self.playlist)?;
        // A library has one cursor. Playlists can have multiple track shelves.
        if !self.playlist && page.next.len() > 1 {
            return Err(Error::Incomplete);
        }
        for token in page.next {
            if self.seen.contains(&token) {
                return Err(Error::Incomplete);
            }
            if !self.pending.contains(&token) {
                self.pending.push_back(token);
                if self.seen.len() + self.pending.len() > 10_000 {
                    return Err(Error::Incomplete);
                }
            }
        }
        Ok(page.rows)
    }

    pub(crate) fn next_token(&mut self) -> Option<String> {
        let token = self.pending.pop_front()?;
        self.seen.insert(token.clone());
        Some(token)
    }
}

#[derive(Default)]
pub(crate) struct Page<'a> {
    pub rows: Vec<&'a Value>,
    pub next: Vec<String>,
    recognized: bool,
    tracks_only: bool,
}

impl<'a> Page<'a> {
    pub(crate) fn read(root: &'a Value, playlist: bool) -> Result<Self> {
        let tracks_only = playlist
            && (find(&root["contents"], "musicPlaylistShelfRenderer").is_some()
                || find(
                    &root["continuationContents"],
                    "musicPlaylistShelfContinuation",
                )
                .is_some()
                || find(&root["continuationContents"], "musicPlaylistShelfRenderer").is_some());
        let mut page = Self {
            tracks_only,
            ..Self::default()
        };
        page.visit(root)?;
        if !page.recognized {
            return Err(Error::Incomplete);
        }
        Ok(page)
    }

    fn continuation(&mut self, v: &Value) -> Result<()> {
        if !self.collect_tokens(v)? {
            return Err(Error::Incomplete);
        }
        Ok(())
    }

    // Only descend into declared continuation controls. Track actions, menus
    // and section headers carry unrelated endpoint tokens.
    fn collect_tokens(&mut self, value: &Value) -> Result<bool> {
        let mut found = false;
        if let Some(object) = value.as_object() {
            for (key, child) in object {
                let token = match key.as_str() {
                    "nextContinuationData" => &child["continuation"],
                    "continuationCommand" => &child["token"],
                    _ => {
                        found |= self.collect_tokens(child)?;
                        continue;
                    }
                };
                let token = nonempty(token).ok_or(Error::Incomplete)?.trim();
                if !self.next.iter().any(|s| s == token) {
                    self.next.push(token.to_owned());
                }
                found = true;
            }
        }
        for child in array(value) {
            found |= self.collect_tokens(child)?;
        }
        Ok(found)
    }

    fn continuations(&mut self, value: &Value) -> Result<()> {
        if let Some(tokens) = value.get("continuations") {
            for token in tokens.as_array().ok_or(Error::Incomplete)? {
                if token.get("reloadContinuationData").is_none() {
                    self.continuation(token)?;
                }
            }
        }
        if let Some(renderer) = value.get("continuationItemRenderer") {
            self.continuation(renderer)?;
        }
        Ok(())
    }

    fn shelf(&mut self, shelf: &'a Value) -> Result<()> {
        let items = shelf
            .get("contents")
            .or_else(|| shelf.get("items"))
            .or_else(|| shelf.get("continuationItems"))
            .ok_or(Error::Incomplete)?;
        let items = items.as_array().ok_or(Error::Incomplete)?;
        self.recognized |= items.is_empty();
        for item in items {
            if let Some(row) = item
                .get("musicResponsiveListItemRenderer")
                .or_else(|| item.get("musicTwoRowItemRenderer"))
                .or_else(|| item.get("musicMultiRowListItemRenderer"))
            {
                self.recognized = true;
                self.rows.push(row);
            } else if let Some(next) = item.get("continuationItemRenderer") {
                self.continuation(next)?;
                self.recognized = true;
            } else if item.get("nextContinuationData").is_some() {
                self.continuation(item)?;
                self.recognized = true;
            } else if item.get("musicPlaylistShelfRenderer").is_some()
                || item.get("musicShelfRenderer").is_some()
                || item.get("gridRenderer").is_some()
                || item.get("itemSectionRenderer").is_some()
            {
                self.visit(item)?;
            } else if item["musicNewPlaylistButtonRenderer"].is_object()
                || item["musicEmptyStateRenderer"].is_object()
            {
                self.recognized = true;
            } else if item.get("musicNavigationButtonRenderer").is_none()
                && item.get("musicShelfDividerRenderer").is_none()
                && item.get("musicCarouselShelfRenderer").is_none()
                && item.get("musicCardShelfRenderer").is_none()
            {
                return Err(Error::Incomplete);
            }
        }
        self.continuations(shelf)
    }

    fn visit(&mut self, v: &'a Value) -> Result<()> {
        if let Some(items) = v.as_array() {
            for item in items {
                self.visit(item)?;
            }
        }
        if let Some(obj) = v.as_object() {
            for (key, child) in obj {
                match key.as_str() {
                    "musicPlaylistShelfRenderer"
                    | "musicPlaylistShelfContinuation"
                    | "appendContinuationItemsAction"
                    | "reloadContinuationItemsCommand"
                    | "appendContinuationItemsCommand" => self.shelf(child)?,
                    "musicShelfRenderer"
                    | "musicShelfContinuation"
                    | "gridRenderer"
                    | "gridContinuation" => {
                        // Reloadable suggestion shelves are not playlist tracks.
                        // A dedicated playlist shelf can itself carry a reload
                        // marker, so it must never be filtered in that case.
                        if !self.tracks_only
                            && !array(&child["continuations"])
                                .iter()
                                .any(|token| token.get("reloadContinuationData").is_some())
                        {
                            self.shelf(child)?;
                        }
                    }
                    "sectionListRenderer" | "sectionListContinuation" | "itemSectionRenderer" => {
                        if !self.tracks_only {
                            self.continuations(child)?;
                        }
                        let contents = child["contents"].as_array().ok_or(Error::Incomplete)?;
                        for item in contents {
                            if !item.is_object() {
                                return Err(Error::Incomplete);
                            }
                            self.visit(item)?;
                        }
                    }
                    "continuationItemRenderer" if !self.tracks_only => self.continuation(child)?,
                    "musicResponsiveListItemRenderer"
                    | "musicTwoRowItemRenderer"
                    | "musicMultiRowListItemRenderer"
                        if !self.tracks_only =>
                    {
                        self.recognized = true;
                        self.rows.push(child);
                    }
                    "musicEmptyStateRenderer" if !self.tracks_only && child.is_object() => {
                        self.recognized = true
                    }
                    "singleColumnBrowseResultsRenderer" | "twoColumnBrowseResultsRenderer" => {
                        // Visit the primary tab before secondary contents even
                        // when JSON map order differs. Other tabs are filters.
                        self.visit(&child["tabs"][0])?;
                        self.visit(&child["secondaryContents"])?;
                    }
                    "contents"
                    | "continuationContents"
                    | "onResponseReceivedActions"
                    | "onResponseReceivedEndpoints"
                    | "onResponseReceivedCommands"
                    | "tabbedSearchResultsRenderer"
                    | "tabs"
                    | "tabRenderer"
                    | "content"
                    | "secondaryContents" => self.visit(child)?,
                    _ => {} // Menus, filters, carousels and recommendations are not library content.
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutation;
    use metro_core::{Edit, Entry};
    use serde_json::json;

    #[test]
    fn duplicate_songs_across_pages_keep_their_own_removal_identifier() {
        let song = |set: &str| {
            json!({"musicResponsiveListItemRenderer":{
                "playlistItemData":{"videoId":"song","playlistSetVideoId":set},
                "flexColumns":[
                    {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":"Night Drive"}]}}},
                    {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[
                        {"text":"Band","navigationEndpoint":{"browseEndpoint":{"browseId":"UCartist"}}},
                        {"text":" • "},{"text":"City","navigationEndpoint":{"browseEndpoint":{"browseId":"MPREalbum"}}}
                    ]}}}
                ],
                "fixedColumns":[{"musicResponsiveListItemFixedColumnRenderer":{"text":{"simpleText":"3:09"}}}],
                "menu":{"continuationCommand":{"token":"do-not-use"}}
            }})
        };
        let first = json!({"contents":{"twoColumnBrowseResultsRenderer":{"secondaryContents":{
            "sectionListRenderer":{"contents":[
                {"musicPlaylistShelfRenderer":{"contents":[song("a")],
                    "continuations":[{"nextContinuationData":{"continuation":"next"}}]}},
                {"musicShelfRenderer":{"contents":[song("suggestion")]}}
            ]}
        }}}});
        let second = json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
            "continuationItems":[song("b"), {"continuationItemRenderer":{
                "continuationEndpoint":{"continuationCommand":{"token":"last"}}
            }}]
        }}]});
        let page1 = Page::read(&first, true).unwrap();
        let page2 = Page::read(&second, true).unwrap();
        assert_eq!(page1.rows.len(), 1);
        assert_eq!(page1.next, ["next"]);
        assert_eq!(page2.next, ["last"]);
        assert_eq!(
            occurrence(page1.rows[0], "PLtest", "song").unwrap(),
            Some("a")
        );
        let row = page2.rows[0];
        let track = track(row).unwrap();
        assert_eq!(track.artist, "Band");
        assert_eq!(track.album, "City");
        assert_eq!(track.duration, 189);
        let (_, body) = mutation(&Edit::Remove {
            playlist: "PLtest".into(),
            entry: Entry {
                id: occurrence(row, "PLtest", "song").unwrap().unwrap().into(),
                track,
            },
        })
        .unwrap();
        assert_eq!(body["actions"][0]["setVideoId"], "b");
        assert_eq!(body["actions"][0]["removedVideoId"], "song");
    }

    #[test]
    fn playlist_paging_retains_each_track_shelf_and_its_visitor() {
        let shelf = |id: &str| {
            json!({"musicPlaylistShelfRenderer": {
                "contents": [{"musicTwoRowItemRenderer":{"title":id,"playNavigationEndpoint":{
                    "watchEndpoint":{"videoId":id,"playlistSetVideoId":id}
                }}}],
                "continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":id}}}
            }})
        };
        let initial = json!({
            "responseContext":{"visitorData":"visitor-A"},
            "contents":{"twoColumnBrowseResultsRenderer":{
                "tabs":[
                    {"tabRenderer":{"content":{"sectionListRenderer":{"contents":[shelf("first")]}}}},
                    {"tabRenderer":{"selected":true,"content":{"sectionListRenderer":{"contents":[shelf("other-tab")]}}}}
                ],
                "secondaryContents":{"sectionListRenderer":{"contents":[
                    shelf("second"),
                    {"musicShelfRenderer":{"contents":[{"musicTwoRowItemRenderer":{"title":"suggestion"}}]}}
                ]}}
            }}
        });
        let mut pager = Pager::new(true);
        let rows = pager.read(&initial).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(track(rows[0]).unwrap().id, "first");
        assert_eq!(track(rows[1]).unwrap().id, "second");
        assert_eq!(pager.next_token().as_deref(), Some("first"));
        let more = json!({
            "responseContext":{"visitorData":"visitor-B"},
            "continuationContents":{
                "musicPlaylistShelfContinuation":{
                    "contents":[{"musicMultiRowListItemRenderer":{
                        "title":"Encore", "onTap":{"watchEndpoint":{"videoId":"encore","playlistSetVideoId":"copy"}}
                    }}],
                    "continuations":[
                        {"reloadContinuationData":{"continuation":"ignore"}},
                        {"nextContinuationData":{"continuation":" second "}}
                    ]
                },
                "musicShelfContinuation":{"contents":[{"musicTwoRowItemRenderer":{"title":"suggestion"}}]}
            }
        });
        let rows = pager.read(&more).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(occurrence(rows[0], "PL", "encore").unwrap(), Some("copy"));
        assert_eq!(pager.visitor(), Some("visitor-A"));
        assert_eq!(pager.next_token().as_deref(), Some("second"));
        assert!(pager.next_token().is_none());
        assert!(matches!(pager.read(&more), Err(Error::Incomplete)));
    }

    #[test]
    fn nested_commands_and_empty_intermediate_pages_keep_the_library_cursor() {
        let mut pager = Pager::new(false);
        let first = json!({"contents":{"gridRenderer":{"items":[],
            "continuations":[{"nextContinuationData":{"continuation":"1"}}]
        }}});
        assert!(pager.read(&first).unwrap().is_empty());
        for page in 1..=100 {
            assert_eq!(pager.next_token(), Some(page.to_string()));
            let response = json!({"onResponseReceivedCommands":[{"appendContinuationItemsCommand":{
                "continuationItems":[{"gridRenderer":{"items":[
                    {"musicTwoRowItemRenderer":{"title":"Saved","navigationEndpoint":{"browseEndpoint":{"browseId":format!("VLPL{page}")}}}},
                    {"continuationItemRenderer":{"button":{"command":{"continuationCommand":{"token":(page+1).to_string()}}}}}
                ]}}]
            }}]});
            let rows = pager.read(&response).unwrap();
            assert_eq!(playlist(rows[0]).unwrap().unwrap().id, format!("PL{page}"));
        }
        assert_eq!(pager.next_token().as_deref(), Some("101"));
        let last = json!({"continuationContents":{"gridContinuation":{"items":[]}}});
        assert!(pager.read(&last).unwrap().is_empty());
        assert!(pager.next_token().is_none());
    }

    #[test]
    fn partial_or_ambiguous_library_results_never_reconcile_removals() {
        for response in [
            json!({"contents":{"musicShelfRenderer":{"contents":[]}},"alerts":[{"alertRenderer":{"type":"ERROR"}}]}),
            json!({"contents":{"gridRenderer":{"items":[{"musicMessageRenderer":{}}]}}}),
            json!({"contents":{"musicShelfRenderer":{"contents":[],"continuationItemRenderer":{}}}}),
            json!({"contents":{"musicShelfRenderer":{"contents":[],
                "continuations":[{"nextContinuationData":{"continuation":"one"}},{"nextContinuationData":{"continuation":"two"}}]
            }}}),
        ] {
            assert!(matches!(
                Pager::new(false).read(&response),
                Err(Error::Incomplete)
            ));
        }
    }

    #[test]
    fn removal_ids_must_belong_to_the_current_playlist_and_video() {
        let removal = |list: &str, track: &str, copy: &str| {
            json!({"menuServiceItemRenderer":{
                "serviceEndpoint":{"playlistEditEndpoint":{"playlistId":list, "actions":[
                    {"action":"ACTION_REMOVE_VIDEO", "removedVideoId":track, "setVideoId":copy}
                ]}}
            }})
        };
        let mut row = json!({"menu":{"menuRenderer":{"items":[
            removal("PLother", "song", "wrong-list"),
            removal("PLtest", "other", "wrong-track"),
            removal("VLPLtest", "song", "right")
        ]}}});
        assert_eq!(occurrence(&row, "PLtest", "song").unwrap(), Some("right"));
        row["playlistItemData"] = json!({"playlistSetVideoId":"ambiguous"});
        assert!(matches!(
            occurrence(&row, "PLtest", "song"),
            Err(Error::Incomplete)
        ));
    }

    #[test]
    fn incomplete_page_is_never_an_empty_library() {
        for response in [
            json!({}),
            json!({"continuationContents":{"gridContinuation":{"items":[{"unexpected":{}}]}}}),
            json!({"contents":{"musicShelfRenderer":{"contents":[{"continuationItemRenderer":{}}]}}}),
            json!({"contents":{"gridRenderer":{"items":[],"continuations":[{}]}}}),
        ] {
            assert!(matches!(
                Page::read(&response, false),
                Err(Error::Incomplete)
            ));
        }
        let empty = json!({"contents":{"sectionListRenderer":{"contents":[{"musicShelfRenderer":{"contents":[]}}]}}});
        assert!(Page::read(&empty, false).unwrap().rows.is_empty());
    }

    #[test]
    fn saved_playlist_grid_can_continue_without_creating_a_likes_copy() {
        let response = json!({"continuationContents":{"gridContinuation":{"items":[
            {"musicTwoRowItemRenderer":{"navigationEndpoint":{"browseEndpoint":{"browseId":"VLLM"}}}},
            {"musicTwoRowItemRenderer":{"navigationEndpoint":{"browseEndpoint":{"browseId":"VLPL123"}},"title":{"simpleText":"Saved"}}}
        ]}}});
        let page = Page::read(&response, false).unwrap();
        assert_eq!(playlist(page.rows[0]).unwrap(), None);
        let list = playlist(page.rows[1]).unwrap().unwrap();
        assert_eq!(list.id, "PL123");
        assert_eq!(list.title, "Saved");
    }
}
