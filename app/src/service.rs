use crate::{demo, rows::Catalog};
use anyhow::{Result, ensure};
use metro_audio::Queue;
use metro_core::{Account, Edit, Track};
use metro_library::{Playback, Progress, Store};
use metro_platform::Session;
use metro_youtube::{Error, Youtube};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
    },
    thread,
};

pub enum Command {
    Read,
    Save(Progress, Option<Queue>, Option<Vec<Track>>),
    Edit(Edit),
    Retry(i64),
    Discard(i64),
    Import(Vec<PathBuf>),
    SignOut,
}

pub enum Source {
    Local(String),
    Remote(String, &'static str),
}

pub enum Message {
    Snapshot(Result<Arc<Catalog>>, bool),
    PlaybackError(anyhow::Error),
    Session(Result<Option<(Account, Youtube)>>),
    SignedOut(Result<()>),
    Sync(Result<()>),
    LocalSearch(u64, Arc<Vec<Track>>),
    Search(u64, Result<Vec<Track>>),
    Stream(u64, Result<Source>),
}

pub struct Service {
    pub user: Account,
    pub youtube: Youtube,
    pub sender: Sender<Message>,
    pub folder: PathBuf,
    db: Option<Sender<Command>>,
    writer: Option<thread::JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
    syncing: Option<Youtube>,
    resolving: Option<Youtube>,
    searching: Option<Youtube>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.cancel_sync();
        self.youtube.cancel();
        self.cancel_resolution();
        self.cancel_search();
        self.db.take();
        // Drain committed user actions before the process exits. Network I/O runs separately.
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

impl Service {
    pub fn new(
        folder: PathBuf,
        user: Account,
        youtube: Youtube,
        sender: Sender<Message>,
    ) -> Result<(Self, Playback)> {
        let mut store = Store::open(folder.join("library.sqlite3"))?;
        if user == demo::local() {
            store.seed(&user, demo::library())?;
        }
        let playback = store.playback(&user).unwrap_or_else(|err| {
            let _ = sender.send(Message::PlaybackError(
                err.context("Could not restore playback"),
            ));
            Playback::default()
        });
        let (tx, rx) = mpsc::channel();
        let mut result = Self {
            folder: folder.clone(),
            sender: sender.clone(),
            user: user.clone(),
            youtube,
            cancelled: Arc::new(AtomicBool::new(false)),
            syncing: None,
            resolving: None,
            searching: None,
            db: Some(tx),
            writer: None,
        };
        let writer = thread::spawn(move || {
            let mut unsaved_queue = None;
            let mut unsaved_recent = None;
            for cmd in rx {
                if let Command::Save(progress, queue, recent) = cmd {
                    // Keep failed changes for the next checkpoint. A position-only
                    // write must never attach a new index to an older ordering.
                    if let Some(queue) = queue {
                        unsaved_queue = Some(
                            queue
                                .entries()
                                .iter()
                                .map(|q| q.track.clone())
                                .collect::<Vec<_>>(),
                        );
                    }
                    if recent.is_some() {
                        unsaved_recent = recent;
                    }
                    match store.save_playback(
                        &user,
                        &progress,
                        unsaved_queue.as_deref(),
                        unsaved_recent.as_deref(),
                    ) {
                        Ok(()) => {
                            unsaved_queue = None;
                            unsaved_recent = None;
                        }
                        Err(err) => {
                            let _ = sender.send(Message::PlaybackError(
                                err.context("Could not save playback"),
                            ));
                        }
                    }
                    continue;
                }
                if matches!(cmd, Command::SignOut) {
                    let _ = sender.send(Message::SignedOut(metro_platform::forget(&folder)));
                    continue;
                }
                let changed = !matches!(cmd, Command::Read);
                let result = update(&mut store, &user, cmd)
                    .and_then(|_| store.view(&user))
                    .map(|view| Arc::new(Catalog::from(view)));
                let _ = sender.send(Message::Snapshot(result, changed));
            }
        });
        result.writer = Some(writer);
        result.send(Command::Read);
        Ok((result, playback))
    }

    pub fn send(&self, cmd: Command) {
        if let Some(db) = self.db.as_ref() {
            let _ = db.send(cmd);
        }
    }

    pub fn login(&self) {
        let (folder, tx) = (self.folder.clone(), self.sender.clone());
        let expected = (self.user != demo::local()).then(|| self.user.clone());
        thread::spawn(move || {
            let result = (|| {
                let Some(credentials) = metro_platform::sign_in(&folder)? else {
                    return Ok(None);
                };
                let client = Youtube::new(Some(credentials.clone()))?;
                let account = client.account()?;
                ensure!(account != demo::local(), "Invalid account");
                ensure!(
                    expected.as_ref().is_none_or(|user| user == &account),
                    "Choose the original account and channel to resume sync. Sign out first to switch profiles."
                );
                metro_platform::remember(
                    &folder,
                    &Session {
                        account: account.clone(),
                        credentials,
                    },
                )?;
                Ok(Some((account, client)))
            })();
            let _ = tx.send(Message::Session(result));
        });
    }

