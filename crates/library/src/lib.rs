//! SQLite stores the last complete account snapshot and an ordered edit overlay.
//! Each overlay row is also the durable outbox item. One commit makes a local
//! change visible and eligible for sync, without rewriting a large library.

use std::{collections::HashSet, path::Path};

use anyhow::{Context, Result, ensure};
use metro_core::{Account, Edit, Library, Playlist, Track};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Pending,
    Uncertain,
    Rejected(String),
    /// Current remote title. The proposed title is in the edit.
    Conflict(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pending {
    #[serde(skip)]
    pub id: i64,
    pub edit: Edit,
    pub status: Status,
}

#[derive(Debug, Clone, Default)]
pub struct View {
    pub library: Library,
    pub edits: Vec<Pending>,
}

/// The index identifies an occurrence in the saved ordering, even for duplicates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub index: Option<usize>,
    pub seconds: f64,
    pub duration: f64,
    pub volume: f32,
    pub unmuted: f32,
    pub repeat: u8,
    #[serde(default)]
    pub quality: u8,
    #[serde(default)]
    pub autoplay: bool,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            index: None,
            seconds: 0.,
            duration: 0.,
            volume: 0.7,
            unmuted: 0.7,
            repeat: 0,
            quality: 0,
            autoplay: false,
        }
    }
}

#[derive(Default)]
pub struct Playback {
    pub queue: Vec<Track>,
    pub recent: Vec<Track>,
    pub progress: Progress,
}

