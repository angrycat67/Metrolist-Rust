//! Blocking YouTube Music client. Call from a worker thread.

mod auth;
mod discover;
pub use discover::{Feed, Item};
mod parse;
mod player;
pub use player::AudioFormat;

use auth::Session;
use metro_core::{Account, Edit, Entry, Library, Playlist, Track};
use once_cell::sync::OnceCell;
use player::Profile;
use reqwest::{
    blocking::Client,
    header::{ORIGIN, REFERER, USER_AGENT},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fmt,
    io::Read,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const MUSIC_ORIGIN: &str = "https://music.youtube.com";
const MAX_PAGE_SIZE: u64 = 32 * 1024 * 1024;
const SONGS_FILTER: &str = "EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D";

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Cancelled,
    Unauthorized,
    Rejected(String),
    Incomplete,
    Network,
    Unavailable,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "YouTube Music request cancelled.",
            Self::Unauthorized => "Sign in to YouTube Music again.",
            Self::Rejected(message) => message,
            Self::Incomplete => "YouTube Music returned an incomplete response. Try refreshing.",
            Self::Network => "Could not reach YouTube Music. Check your connection.",
            Self::Unavailable => "YouTube Music has no supported direct stream for this song.",
        })
    }
}

impl std::error::Error for Error {}

/// Each instance belongs to one immutable login. Clones share the HTTP pool
/// and verified identity. Construct a new instance when changing accounts.
#[derive(Clone)]
pub struct Youtube {
    client: Arc<OnceCell<Client>>,
    session: Option<Arc<Session>>,
    visitor: Arc<OnceLock<String>>,
    verified: Arc<OnceLock<Account>>,
    cancelled: Arc<AtomicBool>,
    locale: Option<String>,
}

impl Youtube {
    pub fn new(cookie: Option<String>) -> Result<Self> {
        let session = cookie.map(Session::parse).transpose()?.map(Arc::new);
        Ok(Self {
            client: Arc::default(),
            session,
            visitor: Arc::default(),
            verified: Arc::default(),
            cancelled: Arc::default(),
            locale: sys_locale::get_locale(),
        })
    }

