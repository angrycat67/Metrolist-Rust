use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub channel: String,
}

pub type TrackId = SmolStr;

/// Short fields live inside the track. Cloning longer strings (e.g. artwork
/// URLs) shares the allocation across search results, playlists and the queue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub title: SmolStr,
    pub artist: SmolStr,
    pub album: SmolStr,
    pub duration: u32,
    pub artwork: SmolStr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub track: Track,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    pub editable: bool,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    pub songs: Vec<Track>,
    pub liked: Vec<Track>,
    pub playlists: Vec<Playlist>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edit {
    Like { track: Track, liked: bool },
    Add { playlist: String, entry: Entry },
    Remove { playlist: String, entry: Entry },
    Rename { playlist: String, title: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_fields_are_inline_and_long_artwork_is_shared() {
        let track = Track {
            id: "dQ9example0".into(),
            artist: "The Tide".into(),
            artwork: format!("https://example.invalid/{}", "cover".repeat(40)).into(),
            ..Track::default()
        };
        let queued = track.clone();
        assert!(!track.id.is_heap_allocated());
        assert!(!track.artist.is_heap_allocated());
        assert_eq!(queued.artwork.as_ptr(), track.artwork.as_ptr());
    }
}
