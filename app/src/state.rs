use crate::{
    Action, AppWindow,
    artwork::Covers,
    demo,
    rows::{Catalog, List, Rows, count, time},
    service::{Command, Message, Service, Source},
};
use anyhow::Result;
use metro_audio::{Event, Player, Queue};
use metro_core::{Account, Edit, Entry, Playlist, Track};
use metro_library::{Pending, Progress, Status};
use metro_youtube::{Error as YoutubeError, Youtube};
use slint::{Model, SharedString, VecModel};
use std::{
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

mod discovery;
mod listening;
#[cfg(test)]
mod tests;
use metro_youtube::{Feed, Item};

enum Page {
    Home,
    Feed(Feed, String),
    Songs,
    Liked,
    Playlists,
    List(String),
    History,
    Search(String),
}

pub struct State {
    discovery: discovery::Discovery,
    listening: listening::Listening,
    service: Service,
    events: Receiver<Message>,
    view: Arc<Catalog>,
    art: Rc<Covers>,
    rows: Rc<Rows>,
    queued: Rc<Rows>,
    page: Page,
    local_results: Arc<Vec<Track>>,
    online_results: Rc<Vec<Track>>,
    recent: Vec<Track>,
    to_add: Option<Track>,
    choices: Vec<String>,
    queue: Queue,
    player: Player,
    playing: bool,
    loading: bool,
    resolved: bool,
    progress: Progress,
    queue_dirty: bool,
    recent_dirty: bool,
    save_due: Option<Instant>,
    stream_id: u64,
    search_id: u64,
    searching: bool,
    login: bool,
    syncing: bool,
    expired: bool,
    offline: bool,
    sync_again: bool,
    next_sync: Instant,
    hide_notice: Option<Instant>,
}

impl Drop for State {
    fn drop(&mut self) {
        // The service drains the writer after this final update, including
        // when the window closes between two timer ticks or a profile changes.
        if self.save_due.is_some() || self.resolved || self.queue_dirty || self.recent_dirty {
            self.checkpoint();
        }
    }
}

impl State {
    pub fn new(folder: PathBuf, user: Account, youtube: Youtube) -> Result<Self> {
        let (tx, events) = mpsc::channel();
        let art = Covers::start();
        let (service, playback) = Service::new(folder, user, youtube, tx)?;
        let mut player = Player::default();
        let mut queue = Queue::default();
        let progress = playback.progress;
        player.set_volume(progress.volume);
        if let Some(index) = progress.index {
            queue.replace(playback.queue, index);
        }
        let view = Arc::new(Catalog::default());
        Ok(Self {
            discovery: Default::default(),
            listening: Default::default(),
            service,
            events,
            rows: Rows::new(art.clone(), view.clone(), List::Songs),
            queued: Rows::new(art.clone(), view.clone(), List::Queue(queue.clone())),
            view,
            art,
            page: Page::Songs,
            local_results: Arc::default(),
            online_results: Rc::default(),
            recent: playback.recent,
            to_add: None,
            choices: vec![],
            queue,
            player,
            playing: false,
            loading: false,
            resolved: false,
            progress,
            queue_dirty: false,
            recent_dirty: false,
            save_due: None,
            stream_id: 0,
            search_id: 0,
            searching: false,
            login: false,
            syncing: false,
            expired: false,
            offline: false,
            sync_again: false,
            next_sync: Instant::now(),
            hide_notice: None,
        })
    }

    pub fn restore_controls(&self, ui: &AppWindow) {
        ui.set_playing(false);
        ui.set_loading(false);
        ui.set_quality(self.progress.quality.into());
        ui.set_autoplay(self.progress.autoplay);
        ui.set_repeat_mode(self.progress.repeat.into());
        ui.set_volume(self.progress.volume);
        self.show_position(ui);
    }

    fn show_position(&self, ui: &AppWindow) {
        ui.set_length(self.progress.duration as f32);
        ui.set_total(time(self.progress.duration.round() as u32).into());
        ui.set_position(self.progress.seconds as f32);
        ui.set_elapsed(time(self.progress.seconds as u32).into());
    }

    fn capture_position(&mut self) {
        if self.resolved {
            self.progress.seconds = self.player.position();
            if let Some(duration) = self.player.duration() {
                self.progress.duration = duration;
            }
        }
    }

    fn checkpoint(&mut self) {
        self.capture_position();
        self.progress.index = self.queue.index();
        self.service.send(Command::Save(
            self.progress.clone(),
            self.queue_dirty.then(|| self.queue.clone()),
            self.recent_dirty.then(|| self.recent.clone()),
        ));
        self.queue_dirty = false;
        self.recent_dirty = false;
        self.save_due = None;
    }

    fn signed_in(&self) -> bool {
        &self.service.user != demo::local()
    }

    pub fn notice(&mut self, ui: &AppWindow, text: impl ToString) {
        ui.set_notice(text.to_string().into());
        self.hide_notice = Some(Instant::now() + Duration::from_secs(5));
    }

    pub fn login_token(&mut self, ui: &AppWindow, token: &str) {
        if self.login || self.signed_in() && !self.expired {
            return;
        }
        match crate::login::token_credentials(token) {
            Ok(credentials) => {
                ui.set_auth_error(Default::default());
                ui.set_dialog(0);
                self.login = true;
                self.service.login(Some(credentials));
                self.status(ui);
            }
            Err(error) => ui.set_auth_error(error.to_string().into()),
        }
    }

    fn status(&self, ui: &AppWindow) {
        let n = self.view.edits.len();
        ui.set_busy(self.syncing || self.login);
        ui.set_signed_in(self.signed_in());
        ui.set_expired(self.expired);
        ui.set_account_label(
            if self.signed_in() {
                self.service.user.channel.clone()
            } else {
                "Sign in".into()
            }
            .into(),
        );
        let status = if self.login && self.signed_in() && !self.expired {
            "Signing out…".into()
        } else if self.login {
            "Signing in…".into()
        } else if self.syncing {
            "Syncing…".into()
        } else if !self.signed_in() {
            "Local library".into()
        } else if self.expired {
            if n > 0 {
                format!("{n} pending · Sign in")
            } else {
                "Sign in again".into()
            }
        } else if n > 0 {
            format!(
                "{} pending{}",
                n,
                if self.offline { " · Offline" } else { "" }
            )
        } else if self.offline {
            "Sync paused".into()
        } else {
            "YouTube Music".into()
        };
        ui.set_status(status.into());
        let mut issue = String::new();
        let mut conflict = false;
        if let Some(pending) = self.problem() {
            let title = match &pending.edit {
                Edit::Rename { title, .. } => title.as_str(),
                Edit::Like { track, .. } => track.title.as_str(),
                Edit::Add { entry, .. } | Edit::Remove { entry, .. } => entry.track.title.as_str(),
            };
            match &pending.status {
                Status::Rejected(reason) => issue = format!("{title} · {reason}"),
                Status::Conflict(remote) => {
                    conflict = true;
                    issue = format!("My name “{title}”  •  YouTube Music “{remote}”");
                }
                _ => (),
            }
        }
        ui.set_conflict(conflict);
        ui.set_issue(issue.into());
    }

    fn problem(&self) -> Option<&Pending> {
        self.view
            .edits
            .iter()
            .find(|p| matches!(p.status, Status::Rejected(_) | Status::Conflict(_)))
    }

    fn playlist(&self) -> Option<&Playlist> {
        let Page::List(id) = &self.page else {
            return None;
        };
        self.view.library.playlists.iter().find(|p| p.id == *id)
    }

    fn now_playing(&self, ui: &AppWindow) {
        let current = self.queue.current().map(|q| {
            let mut row = self.view.song(&q.track);
            row.art = self.art.get(&q.track.artwork).unwrap_or_default();
            row
        });
        ui.set_current(current.unwrap_or_default());
        ui.set_queue_index(self.queue.index().map_or(-1, |i| i as i32));
    }

    fn render_queue(&mut self, ui: &AppWindow) {
        self.queued = Rows::new(
            self.art.clone(),
            self.view.clone(),
            List::Queue(self.queue.clone()),
        );
        ui.set_queue(self.queued.clone().into());
        self.now_playing(ui);
    }

    pub fn render(&mut self, ui: &AppWindow) {
        let (page, heading, list) = match &self.page {
            Page::Home => (6, "Made for you".into(), List::History(self.picks())),
            Page::Feed(feed, title) => (
                match feed {
                    Feed::Home => 6,
                    Feed::Explore => 7,
                    Feed::Charts => 8,
                    Feed::Releases => 9,
                    Feed::Artists(_) => 10,
                    Feed::Albums(_) => 11,
                    Feed::Browse(_) | Feed::Radio(_) => 12,
                },
                title.clone(),
                List::Discover(self.discovery.items.clone()),
            ),
            Page::Songs => (0, "Library".into(), List::Songs),
            Page::Liked => (1, "Liked songs".into(), List::Liked),
            Page::Playlists => (2, "Playlists".into(), List::Playlists),
            Page::List(id) => {
                match self
                    .view
                    .library
                    .playlists
                    .iter()
                    .enumerate()
                    .find(|(_, p)| p.id == *id)
                {
                    Some((idx, p)) => (3, p.title.clone(), List::Playlist(idx)),
                    None => {
                        self.page = Page::Playlists;
                        (2, "Playlists".into(), List::Playlists)
                    }
                }
            }
            Page::History => (
                4,
                "Recently played".into(),
                List::History(self.recent.clone()),
            ),
            Page::Search(query) => (
                5,
                format!("Results for “{query}”"),
                List::Search(self.local_results.clone(), self.online_results.clone()),
            ),
        };
        self.rows = Rows::new(self.art.clone(), self.view.clone(), list);
        let can_play = match self.page {
            Page::Playlists => false,
            Page::Feed(..) => self
                .discovery
                .items
                .iter()
                .any(|item| item.song().is_some()),
            _ => self.rows.row_count() > 0,
        };
        ui.set_has_songs(can_play);
        let mut subheading = count(
            self.rows.row_count(),
            if page == 2 {
                "playlist"
            } else if page >= 7 || matches!(self.page, Page::Feed(..)) {
                "result"
            } else {
                "song"
            },
        );
        if matches!(self.page, Page::Home) {
            subheading = "Recent plays, favorites and local music".into();
        } else if matches!(self.page, Page::Feed(..)) && self.searching {
            subheading = "Loading YouTube Music…".into();
        } else if page == 5 && self.searching {
            subheading.push_str("  ·  Searching YouTube Music…");
        } else if page == 0 && !self.signed_in() {
            subheading.push_str("  ·  On this PC");
        } else if page == 3 && !self.playlist().is_some_and(|p| p.editable) {
            subheading.push_str("  ·  Read only");
        }
        ui.set_page(page);
        ui.set_heading(heading.into());
        ui.set_subheading(subheading.into());
        ui.set_editable(self.playlist().is_some_and(|p| p.editable));
        ui.set_empty_message(
            match page {
                1 => "Select the heart beside a song to save it here.",
                2 => "No saved playlists.",
                3 => "Use Add to playlist beside a song to put it here.",
                4 => "Play a song to see it here.",
                5 if self.searching => "Searching YouTube Music…",
                6..=12 if self.searching => "Loading YouTube Music…",
                6..=12 => "No results here. Check your connection and try Refresh.",
                5 => "No songs found. Try a different title or artist.",
                _ if self.syncing => "Loading your library…",
                _ => "No saved tracks. Search for a song or refresh your library.",
            }
            .into(),
        );
        ui.set_rows(self.rows.clone().into());
        self.render_queue(ui);
        self.status(ui);
    }

    fn navigate(&mut self, ui: &AppWindow, page: Page) {
        self.service.cancel_search();
        self.suggest(ui, "");
        self.discovery.items = Rc::default();
        if !matches!(page, Page::Feed(..)) {
            self.discovery.trail.clear();
        }
        self.page = page;
        self.local_results = Arc::default();
        self.online_results = Rc::default();
        self.search_id += 1;
        self.searching = false;
        ui.invoke_close_search();
        ui.invoke_reset_scroll();
        self.render(ui);
    }

    pub fn search(&mut self, ui: &AppWindow, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            self.navigate(ui, Page::Songs);
            return;
        }
        self.suggest(ui, "");
        self.discovery = discovery::Discovery {
            query: query.into(),
            suggestion_id: self.discovery.suggestion_id,
            ..Default::default()
        };
        self.page = Page::Search(query.into());
        self.search_id += 1;
        self.searching = true;
        self.local_results = Arc::default();
        self.online_results = Rc::default();
        self.service
            .search(query.to_owned(), self.search_id, self.view.clone());
        ui.invoke_reset_scroll();
        self.render(ui);
    }

    pub fn rename(&mut self, ui: &AppWindow, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let create = ui.get_dialog() == 5;
        ui.set_dialog(0);
        if create {
            self.manage(ui, metro_core::Manage::Create { title: name.into() });
            return;
        }
        if let Some(p) = self.playlist().filter(|p| p.editable && p.title != name) {
            self.service.send(Command::Edit(Edit::Rename {
                playlist: p.id.clone(),
                title: name.into(),
            }));
        }
    }

    fn like(&self, track: &Track) {
        self.service.send(Command::Edit(Edit::Like {
            track: track.clone(),
            liked: !self.view.liked.contains(&track.id),
        }));
    }

    pub fn act(&mut self, ui: &AppWindow, action: Action, i: usize) {
        if matches!(
            action,
            Action::QueueUp
                | Action::QueueDown
                | Action::QueueRemove
                | Action::Repeat
                | Action::Quality
                | Action::Enqueue
        ) {
            self.invalidate_preload();
        }
        match action {
            Action::Home => self.home(ui),
            Action::Explore => self.open_feed(ui, Feed::Explore, "Explore".into()),
            Action::Charts => self.open_feed(ui, Feed::Charts, "Trending and charts".into()),
            Action::Releases => self.open_feed(ui, Feed::Releases, "New releases".into()),
            Action::Back => self.feed_back(ui),
            Action::Filter => {
                let q = self.discovery.query.clone();
                match i {
                    1 => self.open_feed(ui, Feed::Artists(q.clone()), format!("Artists · {q}")),
                    2 => self.open_feed(ui, Feed::Albums(q.clone()), format!("Albums · {q}")),
                    _ => self.search(ui, &q),
                }
            }
            Action::PlaylistUp | Action::PlaylistDown => {
                self.swap(ui, i, action == Action::PlaylistUp)
            }
            Action::DeletePlaylist => {
                if let Some(p) = self.playlist().filter(|p| p.editable) {
                    self.manage(
                        ui,
                        metro_core::Manage::Delete {
                            playlist: p.id.clone(),
                        },
                    );
                }
            }
            Action::Quality => {
                self.progress.quality = i.min(2) as u8;
                ui.set_quality(self.progress.quality.into());
                self.save_due = Some(Instant::now());
                self.notice(ui, "Quality will apply to the next stream.");
            }
            Action::Autoplay => {
                self.progress.autoplay = !self.progress.autoplay;
                ui.set_autoplay(self.progress.autoplay);
                self.save_due = Some(Instant::now());
            }
            Action::LyricSeek => {
                if let Some(line) = self.listening.lines.get(i) {
                    self.seek(ui, line.ms as f32 / 1000.);
                }
            }
            Action::Radio => {
                if let Some(q) = self.queue.current() {
                    self.open_feed(
                        ui,
                        Feed::Radio(q.track.id.to_string()),
                        format!("{} radio", q.track.title),
                    );
                }
            }
            Action::Library => self.navigate(ui, Page::Songs),
            Action::Liked => self.navigate(ui, Page::Liked),
            Action::Playlists => self.navigate(ui, Page::Playlists),
            Action::History => self.navigate(ui, Page::History),
            Action::ClearHistory if matches!(self.page, Page::History) => {
                self.recent.clear();
                self.recent_dirty = true;
                ui.invoke_reset_scroll();
                self.render(ui);
            }
            Action::Files if !self.signed_in() => {
                if let Some(paths) = rfd::FileDialog::new()
                    .add_filter(
                        "Audio",
                        &["wav", "mp3", "m4a", "mp4", "webm", "flac", "ogg"],
                    )
                    .pick_files()
                {
                    self.navigate(ui, Page::Songs);
                    self.service.send(Command::Import(paths));
                }
            }
            Action::OpenMusicBrowser => {
                ui.set_auth_error(Default::default());
                ui.set_dialog(8);
                if let Err(error) = metro_platform::open_music_in_browser() {
                    ui.set_auth_error(error.to_string().into());
                }
            }
            Action::Account | Action::Reauthorize if !self.login => {
                self.login = true;
                if self.signed_in() && action == Action::Account {
                    self.service.sign_out();
                } else {
                    ui.set_auth_error(Default::default());
                    self.service.login(None);
                }
                self.status(ui);
            }
            Action::Refresh => {
                if let Page::Feed(feed, title) = &self.page {
                    self.open_feed(ui, feed.clone(), title.clone());
                } else if self.expired {
                    ui.set_dialog(3);
                } else if self.signed_in() {
                    self.refresh(ui);
                } else {
                    self.service.send(Command::Read);
                    self.notice(ui, "Local library refreshed");
                }
            }
            Action::Pick if matches!(self.page, Page::Playlists) => {
                if let Some(p) = self.view.library.playlists.get(i) {
                    self.navigate(ui, Page::List(p.id.clone()));
                }
            }
            Action::Pick if matches!(self.page, Page::Feed(..)) && self.rows.track(i).is_none() => {
                if let Some(Item::Collection { id, title, .. }) = self.discovery.items.get(i) {
                    self.open_feed(ui, Feed::Browse(id.clone()), title.clone());
                }
            }
            Action::Pick | Action::Shuffle | Action::PlayAll
                if action != Action::Pick || self.rows.track(i).is_some() =>
            {
                let mut tracks = self.rows.tracks();
                if action == Action::Shuffle {
                    fastrand::shuffle(&mut tracks);
                }
                if tracks.is_empty() {
                    return;
                }
                let index = if action == Action::Pick && matches!(self.page, Page::Feed(..)) {
                    self.discovery
                        .items
                        .iter()
                        .take(i)
                        .filter(|item| item.song().is_some())
                        .count()
                } else {
                    i
                };
                self.queue.replace(tracks, index);
                self.queue_dirty = true;
                self.play(ui);
            }
            Action::Like => {
                if let Some(t) = self.rows.track(i) {
                    self.like(t);
                }
            }
            Action::CurrentLike => {
                if let Some(q) = self.queue.current() {
                    self.like(&q.track);
                }
            }
            Action::Remove => {
                if let Some(p) = self.playlist().filter(|p| p.editable)
                    && let Some(entry) = p.entries.get(i)
                {
                    self.service.send(Command::Edit(Edit::Remove {
                        playlist: p.id.clone(),
                        entry: entry.clone(),
                    }));
                }
            }
            Action::Add => {
                self.to_add = self.rows.track(i).cloned();
                let (ids, names): (Vec<_>, Vec<SharedString>) = self
                    .view
                    .library
                    .playlists
                    .iter()
                    .filter(|p| p.editable)
                    .map(|p| (p.id.clone(), p.title.as_str().into()))
                    .unzip();
                self.choices = ids;
                if self.choices.is_empty() {
                    self.notice(ui, "No editable playlists in this account.");
                    return;
                }
                ui.set_choices(Rc::new(VecModel::from(names)).into());
                ui.set_dialog(1);
            }
            Action::AddTo => {
                if let (Some(track), Some(id)) = (self.to_add.take(), self.choices.get(i)) {
                    let entry = Entry {
                        id: format!("local:{:032x}", fastrand::u128(..)),
                        track,
                    };
                    self.service.send(Command::Edit(Edit::Add {
                        playlist: id.clone(),
                        entry,
                    }));
                }
            }
            Action::Enqueue => {
                if let Some(t) = self.rows.track(i) {
                    self.queue.push(t.clone());
                    self.queue_dirty = true;
                    if self.queue.entries().len() == 1 {
                        self.reset_position(ui);
                    }
                    self.render_queue(ui);
                    self.notice(ui, "Added to queue");
                }
            }
            Action::QueuePlay => {
                self.queue.select(i);
                self.play(ui);
            }
            Action::QueueUp | Action::QueueDown => {
                let to = if action == Action::QueueUp {
                    i.saturating_sub(1)
                } else {
                    i + 1
                };
                self.queue.move_to(i, to);
                self.queue_dirty = true;
                self.render_queue(ui);
            }
            Action::QueueRemove => {
                self.queue_dirty = true;
                if self.queue.remove(i) {
                    if self.playing {
                        self.play(ui);
                    } else {
                        self.stop(ui);
                        self.render_queue(ui);
                    }
                } else {
                    self.render_queue(ui);
                }
            }
            Action::ClearQueue => {
                self.queue.clear();
                self.queue_dirty = true;
                self.stop(ui);
                self.render_queue(ui);
            }
            Action::Toggle => {
                if self.queue.current().is_none() {
                    if ui.get_has_songs() {
                        self.queue.replace(self.rows.tracks(), 0);
                        self.queue_dirty = true;
                        self.play(ui);
                    }
                } else if self.loading {
                    self.suspend(ui);
                } else if self.playing {
                    self.player.pause();
                    self.playing = false;
                    self.save_due = Some(Instant::now());
                } else if self.resolved {
                    self.player.resume();
                    self.playing = true;
                } else {
                    self.start_current(ui);
                }
                ui.set_playing(self.playing);
            }
            Action::Previous => {
                if self.progress.seconds > 3. {
                    self.seek(ui, 0.);
                } else {
                    self.queue.previous();
                    self.play(ui);
                }
            }
            Action::Next => self.next(ui, false),
            Action::Repeat => {
                self.progress.repeat = (self.progress.repeat + 1) % 3;
                self.save_due = Some(Instant::now());
                ui.set_repeat_mode(self.progress.repeat.into());
                self.notice(
                    ui,
                    ["Repeat off", "Repeat queue", "Repeat one"][self.progress.repeat as usize],
                );
            }
            Action::Mute => {
                let vol = self.player.volume();
                let new = if vol == 0. { self.progress.unmuted } else { 0. };
                self.volume(new);
                ui.set_volume(new);
            }
            Action::Retry | Action::Discard => {
                if let Some(p) = self.problem() {
                    self.service.send(if action == Action::Retry {
                        Command::Retry(p.id)
                    } else {
                        Command::Discard(p.id)
                    });
                }
            }
            _ => (),
        }
    }

    pub fn seek(&mut self, ui: &AppWindow, seconds: f32) {
        if seconds.is_finite() && self.queue.current().is_some() {
            self.progress.seconds =
                (seconds as f64).clamp(0., (self.progress.duration - 0.05).max(0.));
            self.listening.preload = None;
            self.listening.preload_id += 1;
            self.player.seek(self.progress.seconds);
            self.show_position(ui);
            self.save_due = Some(Instant::now());
        }
    }
    pub fn volume(&mut self, value: f32) {
        self.player.set_volume(value);
        self.progress.volume = self.player.volume();
        if self.progress.volume > 0. {
            self.progress.unmuted = self.progress.volume;
        }
        self.save_due = Some(Instant::now() + Duration::from_millis(500));
    }

    fn suspend(&mut self, ui: &AppWindow) {
        self.service.cancel_resolution();
        self.stream_id += 1;
        self.player.stop();
        self.listening.preload = None;
        self.listening.preload_id += 1;
        self.listening.waiting = false;
        self.resolved = false;
        self.playing = false;
        self.loading = false;
        ui.set_playing(false);
        ui.set_loading(false);
        self.show_position(ui);
        self.save_due = Some(Instant::now());
    }

    fn reset_position(&mut self, ui: &AppWindow) {
        self.progress.seconds = 0.;
        self.progress.duration = self.queue.current().map_or(0., |q| q.track.duration as f64);
        self.show_position(ui);
    }

    fn stop(&mut self, ui: &AppWindow) {
        self.suspend(ui);
        self.reset_position(ui);
    }

    fn play(&mut self, ui: &AppWindow) {
        self.stop(ui);
        self.start_current(ui);
    }

    fn start_current(&mut self, ui: &AppWindow) {
        if let Some(q) = self.queue.current() {
            self.loading = true;
            self.playing = true;
            ui.set_loading(true);
            ui.set_playing(true);
            self.service
                .resolve(q.track.clone(), self.stream_id, None, self.progress.quality);
        }
        if self.queue_dirty {
            self.render_queue(ui);
        } else {
            self.now_playing(ui);
        }
    }

    fn next(&mut self, ui: &AppWindow, ended: bool) {
        if (ended && self.progress.repeat == 2) || self.queue.advance() {
            self.play(ui);
        } else if self.progress.repeat == 1 {
            self.queue.select(0);
            self.play(ui);
        } else if ended {
            self.stop(ui);
        } else {
            self.notice(ui, "End of queue");
        }
    }

    fn refresh(&mut self, ui: &AppWindow) {
        if !self.signed_in() || self.login || self.expired {
            return;
        }
        if self.syncing {
            self.sync_again = true;
            return;
        }
        self.syncing = true;
        self.service.refresh();
        self.status(ui);
    }

    fn switch_profile(&mut self, ui: &AppWindow, user: Account, client: Youtube) -> Result<()> {
        *self = State::new(self.service.folder.clone(), user, client)?;
        ui.set_show_queue(false);
        ui.set_show_lyrics(false);
        ui.set_lines(Default::default());
        self.restore_controls(ui);
        ui.set_notice("".into());
        ui.set_dialog(0);
        self.navigate(ui, Page::Songs);
        Ok(())
    }

    fn handle(&mut self, ui: &AppWindow, msg: Message) -> Result<()> {
        match msg {
            Message::PlaybackError(err) => return Err(err),
            Message::Discovery(id, result) if id == self.search_id => {
                self.searching = false;
                self.discovery.items = Rc::new(result.unwrap_or_else(|err| {
                    self.notice(ui, err);
                    vec![]
                }));
                self.render(ui);
            }
            Message::Suggestions(id, labels) if id == self.discovery.suggestion_id => {
                self.set_suggestions(ui, labels)
            }
            Message::Managed(result) => {
                self.syncing = false;
                self.service.send(Command::Read);
                if std::mem::take(&mut self.sync_again) {
                    self.next_sync = Instant::now() + Duration::from_secs(1);
                }
                self.status(ui);
                result?;
                self.notice(ui, "Playlist updated");
            }
            Message::Preload(g, id, Ok(source))
                if g == self.listening.preload_id && Some(id) == self.listening.preload =>
            {
                match source {
                    Source::Local(path) => self.player.prepare_next(path, None),
                    Source::Remote(url, ua) => self.player.prepare_next(url, Some(ua)),
                }
            }
            Message::Radio(id, result) if id == self.stream_id => {
                self.listening.fetching = false;
                self.received_radio(ui, result);
            }
            Message::Lyrics(id, result) if self.listening.lyrics_for == Some(id) => match result {
                Ok(lines) => {
                    ui.set_lines(
                        Rc::new(VecModel::from(
                            lines
                                .iter()
                                .map(|l| SharedString::from(l.text.as_str()))
                                .collect::<Vec<_>>(),
                        ))
                        .into(),
                    );
                    self.listening.lines = lines;
                    ui.set_lyrics_status("".into());
                }
                Err(e) => ui.set_lyrics_status(e.to_string().into()),
            },
            Message::Snapshot(result, changed) => {
                self.view = result?;
                self.render(ui);
                if changed && self.signed_in() {
                    self.refresh(ui);
                }
            }
            Message::Session(result) => {
                self.login = false;
                self.status(ui);
                let (user, client) = match result {
                    Ok(Some(session)) => session,
                    Ok(None) => {
                        ui.set_dialog(3);
                        return Ok(());
                    }
                    Err(error) => {
                        ui.set_auth_error(error.to_string().into());
                        ui.set_dialog(3);
                        return Ok(());
                    }
                };
                if user == self.service.user {
                    // An expired session can be renewed without replacing the
                    // current queue, search, pending edits or active decoder.
                    self.service.youtube = client;
                    self.expired = false;
                    self.refresh(ui);
                } else {
                    self.switch_profile(ui, user, client)?;
                }
            }
            Message::SignedOut(result) => {
                self.login = false;
                self.status(ui);
                result?;
                self.switch_profile(ui, demo::local().clone(), Youtube::new(None)?)?;
            }
            Message::Sync(result) => {
                self.syncing = false;
                self.expired = matches!(
                    result
                        .as_ref()
                        .err()
                        .and_then(|err| err.downcast_ref::<YoutubeError>()),
                    Some(YoutubeError::Unauthorized)
                );
                self.offline = result.is_err() && !self.expired;
                let retry = std::mem::take(&mut self.sync_again);
                self.next_sync = Instant::now()
                    + Duration::from_secs(if retry {
                        1
                    } else if self.offline || !self.view.edits.is_empty() {
                        30
                    } else {
                        300
                    });
                self.service.send(Command::Read);
                self.status(ui);
                result?;
            }
            Message::LocalSearch(id, tracks) if id == self.search_id => {
                self.local_results = tracks;
                self.render(ui);
            }
            Message::Search(id, result) if id == self.search_id => {
                self.searching = false;
                match result {
                    Ok(tracks) => self.online_results = Rc::new(tracks),
                    Err(e) => self.notice(ui, e),
                }
                self.render(ui);
            }
            Message::Stream(id, source) if id == self.stream_id => {
                match source {
                    Ok(Source::Local(path)) => self.player.play_at(path, self.progress.seconds),
                    Ok(Source::Remote(url, ua)) => {
                        self.player.play_remote_at(url, ua, self.progress.seconds)
                    }
                    Err(e) => {
                        self.suspend(ui);
                        return Err(e);
                    }
                }
                self.resolved = true;
            }
            _ => (),
        }
        Ok(())
    }

    pub fn tick(&mut self, ui: &AppWindow) {
        if let Some((when, _)) = &self.discovery.due
            && Instant::now() >= *when
            && let Some((_, query)) = self.discovery.due.take()
        {
            self.service.suggest(query, self.discovery.suggestion_id);
        }
        if self.hide_notice.is_some_and(|end| Instant::now() >= end) {
            self.hide_notice = None;
            ui.set_notice("".into());
        }
        while let Ok(msg) = self.events.try_recv() {
            if let Err(error) = self.handle(ui, msg) {
                self.notice(ui, error);
            }
        }
        if self.signed_in()
            && !self.expired
            && !self.syncing
            && !self.login
            && Instant::now() >= self.next_sync
        {
            self.refresh(ui);
        }
        if self.art.drain(&[&self.rows, &self.queued]) {
            self.now_playing(ui);
        }
        // poll() releases a failed session. Keep its last rendered offset for retry.
        self.capture_position();
        while let Some(event) = self.player.poll() {
            match event {
                Event::Started | Event::Transition => {
                    if matches!(event, Event::Transition) {
                        self.transitioned(ui);
                    }
                    if self.loading
                        && let Some(q) = self.queue.current()
                    {
                        self.recent.retain(|t| t.id != q.track.id);
                        self.recent.insert(0, q.track.clone());
                        self.recent.truncate(150);
                        self.recent_dirty = true;
                        if matches!(self.page, Page::History | Page::Home) {
                            self.render(ui);
                        }
                    }
                    self.loading = false;
                    ui.set_loading(false);
                }
                Event::Ended
                    if self.listening.fetching
                        && self.listening.radio == Some(self.stream_id)
                        && self.successor().is_none()
                        && self.progress.autoplay =>
                {
                    self.listening.waiting = true;
                    self.loading = true;
                    self.resolved = false;
                    ui.set_loading(true);
                }
                Event::Ended => self.next(ui, true),
                Event::Error(message) => {
                    self.suspend(ui);
                    self.notice(ui, message);
                }
            }
        }
        self.update_listening(ui);
        if self.queue_dirty
            || self.recent_dirty
            || self.save_due.is_some_and(|due| Instant::now() >= due)
        {
            self.checkpoint();
        }
        if self.playing && self.save_due.is_none() {
            self.save_due = Some(Instant::now() + Duration::from_secs(15));
        }
        if !ui.get_seeking() {
            let position = self.progress.seconds as f32;
            let duration = self.progress.duration as f32;
            if ui.get_length() != duration {
                ui.set_length(duration);
                ui.set_total(time(duration.round() as u32).into());
            }
            let previous = ui.get_position();
            if previous != position {
                if previous as u32 != position as u32 {
                    ui.set_elapsed(time(position as u32).into());
                }
                ui.set_position(position);
            }
        }
    }
}
