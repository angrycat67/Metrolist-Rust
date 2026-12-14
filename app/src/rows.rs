//! Slint requests only the rows it needs. Keep the backing snapshot immutable
//! so navigation and playback never need a second copy of the whole library.
use crate::{Row, artwork::Covers};
use metro_audio::Queue;
use metro_core::{Edit, Library, Track, TrackId};
use metro_library::{Pending, View};
use metro_youtube::Item;
use slint::{Model, ModelNotify, ModelTracker};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

#[derive(Default)]
pub struct Catalog {
    pub library: Library,
    pub edits: Vec<Pending>,
    pub liked: HashSet<TrackId>,
    pending: HashSet<TrackId>,
    pending_lists: HashSet<String>,
}

impl From<View> for Catalog {
    fn from(view: View) -> Self {
        let mut pending = HashSet::new();
        let mut pending_lists = HashSet::new();
        for change in &view.edits {
            match &change.edit {
                Edit::Like { track, .. } => {
                    pending.insert(track.id.clone());
                }
                Edit::Add { playlist, entry } | Edit::Remove { playlist, entry } => {
                    pending.insert(entry.track.id.clone());
                    pending_lists.insert(playlist.clone());
                }
                Edit::Rename { playlist, .. } => {
                    pending_lists.insert(playlist.clone());
                }
            }
        }
        Self {
            liked: view.library.liked.iter().map(|t| t.id.clone()).collect(),
            library: view.library,
            edits: view.edits,
            pending,
            pending_lists,
        }
    }
}

impl Catalog {
    pub fn search(&self, query: &str) -> Vec<Track> {
        let key = query.to_lowercase();
        let mut seen = HashSet::new();
        let entries = self
            .library
            .playlists
            .iter()
            .flat_map(|p| p.entries.iter().map(|e| &e.track));
        self.library
            .songs
            .iter()
            .chain(&self.library.liked)
            .chain(entries)
            .filter(|t| {
                seen.insert(&t.id)
                    && [&t.title, &t.artist, &t.album]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&key))
            })
            .cloned()
            .collect()
    }

    pub fn song(&self, track: &Track) -> Row {
        Row {
            track_id: track.id.as_str().into(),
            remote: !track.id.starts_with("file:") && !track.id.starts_with("sample:"),
            title: track.title.as_str().into(),
            artist: track.artist.as_str().into(),
            album: track.album.as_str().into(),
            time: if track.duration == 0 {
                Default::default()
            } else {
                time(track.duration).into()
            },
            liked: self.liked.contains(&track.id),
            pending: self.pending.contains(&track.id),
            ..Default::default()
        }
    }
}

pub fn time(s: u32) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}
pub fn count(n: usize, singular: &str) -> String {
    format!("{n} {singular}{}", if n == 1 { "" } else { "s" })
}

pub enum List {
    Songs,
    Liked,
    Playlists,
    Playlist(usize),
    History(Vec<Track>),
    Search(Arc<Vec<Track>>, Rc<Vec<Track>>),
    Queue(Queue),
    Discover(Rc<Vec<Item>>),
}

pub struct Rows {
    catalog: Arc<Catalog>,
    list: List,
    waiting: RefCell<HashMap<String, HashSet<usize>>>,
    notify: ModelNotify,
    art: Rc<Covers>,
}

impl Rows {
    pub fn new(art: Rc<Covers>, catalog: Arc<Catalog>, list: List) -> Rc<Self> {
        Rc::new(Self {
            catalog,
            list,
            waiting: RefCell::default(),
            notify: ModelNotify::default(),
            art,
        })
    }

    pub fn track(&self, i: usize) -> Option<&Track> {
        let library = &self.catalog.library;
        match &self.list {
            List::Songs => library.songs.get(i),
            List::Liked => library.liked.get(i),
            List::Playlist(idx) => library.playlists[*idx].entries.get(i).map(|e| &e.track),
            List::Playlists => None,
            List::History(tracks) => tracks.get(i),
            List::Search(local, online) => local
                .get(i)
                .or_else(|| online.get(i.checked_sub(local.len())?)),
            List::Queue(queue) => queue.entries().get(i).map(|q| &q.track),
            List::Discover(items) => items.get(i).and_then(Item::song),
        }
    }

    /// Capture the exact order only when the listener starts a new queue.
    pub fn tracks(&self) -> Vec<Track> {
        (0..self.row_count())
            .filter_map(|i| self.track(i).cloned())
            .collect()
    }

    pub fn artwork_ready(&self, url: &str) {
        let indices = self.waiting.borrow_mut().remove(url);
        for i in indices.into_iter().flatten() {
            self.notify.row_changed(i);
        }
    }

    pub fn retain_requests(&self, pending: impl Fn(&str) -> bool) {
        self.waiting.borrow_mut().retain(|url, _| pending(url));
    }
}

impl Model for Rows {
    type Data = Row;

    fn row_count(&self) -> usize {
        let library = &self.catalog.library;
        match &self.list {
            List::Songs => library.songs.len(),
            List::Liked => library.liked.len(),
            List::Playlist(idx) => library.playlists[*idx].entries.len(),
            List::Playlists => library.playlists.len(),
            List::History(tracks) => tracks.len(),
            List::Search(local, online) => local.len() + online.len(),
            List::Queue(queue) => queue.entries().len(),
            List::Discover(items) => items.len(),
        }
    }

    fn row_data(&self, i: usize) -> Option<Row> {
        let (mut row, url) = if let List::Discover(items) = &self.list
            && let Some(Item::Collection {
                title,
                subtitle,
                artwork,
                ..
            }) = items.get(i)
        {
            (
                Row {
                    title: title.as_str().into(),
                    artist: subtitle.as_str().into(),
                    collection: true,
                    ..Default::default()
                },
                artwork.as_str(),
            )
        } else if matches!(self.list, List::Playlists) {
            let playlist = self.catalog.library.playlists.get(i)?;
            let mut subtitle = count(playlist.entries.len(), "song");
            if playlist.editable {
                subtitle.push_str("  ·  Editable");
            }
            let url = playlist
                .entries
                .first()
                .map_or("", |e| e.track.artwork.as_str());
            (
                Row {
                    collection: true,
                    title: playlist.title.as_str().into(),
                    artist: subtitle.into(),
                    pending: self.catalog.pending_lists.contains(&playlist.id),
                    ..Default::default()
                },
                url,
            )
        } else {
            let track = self.track(i)?;
            (self.catalog.song(track), track.artwork.as_str())
        };
        if let Some(image) = self.art.get(url) {
            row.art = image;
        } else {
            self.waiting
                .borrow_mut()
                .entry(url.to_owned())
                .or_default()
                .insert(i);
        }
        Some(row)
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}