    // Local playback needs no HTTP runtime. All request scopes for this
    // account share the first successful initialization on a worker thread.
    fn client(&self) -> Result<&Client> {
        self.active()?;
        self.client.get_or_try_init(|| {
            Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_secs(6))
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|_| Error::Network)
        })
    }

    /// Stop this session and all its clones from issuing further requests.
    /// A request already on the wire may finish, so retain uncertain edits.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// A transient request may be cancelled independently of library sync.
    /// The parent still owns the verified identity and HTTP connection pool.
    pub fn request_scope(&self) -> Self {
        let mut scope = self.clone();
        scope.cancelled = Arc::new(AtomicBool::new(self.cancelled.load(Ordering::Acquire)));
        scope
    }

    fn active(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn post(&self, path: &str, profile: Profile, body: Value) -> Result<Value> {
        self.post_with_visitor(path, profile, body, None)
    }

    fn post_with_visitor(
        &self,
        path: &str,
        profile: Profile,
        mut body: Value,
        page_visitor: Option<&str>,
    ) -> Result<Value> {
        self.active()?;
        let (client_id, version, mut client) = profile.context();
        client["clientVersion"] = json!(version);
        if let Some(locale) = &self.locale {
            let mut parts = locale.split(['-', '_']);
            if let Some(language) = parts.next().filter(|s| s.len() >= 2) {
                client["hl"] = json!(language);
            }
            if let Some(country) =
                parts.find(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
            {
                client["gl"] = json!(country.to_ascii_uppercase());
            }
        }
        let mut context = json!({"client":client, "request":{"useSsl":true}});
        let origin = profile.origin();
        let mut request = self
            .client()?
            .post(format!("{origin}/youtubei/v1/{path}?prettyPrint=false"))
            .header(ORIGIN, origin)
            .header("X-Origin", origin)
            .header(REFERER, format!("{origin}/"))
            .header(USER_AGENT, profile.user_agent())
            .header("X-Goog-Api-Format-Version", "1")
            .header("X-YouTube-Client-Name", client_id)
            .header("X-YouTube-Client-Version", version);
        let signed = matches!(profile, Profile::Music) && self.session.is_some();
        if let (Profile::Music, Some(session)) = (profile, &self.session) {
            request = session.sign(request, &mut context, page_visitor)?;
        } else if let Some(visitor) = self.visitor.get().map(String::as_str).or_else(|| {
            if origin == MUSIC_ORIGIN {
                self.session.as_ref()?.visitor()
            } else {
                None
            }
        }) {
            context["client"]["visitorData"] = json!(visitor);
            request = request.header("X-Goog-Visitor-Id", auth::sensitive(visitor)?);
        }
        body["context"] = context;
        self.active()?;
        let response = request.json(&body).send().map_err(|_| Error::Network)?;
        self.active()?;
        let write = path == "browse/edit_playlist"
            || path.starts_with("playlist/")
            || path.starts_with("like/");
        match response.status().as_u16() {
            200..=299 => {}
            401 if signed => return Err(Error::Unauthorized),
            403 if path == "account/account_menu" => return Err(Error::Unauthorized),
            403 if signed && path == "browse" => {
                // One forbidden playlist does not establish an expired session.
                self.account()?;
                return Err(Error::Incomplete);
            }
            408 | 429 | 500..=599 => return Err(Error::Network),
            400..=499 if write => {
                return Err(Error::Rejected(
                    "YouTube Music rejected the edit. Verify your access and try again.".into(),
                ));
            }
            _ => return Err(Error::Incomplete),
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_PAGE_SIZE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Network)?;
        if bytes.len() as u64 > MAX_PAGE_SIZE {
            return Err(Error::Incomplete);
        }
        let result: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Incomplete)?;
        if signed && auth::logged_out(&result) {
            return Err(Error::Unauthorized);
        }
        if !result.is_object() || result.get("error").is_some() {
            return Err(Error::Incomplete);
        }
        if !signed
            && let Some(visitor) = result["responseContext"]["visitorData"].as_str()
            && !visitor.is_empty()
        {
            let _ = self.visitor.set(visitor.to_owned());
        }
        Ok(result)
    }

    pub fn account(&self) -> Result<Account> {
        let session = self.session.as_ref().ok_or(Error::Unauthorized)?;
        let menu = self.post("account/account_menu", Profile::Music, json!({}))?;
        let account = session.identity(&menu)?;
        if self.verified.get_or_init(|| account.clone()) != &account {
            self.cancel();
            return Err(Error::Unauthorized);
        }
        Ok(account)
    }

    pub fn search(&self, query: &str) -> Result<Vec<Track>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let data = self.post(
            "search",
            Profile::Music,
            json!({"query": query, "params": SONGS_FILTER}),
        )?;
        if parse::find(&data, "musicNoResultsRenderer").is_some()
            || parse::find(&data, "didYouMeanRenderer").is_some()
                && parse::find(&data, "musicShelfRenderer").is_none()
        {
            return Ok(Vec::new());
        }
        let page = parse::Page::read(&data, false)?;
        page.rows.into_iter().map(parse::track).collect()
    }

    fn pages(
        &self,
        id: &str,
        playlist: bool,
        mut visit: impl FnMut(bool, &Value, Vec<&Value>) -> Result<()>,
    ) -> Result<()> {
        let mut pages = parse::Pager::new(playlist);
        let mut body = json!({"browseId": id});
        loop {
            let response =
                self.post_with_visitor("browse", Profile::Music, body, pages.visitor())?;
            let rows = pages.read(&response)?;
            visit(pages.is_first(), &response, rows)?;
            let Some(token) = pages.next_token() else {
                break;
            };
            body = json!({"continuation": token});
        }
        Ok(())
    }

    fn tracks(&self, browse: &str) -> Result<Vec<Track>> {
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        self.pages(browse, browse == "VLLM", |_, _, rows| {
            for row in rows {
                let song = parse::track(row)?;
                if seen.insert(song.id.clone()) {
                    tracks.push(song);
                }
            }
            Ok(())
        })?;
        Ok(tracks)
    }

    fn fill_playlist(&self, playlist: &mut Playlist) -> Result<()> {
        let mut occurrences = HashSet::new();
        self.pages(&format!("VL{}", playlist.id), true, |first, root, rows| {
            if first {
                playlist.editable = parse::editable_id(&playlist.id) && parse::editable(root);
                // A saved-playlist grid can lag a successful rename. Prefer
                // the playlist's own current header when checking the edit.
                if let Some(title) = parse::playlist_title(root) {
                    playlist.title = title;
                }
            }
            for row in rows {
                let track = parse::track(row)?;
                let id = match parse::occurrence(row, &playlist.id, &track.id)? {
                    Some(id) => id.to_owned(),
                    None if playlist.editable => return Err(Error::Incomplete),
                    None => format!("readonly:{}", playlist.entries.len()),
                };
                if !occurrences.insert(id.clone()) {
                    return Err(Error::Incomplete);
                }
                playlist.entries.push(Entry { id, track });
            }
            Ok(())
        })
    }

    /// All pages must succeed before this snapshot can replace local state.
    pub fn library(&self) -> Result<Library> {
        if self.verified.get().is_none() {
            self.account()?;
        }
        let mut playlists = Vec::new();
        let mut seen = HashSet::new();
        self.pages("FEmusic_liked_playlists", false, |_, _, rows| {
            for row in rows {
                if let Some(playlist) = parse::playlist(row)?
                    && seen.insert(playlist.id.clone())
                {
                    playlists.push(playlist);
                }
            }
            Ok(())
        })?;
        let songs = self.tracks("FEmusic_liked_videos")?;
        let liked = self.tracks("VLLM")?;
        // Bound parallel reads to avoid queuing a request for every saved list.
        for batch in playlists.chunks_mut(3) {
            thread::scope(|scope| {
                let jobs: Vec<_> = batch
                    .iter_mut()
                    .map(|list| scope.spawn(move || self.fill_playlist(list)))
                    .collect();
                for job in jobs {
                    job.join().map_err(|_| Error::Incomplete)??;
                }
                Ok(())
            })?;
        }
        self.active()?;
        Ok(Library {
            songs,
            liked,
            playlists,
        })
    }

    /// A successful request still needs read-back. Never replay an uncertain
    /// addition until the updated server occurrences have been reconciled.
    pub fn manage(&self, action: &metro_core::Manage) -> Result<Option<String>> {
        use metro_core::Manage;
        if self.verified.get().is_none() {
            return Err(Error::Unauthorized);
        }
        let (path, body) = match action {
            Manage::Create { title } => (
                "playlist/create",
                json!({"title":title.trim(),"privacyStatus":"PRIVATE"}),
            ),
            Manage::Delete { playlist } => ("playlist/delete", json!({"playlistId":playlist})),
            Manage::Swap {
                playlist,
                first,
                second,
            } => (
                "browse/edit_playlist",
                json!({"playlistId":playlist,"actions":[{"action":"ACTION_MOVE_VIDEO_BEFORE","setVideoId":second,"movedSetVideoIdSuccessor":first}]}),
            ),
        };
        let res = self.post(path, Profile::Music, body)?;
        if res["status"] == "STATUS_FAILED" || res["status"] == "STATUS_ERROR" {
            return Err(Error::Rejected(
                "YouTube Music declined the playlist change.".into(),
            ));
        }
        if matches!(action, Manage::Create { .. }) {
            return res["playlistId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(|s| Some(s.to_owned()))
                .ok_or(Error::Incomplete);
        }
        Ok(None)
    }

    pub fn apply(&self, edit: &Edit) -> Result<()> {
        if self.verified.get().is_none() {
            return Err(Error::Unauthorized);
        }
        let (path, body) = mutation(edit)?;
        let response = self.post(path, Profile::Music, body)?;
        match response["status"].as_str() {
            Some("STATUS_SUCCEEDED") => Ok(()),
            Some("STATUS_FAILED" | "STATUS_REJECTED" | "STATUS_ERROR") => {
                Err(Error::Rejected("YouTube Music declined the edit.".into()))
            }
            None if matches!(edit, Edit::Like { .. })
                && response.get("responseContext").is_some() =>
            {
                Ok(())
            }
            _ => Err(Error::Incomplete),
        }
    }
}

