use super::*;
use metro_core::Manage;
use metro_youtube::{Feed, Item};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Discovery {
    pub items: Rc<Vec<Item>>,
    pub trail: Vec<(Feed, String, Rc<Vec<Item>>)>,
    pub query: String,
    pub suggestion_id: u64,
    pub due: Option<(Instant, String)>,
    pub local_suggestions: Vec<String>,
}

fn strings(lines: impl Iterator<Item = String>) -> slint::ModelRc<SharedString> {
    Rc::new(VecModel::from(
        lines.map(SharedString::from).collect::<Vec<_>>(),
    ))
    .into()
}

impl State {
    pub fn suggest(&mut self, ui: &AppWindow, query: &str) {
        self.discovery.suggestion_id += 1;
        self.discovery.due = None;
        let query = query.trim();
        let key = query.to_lowercase();
        self.discovery.local_suggestions.clear();
        if query.chars().count() >= 2 {
            // Suggestions bound work on the UI thread. Full library search runs on a worker.
            for t in self.recent.iter().chain(&self.view.library.songs).take(500) {
                if t.title.to_lowercase().contains(&key)
                    && !self
                        .discovery
                        .local_suggestions
                        .iter()
                        .any(|s| s == t.title.as_str())
                {
                    self.discovery.local_suggestions.push(t.title.to_string());
                    if self.discovery.local_suggestions.len() == 3 {
                        break;
                    }
                }
            }
            self.discovery.due = Some((
                Instant::now() + Duration::from_millis(350),
                query.to_owned(),
            ));
        }
        self.set_suggestions(ui, vec![]);
    }

    pub(super) fn set_suggestions(&self, ui: &AppWindow, online: Vec<String>) {
        let mut seen = HashSet::new();
        ui.set_suggestions(strings(
            self.discovery
                .local_suggestions
                .iter()
                .cloned()
                .chain(online)
                .filter(|s| seen.insert(s.to_lowercase()))
                .take(6),
        ));
    }

    pub(super) fn open_feed(&mut self, ui: &AppWindow, feed: Feed, title: String) {
        if matches!(feed, Feed::Browse(_)) {
            if let Page::Feed(prev, name) = &self.page
                && !matches!((prev,&feed),(Feed::Browse(a),Feed::Browse(b)) if a==b)
            {
                if self.discovery.trail.len() >= 6 {
                    self.discovery.trail.remove(0);
                }
                self.discovery.trail.push((
                    prev.clone(),
                    name.clone(),
                    self.discovery.items.clone(),
                ));
            }
        } else {
            self.discovery.trail.clear();
        }
        self.navigate(ui, Page::Feed(feed.clone(), title));
        self.searching = true;
        self.service.discover(feed, self.search_id);
        self.render(ui);
    }
    pub(super) fn feed_back(&mut self, ui: &AppWindow) {
        if let Some((feed, title, rows)) = self.discovery.trail.pop() {
            self.navigate(ui, Page::Feed(feed, title));
            self.discovery.items = rows;
            self.render(ui);
        } else {
            self.navigate(ui, Page::Songs);
        }
    }

    pub(super) fn home(&mut self, ui: &AppWindow) {
        if self.signed_in() && !self.expired {
            self.open_feed(ui, Feed::Home, "Made for you".into());
        } else {
            self.navigate(ui, Page::Home);
        }
    }

    pub(super) fn picks(&self) -> Vec<Track> {
        let mut seen = HashSet::new();
        self.recent
            .iter()
            .chain(&self.view.library.liked)
            .chain(&self.view.library.songs)
            .filter(|track| seen.insert(&track.id))
            .take(40)
            .cloned()
            .collect()
    }

    pub(super) fn manage(&mut self, ui: &AppWindow, action: Manage) {
        if self.signed_in() {
            if self.syncing || self.expired || self.login || !self.view.edits.is_empty() {
                self.notice(
                    ui,
                    "Finish signing in and syncing changes before editing playlists.",
                );
                return;
            }
            self.syncing = true;
            self.status(ui);
        }
        self.service.manage(action);
    }

    pub(super) fn swap(&mut self, ui: &AppWindow, i: usize, up: bool) {
        let Some(list) = self.playlist().filter(|p| p.editable) else {
            return;
        };
        let Some(idx) = i.checked_sub(usize::from(up)) else {
            return;
        };
        if let Some(pair) = list.entries.get(idx..).and_then(|v| v.get(..2)) {
            self.manage(
                ui,
                Manage::Swap {
                    playlist: list.id.clone(),
                    first: pair[0].id.clone(),
                    second: pair[1].id.clone(),
                },
            );
        }
    }
}
