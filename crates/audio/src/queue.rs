use metro_core::Track;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct QueueEntry {
    pub id: u64,
    pub track: Track,
}

/// A renderer or a database writer can hold an immutable order while the
/// player advances. Reordering copies only references to the occurrences.
#[derive(Clone, Default)]
pub struct Queue {
    entries: Arc<Vec<Arc<QueueEntry>>>,
    index: Option<usize>,
    sequence: u64,
}

impl Queue {
    pub fn entries(&self) -> &[Arc<QueueEntry>] {
        &self.entries
    }

    pub fn index(&self) -> Option<usize> {
        self.index
    }

    pub fn current(&self) -> Option<&QueueEntry> {
        self.entries.get(self.index?).map(Arc::as_ref)
    }

    pub fn clear(&mut self) {
        self.entries = Arc::default();
        self.index = None;
    }

    pub fn replace(&mut self, tracks: Vec<Track>, index: usize) {
        self.clear();
        Arc::make_mut(&mut self.entries).reserve(tracks.len());
        for track in tracks {
            self.push(track);
        }
        self.select(index);
    }

    pub fn push(&mut self, track: Track) {
        self.sequence += 1;
        Arc::make_mut(&mut self.entries).push(Arc::new(QueueEntry {
            id: self.sequence,
            track,
        }));
        self.index.get_or_insert(0);
    }

    /// Selection and removal return true when the playing occurrence changed.
    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.entries.len() || self.index == Some(index) {
            return false;
        }
        self.index = Some(index);
        true
    }

    pub fn advance(&mut self) -> bool {
        self.index.is_some_and(|index| self.select(index + 1))
    }

    pub fn previous(&mut self) -> bool {
        self.index
            .is_some_and(|index| self.select(index.saturating_sub(1)))
    }

    /// Moving a row never interrupts playback, even when crossing the active row.
    pub fn move_to(&mut self, from: usize, to: usize) {
        if from >= self.entries.len() || to >= self.entries.len() || from == to {
            return;
        }
        let entries = Arc::make_mut(&mut self.entries);
        let entry = entries.remove(from);
        entries.insert(to, entry);
        self.index = self.index.map(|i| match i {
            i if i == from => to,
            i if from < i && i <= to => i - 1,
            i if to <= i && i < from => i + 1,
            i => i,
        });
    }

    /// Select the following row, or the new last row when removing the tail.
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.entries.len() {
            return false;
        }
        Arc::make_mut(&mut self.entries).remove(index);
        let changed = self.index == Some(index);
        self.index = self.index.and_then(|i| {
            let last = self.entries.len().checked_sub(1)?;
            Some(if index < i { i - 1 } else { i.min(last) })
        });
        changed
    }
}