#[derive(Serialize, Deserialize)]
struct Change {
    item: Pending,
    original_title: Option<String>,
    // Occurrences of the same video seen just before the first send.
    known: Option<HashSet<String>>,
    attempts: u8,
    misses: u8,
}

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let db = Connection::open(path)?;
        let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version <= 1,
            "This library needs a newer version of Metrolist."
        );
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")?;
        if version == 0 {
            db.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS snapshots (
                    profile TEXT PRIMARY KEY, library BLOB NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS changes (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    profile TEXT NOT NULL, payload BLOB NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS change_order ON changes(profile, id);
                 PRAGMA user_version = 1;
                 COMMIT;",
            )?;
        }
        // Additive to v1. Older builds still understand snapshots and the outbox.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS playback (
                profile TEXT NOT NULL, part TEXT NOT NULL, payload BLOB NOT NULL,
                PRIMARY KEY(profile, part)
             ) WITHOUT ROWID;",
        )?;
        Ok(Self { db })
    }

    pub fn playback(&self, account: &Account) -> Result<Playback> {
        let key = profile(account)?;
        let mut playback = Playback::default();
        let mut stmt = self
            .db
            .prepare("SELECT part, payload FROM playback WHERE profile = ?")?;
        let mut rows = stmt.query([key])?;
        while let Some(row) = rows.next()? {
            let bytes = row.get_ref(1)?.as_blob()?;
            match row.get_ref(0)?.as_str()? {
                "progress" => playback.progress = serde_json::from_slice(bytes)?,
                "queue" => playback.queue = serde_json::from_slice(bytes)?,
                "recent" => playback.recent = serde_json::from_slice(bytes)?,
                _ => (),
            }
        }
        let p = &playback.progress;
        ensure!(
            p.index
                .map_or(playback.queue.is_empty(), |i| i < playback.queue.len())
                && p.seconds >= 0.
                && p.duration >= 0.
                && (0. ..=1.).contains(&p.volume)
                && p.unmuted > 0.
                && p.unmuted <= 1.
                && p.repeat <= 2
                && p.quality <= 2,
            "Invalid saved playback position or settings."
        );
        Ok(playback)
    }

    /// A position checkpoint need not serialize a large queue. When the order
    /// changes, commit it together with the corresponding active index.
    pub fn save_playback(
        &mut self,
        account: &Account,
        progress: &Progress,
        queue: Option<&[Track]>,
        recent: Option<&[Track]>,
    ) -> Result<()> {
        self.save_playback_iter(account, progress, queue.map(|tracks| tracks.iter()), recent)
    }

    /// Serialize the queue's current ordering directly from borrowed tracks.
    /// None preserves the stored order, while an empty iterator clears it.
    pub fn save_playback_iter<'a>(
        &mut self,
        account: &Account,
        progress: &Progress,
        queue: Option<impl ExactSizeIterator<Item = &'a Track>>,
        recent: Option<&[Track]>,
    ) -> Result<()> {
        let key = profile(account)?;
        let tx = self.db.transaction()?;
        let write = |part: &str, bytes: Vec<u8>| {
            tx.execute(
                "INSERT INTO playback(profile, part, payload) VALUES (?, ?, ?)
                 ON CONFLICT(profile, part) DO UPDATE SET payload = excluded.payload
                 WHERE playback.payload <> excluded.payload",
                (key.as_str(), part, bytes),
            )
        };
        write("progress", serde_json::to_vec(progress)?)?;
        if let Some(tracks) = queue {
            let mut bytes = Vec::new();
            serde_json::Serializer::new(&mut bytes).collect_seq(tracks)?;
            write("queue", bytes)?;
        }
        if let Some(tracks) = recent {
            write("recent", serde_json::to_vec(tracks)?)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn view(&self, account: &Account) -> Result<View> {
        let key = profile(account)?;
        let tx = self.db.unchecked_transaction()?;
        let mut library = snapshot(&tx, &key)?;
        let changes = journal(&tx, &key)?;
        tx.commit()?;
        for change in &changes {
            project(&mut library, &change.item.edit);
        }
        Ok(View {
            library,
            edits: changes.into_iter().map(|c| c.item).collect(),
        })
    }

    /// Initialize a local profile once. Never replace the listener's edits on restart.
    pub fn seed(&mut self, account: &Account, library: Library) -> Result<()> {
        validate(&library)?;
        self.db.execute(
            "INSERT OR IGNORE INTO snapshots(profile, library) VALUES (?, ?)",
            (profile(account)?, encode_snapshot(library)?),
        )?;
        Ok(())
    }

    /// Commit a change to a local-only library without creating an outbound edit.
    pub fn apply_local(&mut self, account: &Account, edit: Edit) -> Result<()> {
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            journal(&tx, &key)?.is_empty(),
            "This account has unsynced edits."
        );
        let mut library = snapshot(&tx, &key)?;
        check_edit(&library, &edit)?;
        project(&mut library, &edit);
        save_snapshot(&tx, &key, library)?;
        tx.commit()?;
        Ok(())
    }

    pub fn manage_local(
        &mut self,
        account: &Account,
        action: &metro_core::Manage,
        new_id: &str,
    ) -> Result<()> {
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            journal(&tx, &key)?.is_empty(),
            "Finish syncing edits first."
        );
        let mut library = snapshot(&tx, &key)?;
        action
            .apply(&mut library, new_id)
            .map_err(anyhow::Error::msg)?;
        validate(&library)?;
        save_snapshot(&tx, &key, library)?;
        tx.commit()?;
        Ok(())
    }

    pub fn apply(&mut self, account: &Account, edit: Edit) -> Result<()> {
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changes = journal(&tx, &key)?;
        // Likes are keyed by video ID alone, including results from search.
        // A toggle need not load every cached playlist or rebuild the overlay.
        let original_title = if matches!(&edit, Edit::Like { .. }) {
            check_edit(&Library::default(), &edit)?;
            None
        } else {
            let mut library = snapshot(&tx, &key)?;
            let original = match &edit {
                Edit::Rename { playlist, .. } => find(&library, playlist).map(|p| p.title.clone()),
                _ => None,
            };
            for change in &changes {
                project(&mut library, &change.item.edit);
            }
            check_edit(&library, &edit)?;
            original
        };
        if let Edit::Add { playlist, entry } = &edit {
            ensure!(
                !changes.iter().any(|c| adds(c, playlist, &entry.id)),
                "Entry ID already in use."
            );
        }
        // Removing an unsent addition cancels it. A sent addition first needs
        // to be matched to the server's occurrence ID before removal is safe.
        if let Edit::Remove { playlist, entry } = &edit
            && let Some(add) = changes.iter().find(|c| adds(c, playlist, &entry.id))
            && add.known.is_none()
        {
            delete(&tx, &key, add.item.id)?;
            tx.commit()?;
            return Ok(());
        }

        // Supersede unsent toggles and renames. Keep an in-flight predecessor
        // until the next complete read in case its request has already landed.
        for change in &changes {
            if replaces(&edit, &change.item.edit) && change.item.status != Status::Uncertain {
                delete(&tx, &key, change.item.id)?;
            }
        }
        let change = Change {
            item: Pending {
                id: 0,
                edit,
                status: Status::Pending,
            },
            original_title,
            known: None,
            attempts: 0,
            misses: 0,
        };
        tx.execute(
            "INSERT INTO changes(profile, payload) VALUES (?, ?)",
            params![key, serde_json::to_vec(&change)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Use one sync worker per profile. Start with a complete refresh, then
    /// alternate claim, send and readback. Never acknowledge on HTTP status alone.
    pub fn claim(&mut self, account: &Account) -> Result<Option<Pending>> {
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changes = journal(&tx, &key)?;
        for i in 0..changes.len() {
            let (before, rest) = changes.split_at_mut(i);
            let change = &mut rest[0];
            let edit = &change.item.edit;
            if change.item.status != Status::Pending
                || before.iter().any(|c| blocks(&c.item.edit, edit))
            {
                continue;
            }
            if let Edit::Add { playlist, entry } = edit {
                let library = snapshot(&tx, &key)?;
                let list = find(&library, playlist).context("Playlist unavailable.")?;
                let known = change.known.get_or_insert_default();
                known.extend(
                    list.entries
                        .iter()
                        .filter(|e| e.track.id == entry.track.id)
                        .map(|e| e.id.clone()),
                );
            }
            change.item.status = Status::Uncertain;
            change.attempts += 1;
            change.misses = 0;
            update(&tx, &key, change)?;
            tx.commit()?;
            return Ok(Some(change.item.clone()));
        }
        Ok(None)
    }

    /// Supply only a complete, authenticated library including all continuation
    /// pages. On a transport or pagination error the caller skips this call.
    pub fn refresh(&mut self, account: &Account, library: Library) -> Result<()> {
        validate(&library)?;
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changes = journal(&tx, &key)?;
        let mut deferred = HashSet::new();
        for i in 0..changes.len() {
            let (head, later) = changes.split_at_mut(i + 1);
            let change = &mut head[i];
            if deferred.remove(&change.item.id) {
                continue;
            }
            // A stale response can look exactly like a successful reversal.
            // Only reconcile the follow-up once the first write is accounted for.
            let mut next = later
                .iter_mut()
                .find(|c| follows(&change.item.edit, &c.item.edit));
            if reconcile(change, next.as_deref_mut(), &library) {
                delete(&tx, &key, change.item.id)?;
            } else {
                if let Some(next) = next {
                    deferred.insert(next.item.id);
                }
                update(&tx, &key, change)?;
            }
        }
        save_snapshot(&tx, &key, library)?;
        tx.commit()?;
        Ok(())
    }

    pub fn reject(&mut self, account: &Account, id: i64, reason: String) -> Result<()> {
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut change = lookup(&tx, &key, id)?;
        ensure!(
            change.item.status == Status::Uncertain,
            "Edit is no longer in flight."
        );
        // A definitive rejection cannot be confirmed by a later, independent
        // copy added on another device. An outstanding undo is now satisfied.
        if let Edit::Add { playlist, entry } = &change.item.edit {
            change.known = None;
            if let Some(undo) = journal(&tx, &key)?
                .iter()
                .find(|c| removes(c, playlist, &entry.id))
            {
                delete(&tx, &key, undo.item.id)?;
                delete(&tx, &key, id)?;
                tx.commit()?;
                return Ok(());
            }
        }
        change.item.status = Status::Rejected(reason);
        update(&tx, &key, &change)?;
        tx.commit()?;
        Ok(())
    }

    /// For a title conflict this chooses the local title against the latest
    /// known remote title. A subsequent third title will raise another conflict.
    pub fn retry(&mut self, account: &Account, id: i64) -> Result<()> {
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut change = lookup(&tx, &key, id)?;
        ensure!(
            matches!(
                change.item.status,
                Status::Rejected(_) | Status::Conflict(_)
            ),
            "Edit is already queued."
        );
        let library = snapshot(&tx, &key)?;
        check_edit(&library, &change.item.edit)?;
        if let Edit::Add { playlist, entry } = &change.item.edit {
            ensure!(
                !journal(&tx, &key)?
                    .iter()
                    .any(|c| removes(c, playlist, &entry.id)),
                "Discard this change and select the exact copy to remove."
            );
        }
        if let Edit::Rename { playlist, .. } = &change.item.edit {
            change.original_title = find(&library, playlist).map(|p| p.title.clone());
        }
        change.item.status = Status::Pending;
        change.attempts = 0;
        change.misses = 0;
        update(&tx, &key, &change)?;
        tx.commit()?;
        Ok(())
    }

    pub fn discard(&mut self, account: &Account, id: i64) -> Result<()> {
        let key = profile(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let change = lookup(&tx, &key, id)?;
        ensure!(
            matches!(
                change.item.status,
                Status::Rejected(_) | Status::Conflict(_)
            ),
            "Wait for the server to confirm the edit."
        );
        if let Edit::Add { playlist, entry } = &change.item.edit {
            for other in journal(&tx, &key)? {
                if removes(&other, playlist, &entry.id) {
                    delete(&tx, &key, other.item.id)?;
                }
            }
        }
        delete(&tx, &key, id)?;
        tx.commit()?;
        Ok(())
    }
}

fn profile(account: &Account) -> Result<String> {
    ensure!(
        !account.id.is_empty() && !account.channel.is_empty(),
        "Missing account or channel."
    );
    Ok(serde_json::to_string(&(&account.id, &account.channel))?)
}

fn snapshot(db: &Connection, key: &str) -> Result<Library> {
    let mut stmt = db.prepare("SELECT library FROM snapshots WHERE profile = ?")?;
    let mut rows = stmt.query([key])?;
    let Some(row) = rows.next()? else {
        return Ok(Library::default());
    };
    // Borrow SQLite's buffer while the row is live. Only the decoded library
    // needs to outlive the query.
    Ok(serde_json::from_slice(row.get_ref(0)?.as_blob()?)?)
}

fn encode_snapshot(library: Library) -> serde_json::Result<Vec<u8>> {
    // Release the decoded tracks before SQLite binds its own copy of the JSON.
    serde_json::to_vec(&library)
}

fn save_snapshot(db: &Connection, key: &str, library: Library) -> Result<()> {
    db.execute(
        "INSERT INTO snapshots(profile, library) VALUES (?, ?)
         ON CONFLICT(profile) DO UPDATE SET library = excluded.library
         WHERE snapshots.library <> excluded.library",
        (key, encode_snapshot(library)?),
    )?;
    Ok(())
}

fn journal(db: &Connection, key: &str) -> Result<Vec<Change>> {
    let mut stmt = db.prepare("SELECT id, payload FROM changes WHERE profile = ? ORDER BY id")?;
    let mut rows = stmt.query([key])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let mut change: Change = serde_json::from_slice(row.get_ref(1)?.as_blob()?)?;
        change.item.id = row.get(0)?;
        result.push(change);
    }
    Ok(result)
}

fn lookup(db: &Connection, key: &str, id: i64) -> Result<Change> {
    journal(db, key)?
        .into_iter()
        .find(|c| c.item.id == id)
        .context("Edit unavailable.")
}

fn update(db: &Connection, key: &str, change: &Change) -> Result<()> {
    db.execute(
        "UPDATE changes SET payload = ? WHERE profile = ? AND id = ?",
        params![serde_json::to_vec(change)?, key, change.item.id],
    )?;
    Ok(())
}

fn delete(db: &Connection, key: &str, id: i64) -> Result<()> {
    db.execute(
        "DELETE FROM changes WHERE profile = ? AND id = ?",
        params![key, id],
    )?;
    Ok(())
}

fn find<'a>(library: &'a Library, id: &str) -> Option<&'a Playlist> {
    library.playlists.iter().find(|p| p.id == id)
}