fn mutation(edit: &Edit) -> Result<(&'static str, Value)> {
    let (id, action) = match edit {
        Edit::Like { track, liked } => {
            let endpoint = if *liked {
                "like/like"
            } else {
                "like/removelike"
            };
            return Ok((endpoint, json!({"target": {"videoId": track.id}})));
        }
        Edit::Rename { playlist, title } => (
            playlist,
            json!({"action":"ACTION_SET_PLAYLIST_NAME", "playlistName": title}),
        ),
        Edit::Add { playlist, entry } => (
            playlist,
            // Skip the service's duplicate prompt for an intentional second
            // copy. The sync journal checks membership before replaying.
            json!({"action":"ACTION_ADD_VIDEO", "addedVideoId": entry.track.id, "dedupeOption": "DEDUPE_OPTION_SKIP"}),
        ),
        Edit::Remove { playlist, entry } => {
            if entry.id.is_empty()
                || entry.id.starts_with("readonly:")
                || entry.id.starts_with("local:")
            {
                return Err(Error::Incomplete);
            }
            (
                playlist,
                json!({"action":"ACTION_REMOVE_VIDEO", "setVideoId": entry.id, "removedVideoId": entry.track.id}),
            )
        }
    };
    if !parse::editable_id(id) {
        return Err(Error::Rejected("This playlist cannot be edited.".into()));
    }
    Ok((
        "browse/edit_playlist",
        json!({"playlistId": id, "actions": [action]}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_client_is_lazy_and_shared_across_request_scopes() -> Result<()> {
        let youtube = Youtube::new(None)?;
        let cancelled = youtube.request_scope();
        cancelled.cancel();
        assert!(matches!(cancelled.client(), Err(Error::Cancelled)));
        assert!(youtube.client.get().is_none());
        let request = youtube.request_scope();
        assert!(std::ptr::eq(request.client()?, youtube.client()?));
        Ok(())
    }
}
