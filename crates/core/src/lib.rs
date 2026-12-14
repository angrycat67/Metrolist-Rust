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

/// Structural playlist edits use permanent occurrence IDs. Signed-in changes
/// require an online preflight and are never blindly retried after a timeout.
#[derive(Debug, Clone)]
pub enum Manage {
    Create {
        title: String,
    },
    Delete {
        playlist: String,
    },
    Swap {
        playlist: String,
        first: String,
        second: String,
    },
}

impl Manage {
    pub fn apply(&self, library: &mut Library, new_id: &str) -> Result<(), &'static str> {
        let id = match self {
            Self::Create { title } => {
                if title.trim().is_empty() || title.chars().count() > 150 {
                    return Err("Use 1–150 characters for the playlist name.");
                }
                if new_id.is_empty() || library.playlists.iter().any(|p| p.id == new_id) {
                    return Err("Invalid playlist ID.");
                }
                library.playlists.insert(
                    0,
                    Playlist {
                        id: new_id.into(),
                        title: title.trim().into(),
                        editable: true,
                        entries: vec![],
                    },
                );
                return Ok(());
            }
            Self::Delete { playlist } | Self::Swap { playlist, .. } => playlist,
        };
        let i = library
            .playlists
            .iter()
            .position(|p| p.id == *id && p.editable)
            .ok_or("This playlist is no longer editable.")?;
        if let Self::Swap { first, second, .. } = self {
            let entries = &mut library.playlists[i].entries;
            let index = entries
                .windows(2)
                .position(|w| w[0].id == *first && w[1].id == *second)
                .ok_or("Playlist order changed. Refresh and try again.")?;
            entries.swap(index, index + 1);
        } else {
            library.playlists.remove(i);
        }
        Ok(())
    }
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