fn validate(library: &Library) -> Result<()> {
    ensure!(
        library
            .songs
            .iter()
            .chain(&library.liked)
            .all(|t| !t.id.is_empty()),
        "Incomplete song list."
    );
    let mut playlists = HashSet::new();
    for list in &library.playlists {
        ensure!(
            !list.id.is_empty() && playlists.insert(&list.id),
            "Invalid playlist identity."
        );
        let mut ids = HashSet::new();
        for entry in &list.entries {
            ensure!(!entry.track.id.is_empty(), "Missing song in playlist.");
            ensure!(
                !list.editable || (!entry.id.is_empty() && ids.insert(&entry.id)),
                "Missing or duplicate playlist entry ID."
            );
        }
    }
    Ok(())
}

fn check_edit(library: &Library, edit: &Edit) -> Result<()> {
    let editable = |id: &str| {
        find(library, id)
            .filter(|p| p.editable)
            .context("Playlist unavailable or read-only.")
    };
    match edit {
        Edit::Like { track, .. } => ensure!(!track.id.is_empty(), "Missing track ID."),
        Edit::Rename { playlist, title } => {
            editable(playlist)?;
            ensure!(!title.trim().is_empty(), "Playlist name cannot be blank.");
        }
        Edit::Add { playlist, entry } => {
            let list = editable(playlist)?;
            ensure!(
                !entry.track.id.is_empty() && !entry.id.is_empty(),
                "Missing track or entry ID."
            );
            ensure!(
                !list.entries.iter().any(|e| e.id == entry.id),
                "Entry ID already in use."
            );
        }
        Edit::Remove { playlist, entry } => {
            let list = editable(playlist)?;
            ensure!(
                list.entries
                    .iter()
                    .any(|e| e.id == entry.id && e.track.id == entry.track.id),
                "Playlist entry has changed."
            );
        }
    }
    Ok(())
}