    fn cancel_sync(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(request) = self.syncing.take() {
            request.cancel();
        }
    }

    pub fn sign_out(&mut self) {
        self.cancel_sync();
        self.send(Command::SignOut);
    }

    pub fn refresh(&mut self) {
        self.cancelled = Arc::new(AtomicBool::new(false));
        let (user, client, cancel, tx, folder) = (
            self.user.clone(),
            self.youtube.request_scope(),
            self.cancelled.clone(),
            self.sender.clone(),
            self.folder.clone(),
        );
        self.syncing = Some(client.clone());
        thread::spawn(move || {
            let result = sync(&folder, &user, &client, &cancel);
            let _ = tx.send(Message::Sync(result));
        });
    }

    pub fn cancel_resolution(&mut self) {
        if let Some(request) = self.resolving.take() {
            request.cancel();
        }
    }

    pub fn resolve(&mut self, track: Track, generation: u64) {
        self.cancel_resolution();
        let (folder, client, sender, local) = (
            self.folder.clone(),
            self.youtube.request_scope(),
            self.sender.clone(),
            self.user == demo::local(),
        );
        self.resolving = Some(client.clone());
        thread::spawn(move || {
            let result = if let Some(path) = track.id.strip_prefix("file:").filter(|_| local) {
                Ok(Source::Local(path.to_owned()))
            } else if let Some(idx) = track
                .id
                .strip_prefix("sample:")
                .and_then(|s| s.parse().ok())
                .filter(|_| local)
            {
                demo::render(&folder, idx).map(Source::Local)
            } else {
                client
                    .stream_with_agent(&track.id)
                    .map(|(url, ua)| Source::Remote(url, ua))
                    .map_err(Into::into)
            };
            let _ = sender.send(Message::Stream(generation, result));
        });
    }

    pub fn cancel_search(&mut self) {
        if let Some(request) = self.searching.take() {
            request.cancel();
        }
    }

    pub fn search(&mut self, query: String, generation: u64, catalog: Arc<Catalog>) {
        self.cancel_search();
        let (client, sender) = (self.youtube.request_scope(), self.sender.clone());
        self.searching = Some(client.clone());
        thread::spawn(move || {
            let local = Arc::new(catalog.search(&query));
            drop(catalog);
            if sender
                .send(Message::LocalSearch(generation, local.clone()))
                .is_err()
            {
                return;
            }
            let results = client.search(&query).map(|tracks| {
                let mut seen: HashSet<_> = local.iter().map(|t| t.id.clone()).collect();
                tracks
                    .into_iter()
                    .filter(|t| seen.insert(t.id.clone()))
                    .collect()
            });
            let _ = sender.send(Message::Search(generation, results.map_err(Into::into)));
        });
    }
}

fn update(store: &mut Store, user: &Account, cmd: Command) -> Result<()> {
    match cmd {
        Command::Edit(edit) if user == &demo::local() => store.apply_local(user, edit),
        Command::Edit(edit) => store.apply(user, edit),
        Command::Retry(id) => store.retry(user, id),
        Command::Discard(id) => store.discard(user, id),
        Command::Import(paths) => {
            ensure!(*user == demo::local(), "Open files in the local profile.");
            let mut library = store.view(user)?.library;
            let mut known: HashSet<_> = library.songs.iter().map(|t| t.id.clone()).collect();
            let mut imported = Vec::new();
            for path in paths {
                let id = format!("file:{}", path.display());
                if !path.is_file() || !known.insert(id.clone()) {
                    continue;
                }
                let title = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let (artist, title) = title.split_once(" - ").unwrap_or(("Local file", &title));
                imported.push(Track {
                    id,
                    title: title.into(),
                    artist: artist.into(),
                    ..Track::default()
                });
            }
            imported.append(&mut library.songs);
            library.songs = imported;
            store.refresh(user, library)
        }
        Command::Read | Command::SignOut | Command::Save(..) => Ok(()),
    }
}

fn sync(folder: &Path, user: &Account, client: &Youtube, cancel: &AtomicBool) -> Result<()> {
    ensure!(
        *user != demo::local() && client.account()? == *user,
        Error::Unauthorized
    );
    let mut store = Store::open(folder.join("library.sqlite3"))?;
    // A complete snapshot is required even after a crash or lost HTTP response.
    let mut readback = true;
    while !cancel.load(Ordering::Acquire) {
        if readback {
            let remote = client.library()?;
            if cancel.load(Ordering::Acquire) {
                break;
            }
            store.refresh(user, remote)?;
        }
        let Some(item) = store.claim(user)? else {
            break;
        };
        if cancel.load(Ordering::Acquire) {
            break;
        }
        match client.apply(&item.edit) {
            Err(Error::Rejected(reason)) => {
                store.reject(user, item.id, reason)?;
                readback = false;
            }
            Err(error) => return Err(error.into()),
            Ok(()) => readback = true,
        }
    }
    Ok(())
}