fn project(library: &mut Library, edit: &Edit) {
    let lists = &mut library.playlists;
    match edit {
        Edit::Like { track, liked } => {
            library.liked.retain(|t| t.id != track.id);
            if *liked {
                library.liked.insert(0, track.clone());
            }
        }
        Edit::Add { playlist, entry } => {
            if let Some(p) = lists.iter_mut().find(|p| p.id == *playlist) {
                p.entries.push(entry.clone());
            }
        }
        Edit::Remove { playlist, entry } => {
            if let Some(p) = lists.iter_mut().find(|p| p.id == *playlist) {
                p.entries
                    .retain(|e| e.id != entry.id || e.track.id != entry.track.id);
            }
        }
        Edit::Rename { playlist, title } => {
            if let Some(p) = lists.iter_mut().find(|p| p.id == *playlist) {
                p.title.clone_from(title);
            }
        }
    }
}

fn adds(change: &Change, list: &str, id: &str) -> bool {
    matches!(&change.item.edit, Edit::Add { playlist, entry } if playlist == list && entry.id == id)
}

fn removes(change: &Change, list: &str, id: &str) -> bool {
    matches!(&change.item.edit, Edit::Remove { playlist, entry } if playlist == list && entry.id == id)
}

fn replaces(a: &Edit, b: &Edit) -> bool {
    match (a, b) {
        (Edit::Like { track: t, .. }, Edit::Like { track: u, .. }) => t.id == u.id,
        (Edit::Rename { playlist: p, .. }, Edit::Rename { playlist: q, .. }) => p == q,
        _ => false,
    }
}

fn blocks(earlier: &Edit, next: &Edit) -> bool {
    match (earlier, next) {
        (
            Edit::Add {
                playlist: p,
                entry: a,
            },
            Edit::Add {
                playlist: q,
                entry: b,
            },
        ) => p == q && a.track.id == b.track.id,
        _ => follows(earlier, next),
    }
}

fn follows(earlier: &Edit, next: &Edit) -> bool {
    match (earlier, next) {
        (
            Edit::Add {
                playlist: p,
                entry: a,
            },
            Edit::Remove {
                playlist: q,
                entry: b,
            },
        ) => p == q && a.id == b.id,
        _ => replaces(earlier, next),
    }
}

// Returns true when the overlay is no longer needed. Additions are matched
// against pre-send occurrence IDs, never by the presence of the video alone.
fn reconcile(change: &mut Change, successor: Option<&mut Change>, library: &Library) -> bool {
    let item = &mut change.item;
    // Superseded writes share the same two-read grace period as retries.
    // After that, retain just the listener's latest intent.
    let superseded = successor.is_some() && (item.status != Status::Uncertain || change.misses > 0);
    match &item.edit {
        Edit::Like { track, liked } => {
            if superseded || library.liked.iter().any(|t| t.id == track.id) == *liked {
                return true;
            }
        }
        Edit::Rename { playlist, title } => {
            let Some(list) = find(library, playlist) else {
                item.status = Status::Rejected("Playlist unavailable.".into());
                return successor.is_some();
            };
            if list.title == *title {
                if let Some(next) = successor
                    && item.status == Status::Uncertain
                {
                    next.original_title = Some(list.title.clone());
                }
                return true;
            }
            let changed = Some(&list.title) != change.original_title.as_ref();
            if superseded || (successor.is_some() && (changed || !list.editable)) {
                return true;
            }
            if !list.editable {
                item.status = Status::Rejected("Playlist is read-only.".into());
            } else if changed {
                item.status = Status::Conflict(list.title.clone());
            } else if matches!(item.status, Status::Conflict(_)) {
                item.status = Status::Pending;
            }
        }
        Edit::Remove { playlist, entry } => {
            let Some(list) = find(library, playlist) else {
                item.status = Status::Rejected("Playlist unavailable.".into());
                return false;
            };
            // Read-only snapshots can replace occurrence IDs with row numbers.
            if !list.editable {
                item.status = Status::Rejected("Playlist is read-only.".into());
                return false;
            }
            let Some(remote) = list.entries.iter().find(|e| e.id == entry.id) else {
                return true;
            };
            if remote.track.id != entry.track.id {
                item.status = Status::Rejected("Playlist entry has changed.".into());
            }
        }
        Edit::Add { playlist, entry } => {
            let Some(list) = find(library, playlist) else {
                item.status = Status::Rejected("Playlist unavailable.".into());
                return false;
            };
            if !list.editable {
                item.status = Status::Rejected("Playlist is read-only.".into());
                return false;
            }
            if let Some(known) = &change.known {
                let mut new = list
                    .entries
                    .iter()
                    .filter(|e| e.track.id == entry.track.id && !known.contains(&e.id));
                if let Some(remote) = new.next() {
                    if let Some(undo) = successor {
                        if new.next().is_some() {
                            // More than one candidate destroys the mapping. A
                            // later deletion can't prove which copy was ours.
                            change.known = None;
                            item.status = Status::Rejected(
                                "Several new copies found. Discard this change and select the exact copy to remove."
                                    .into(),
                            );
                            return false;
                        }
                        undo.item.edit = Edit::Remove {
                            playlist: playlist.clone(),
                            entry: remote.clone(),
                        };
                    }
                    return true;
                }
                if superseded {
                    return true;
                }
            }
        }
    }
    if item.status == Status::Uncertain {
        // Allow a delayed read replica a second complete read before resending.
        change.misses += 1;
        if change.misses >= 2 {
            item.status = if change.attempts >= 3 {
                Status::Rejected("The server did not confirm this change.".into())
            } else {
                Status::Pending
            };
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use metro_core::{Entry, Track};

    fn account() -> Account {
        Account {
            id: "listener".into(),
            channel: "one".into(),
        }
    }

    fn song() -> Track {
        Track {
            id: "video".into(),
            title: "A song".into(),
            ..Default::default()
        }
    }

    fn entry(id: &str) -> Entry {
        Entry {
            id: id.into(),
            track: song(),
        }
    }

    fn list() -> Library {
        Library {
            playlists: vec![Playlist {
                id: "mix".into(),
                title: "Late Drive".into(),
                editable: true,
                entries: vec![entry("first")],
            }],
            ..Default::default()
        }
    }

    fn add(id: &str) -> Edit {
        Edit::Add {
            playlist: "mix".into(),
            entry: entry(id),
        }
    }

    fn like() -> Edit {
        Edit::Like {
            track: song(),
            liked: true,
        }
    }

    fn rename(title: &str) -> Edit {
        Edit::Rename {
            playlist: "mix".into(),
            title: title.into(),
        }
    }

    fn remove(id: &str) -> Edit {
        Edit::Remove {
            playlist: "mix".into(),
            entry: entry(id),
        }
    }

    #[test]
    fn stale_readback_cannot_confirm_an_in_flight_reversal() -> Result<()> {
        let user = account();
        for (first, reversal) in [
            (
                like(),
                Edit::Like {
                    track: song(),
                    liked: false,
                },
            ),
            (rename("Night Drive"), rename("Late Drive")),
            (rename("Night Drive"), rename("City lights")),
        ] {
            let mut db = Store::open(":memory:")?;
            let mut remote = list();
            db.refresh(&user, remote.clone())?;
            db.apply(&user, first.clone())?;
            db.claim(&user)?.unwrap();
            db.apply(&user, reversal.clone())?;
            db.apply(&user, remove("first"))?;
            // The response still shows the state before the first write.
            db.refresh(&user, remote.clone())?;
            assert_eq!(db.claim(&user)?.unwrap().edit, remove("first"));
            remote.playlists[0].entries.clear();
            match first {
                Edit::Like { .. } => remote.liked.push(song()),
                Edit::Rename { title, .. } => remote.playlists[0].title = title,
                _ => unreachable!(),
            }
            db.refresh(&user, remote)?;
            let view = db.view(&user)?;
            assert!(view.library.liked.is_empty());
            assert!(view.library.playlists[0].entries.is_empty());
            assert_eq!(db.claim(&user)?.unwrap().edit, reversal);
        }
        Ok(())
    }

    #[test]
    fn read_only_occurrences_cannot_confirm_an_editable_occurrence_change() -> Result<()> {
        let user = account();
        for edit in [add("local:a"), remove("first")] {
            let mut db = Store::open(":memory:")?;
            db.refresh(&user, list())?;
            db.apply(&user, edit.clone())?;
            let sent = db.claim(&user)?.unwrap();
            let mut remote = list();
            remote.playlists[0].editable = false;
            remote.playlists[0].entries[0].id = "readonly:0".into();
            db.refresh(&user, remote)?;
            let view = db.view(&user)?;
            assert_eq!(view.edits.len(), 1);
            assert!(matches!(view.edits[0].status, Status::Rejected(_)));
            assert!(db.claim(&user)?.is_none());
            db.refresh(&user, list())?;
            db.retry(&user, sent.id)?;
            assert_eq!(db.claim(&user)?.unwrap().edit, edit);
        }
        Ok(())
    }

    #[test]
    fn ambiguous_undo_never_targets_the_last_remaining_phone_copy() -> Result<()> {
        let user = account();
        let mut db = Store::open(":memory:")?;
        let mut remote = list();
        db.refresh(&user, remote.clone())?;
        db.apply(&user, add("local:a"))?;
        let sent = db.claim(&user)?.unwrap();
        db.apply(&user, remove("local:a"))?;
        remote.playlists[0]
            .entries
            .extend([entry("phone"), entry("pc")]);
        db.refresh(&user, remote.clone())?;
        assert!(db.claim(&user)?.is_none());
        remote.playlists[0].entries.pop();
        db.refresh(&user, remote.clone())?;
        assert!(db.claim(&user)?.is_none());
        assert_eq!(db.view(&user)?.library, remote);
        assert!(db.retry(&user, sent.id).is_err());
        db.discard(&user, sent.id)?;
        assert!(db.view(&user)?.edits.is_empty());
        Ok(())
    }

    #[test]
    fn large_snapshot_and_borrowed_queue_survive_a_local_rewrite() -> Result<()> {
        let user = account();
        let mut db = Store::open(":memory:")?;
        let mut library = list();
        library.songs = (0..1024)
            .map(|i| Track {
                id: format!("song-{i}").into(),
                title: format!("夜の散歩 \"{i}\"").into(),
                artwork: format!("https://example.invalid/albums/{i}/artwork.jpg").into(),
                ..Track::default()
            })
            .collect();
        db.refresh(&user, library)?;
        let songs = db.view(&user)?.library.songs;
        assert_eq!(songs.len(), 1024);
        let progress = Progress {
            index: Some(1023),
            ..Default::default()
        };
        db.save_playback_iter(&user, &progress, Some(songs.iter().rev()), None)?;
        db.apply_local(&user, rename("Night Drive"))?;
        let restored = db.view(&user)?.library;
        assert_eq!(restored.playlists[0].title, "Night Drive");
        assert_eq!(restored.songs, songs);
        let playback = db.playback(&user)?;
        assert_eq!(playback.progress, progress);
        assert!(playback.queue.iter().eq(songs.iter().rev()));
        Ok(())
    }

    #[test]
    fn truncated_snapshot_is_not_treated_as_an_empty_profile() -> Result<()> {
        let user = account();
        let mut db = Store::open(":memory:")?;
        assert_eq!(db.view(&user)?.library, Library::default());
        db.seed(&user, list())?;
        db.db.execute(
            "UPDATE snapshots SET library = substr(library, 1, length(library) - 1)",
            [],
        )?;
        assert!(db.view(&user).is_err());
        assert!(db.apply_local(&user, like()).is_err());
        Ok(())
    }

    #[test]
    fn restored_queue_preserves_the_second_copy_and_isolated_history() -> Result<()> {
        let path = std::env::temp_dir().join(format!(
            "metro-playback-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let user = account();
        let queue = [
            song(),
            Track {
                id: "other".into(),
                ..song()
            },
            song(),
        ];
        let mut progress = Progress {
            index: Some(2),
            seconds: 4.5,
            duration: 100.,
            volume: 0.,
            unmuted: 0.25,
            repeat: 1,
            quality: 2,
            autoplay: true,
        };
        {
            let mut db = Store::open(&path)?;
            db.apply(&user, like())?;
            // Simulate the previous v1 schema with an outstanding edit.
            db.db.execute_batch("DROP TABLE playback")?;
        }
        {
            let mut db = Store::open(&path)?;
            assert!(db.playback(&user)?.queue.is_empty());
            db.save_playback(&user, &progress, Some(&queue), Some(&[song()]))?;
            progress.seconds = 23.75;
            db.save_playback(&user, &progress, None, None)?;
        }
        {
            let mut db = Store::open(&path)?;
            let playback = db.playback(&user)?;
            assert_eq!(playback.progress, progress);
            assert_eq!(playback.queue, queue);
            assert_eq!(playback.recent, [song()]);
            for other in [
                Account {
                    channel: "two".into(),
                    ..user.clone()
                },
                Account {
                    id: "other".into(),
                    ..user.clone()
                },
            ] {
                let separate = db.playback(&other)?;
                assert!(separate.queue.is_empty() && separate.recent.is_empty());
                assert!(separate.progress.index.is_none());
            }
            db.save_playback(&user, &Progress::default(), Some(&[]), None)?;
            assert!(db.playback(&user)?.queue.is_empty());
            assert_eq!(db.playback(&user)?.recent, [song()]);
            db.save_playback(&user, &progress, Some(&queue), Some(&[]))?;
            let cleared = db.playback(&user)?;
            assert!(cleared.recent.is_empty());
            assert_eq!(cleared.queue, queue);
            assert_eq!(cleared.progress, progress);
            assert_eq!(db.view(&user)?.edits[0].edit, like());
        }
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn uncertain_add_survives_restart_and_preserves_intentional_duplicates() -> Result<()> {
        let path = std::env::temp_dir().join(format!(
            "metro-library-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let user = account();
        let mut remote = list();
        {
            let mut db = Store::open(&path)?;
            db.refresh(&user, remote.clone())?;
            db.apply(&user, add("local:a"))?;
            db.apply(&user, add("local:b"))?;
            db.claim(&user)?.unwrap();
        }
        let mut db = Store::open(&path)?;
        let view = db.view(&user)?;
        assert_eq!(view.library.playlists[0].entries.len(), 3);
        assert_eq!(view.edits[0].status, Status::Uncertain);
        for other in [
            Account {
                channel: "two".into(),
                ..user.clone()
            },
            Account {
                id: "different".into(),
                ..user.clone()
            },
        ] {
            assert!(db.view(&other)?.library.playlists.is_empty());
            assert!(db.claim(&other)?.is_none());
            assert!(
                db.reject(&other, view.edits[0].id, "denied".into())
                    .is_err()
            );
        }
        db.refresh(&user, remote.clone())?;
        assert!(db.claim(&user)?.is_none());
        remote.playlists[0].entries.push(entry("second"));
        db.refresh(&user, remote.clone())?;
        assert_eq!(db.claim(&user)?.unwrap().edit, add("local:b"));
        remote.playlists[0].entries.push(entry("third"));
        db.refresh(&user, remote.clone())?;
        assert!(db.view(&user)?.edits.is_empty());
        db.apply(
            &user,
            Edit::Remove {
                playlist: "mix".into(),
                entry: entry("second"),
            },
        )?;
        assert_eq!(
            db.view(&user)?.library.playlists[0].entries,
            [entry("first"), entry("third")]
        );
        remote.playlists[0].entries.remove(1);
        db.refresh(&user, remote)?;
        assert!(db.claim(&user)?.is_none());
        drop(db);
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn undo_waits_for_the_actual_occurrence_id() -> Result<()> {
        let mut db = Store::open(":memory:")?;
        let user = account();
        let mut remote = list();
        db.refresh(&user, remote.clone())?;
        let undo = Edit::Remove {
            playlist: "mix".into(),
            entry: entry("local:a"),
        };
        db.apply(&user, add("local:a"))?;
        db.apply(&user, undo.clone())?;
        assert!(db.view(&user)?.edits.is_empty());
        db.apply(&user, add("local:a"))?;
        db.claim(&user)?.unwrap();
        db.apply(&user, undo)?;
        db.refresh(&user, remote.clone())?;
        assert!(db.claim(&user)?.is_none());
        remote.playlists[0].entries.push(entry("second"));
        db.refresh(&user, remote)?;
        assert_eq!(
            db.view(&user)?.library.playlists[0].entries,
            [entry("first")]
        );
        assert_eq!(
            db.claim(&user)?.unwrap().edit,
            Edit::Remove {
                playlist: "mix".into(),
                entry: entry("second")
            }
        );
        Ok(())
    }

    #[test]
    fn rejected_add_is_independent_of_a_later_phone_add() -> Result<()> {
        let mut db = Store::open(":memory:")?;
        let user = account();
        let mut remote = list();
        db.refresh(&user, remote.clone())?;
        db.apply(&user, add("local:a"))?;
        let claimed = db.claim(&user)?.unwrap();
        db.reject(&user, claimed.id, "Access lost".into())?;
        remote.playlists[0].entries.push(entry("phone"));
        db.refresh(&user, remote.clone())?;
        let view = db.view(&user)?;
        assert_eq!(view.library.playlists[0].entries.len(), 3);
        assert!(matches!(view.edits[0].status, Status::Rejected(_)));
        assert!(db.claim(&user)?.is_none());
        db.retry(&user, claimed.id)?;
        db.refresh(&user, remote.clone())?;
        assert_eq!(db.claim(&user)?.unwrap().edit, add("local:a"));
        db.apply(
            &user,
            Edit::Remove {
                playlist: "mix".into(),
                entry: entry("local:a"),
            },
        )?;
        db.reject(&user, claimed.id, "Access lost".into())?;
        assert!(db.view(&user)?.edits.is_empty());
        assert_eq!(db.view(&user)?.library, remote);
        Ok(())
    }

    #[test]
    fn rename_conflict_preserves_remote_removals_and_unrelated_likes() -> Result<()> {
        let mut db = Store::open(":memory:")?;
        let user = account();
        let mut remote = list();
        db.refresh(&user, remote.clone())?;
        let rename = Edit::Rename {
            playlist: "mix".into(),
            title: "Night Drive".into(),
        };
        db.apply(&user, rename.clone())?;
        db.apply(&user, like())?;
        remote.playlists[0].title = "Sunset".into();
        remote.playlists[0].entries.clear();
        db.refresh(&user, remote.clone())?;
        let view = db.view(&user)?;
        assert_eq!(view.edits[0].status, Status::Conflict("Sunset".into()));
        assert_eq!(view.library.playlists[0].title, "Night Drive");
        assert!(view.library.playlists[0].entries.is_empty());
        assert_eq!(db.claim(&user)?.unwrap().edit, like());
        remote.liked.push(song());
        db.refresh(&user, remote.clone())?;
        db.retry(&user, view.edits[0].id)?;
        assert_eq!(db.claim(&user)?.unwrap().edit, rename);
        db.reject(&user, view.edits[0].id, "Access lost".into())?;
        db.discard(&user, view.edits[0].id)?;
        assert_eq!(db.view(&user)?.library, remote);
        Ok(())
    }

    #[test]
    fn bad_snapshot_or_disk_full_rolls_back_snapshot_and_journal_together() -> Result<()> {
        let mut db = Store::open(":memory:")?;
        let user = account();
        let mut remote = list();
        db.refresh(&user, remote.clone())?;
        db.apply(&user, like())?;
        let mut broken = remote.clone();
        broken.playlists[0].entries.push(entry("first"));
        assert!(db.refresh(&user, broken).is_err());
        db.db.execute_batch("PRAGMA max_page_count = 8;")?;
        // Acknowledging the like would remove the journal row. The oversized
        // snapshot must roll that deletion back when SQLite cannot commit it.
        remote.liked.push(song());
        remote.playlists[0].title = "X".repeat(100_000);
        let failure = db.refresh(&user, remote).unwrap_err();
        assert_eq!(
            failure
                .downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error_code()),
            Some(rusqlite::ErrorCode::DiskFull)
        );
        let view = db.view(&user)?;
        assert_eq!(view.library.playlists, list().playlists);
        assert_eq!(view.library.liked, [song()]);
        assert_eq!(view.edits.len(), 1);
        let progress = Progress {
            index: Some(1),
            ..Default::default()
        };
        let huge = Track {
            title: "x".repeat(100_000).into(),
            ..song()
        };
        assert!(
            db.save_playback(&user, &progress, Some(&[song(), huge]), None)
                .is_err()
        );
        let playback = db.playback(&user)?;
        assert!(playback.progress.index.is_none() && playback.queue.is_empty());
        Ok(())
    }
}
