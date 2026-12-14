use super::*;

#[derive(Default)]
pub(super) struct Listening {
    pub preload: Option<u64>,
    pub preload_id: u64,
    pub radio: Option<u64>,
    pub waiting: bool,
    pub fetching: bool,
    pub lyrics_for: Option<u64>,
    pub lines: Vec<crate::lyrics::Line>,
}

impl State {
    pub(super) fn invalidate_preload(&mut self) {
        self.listening.preload = None;
        self.listening.preload_id += 1;
        self.player.invalidate_next();
    }

    pub(super) fn successor(&self) -> Option<usize> {
        let i = self.queue.index()?;
        if self.progress.repeat == 2 {
            Some(i)
        } else if i + 1 < self.queue.entries().len() {
            Some(i + 1)
        } else if self.progress.repeat == 1 {
            Some(0)
        } else {
            None
        }
    }

    pub(super) fn update_listening(&mut self, ui: &AppWindow) {
        if ui.get_show_lyrics() {
            let id = self.queue.current().map(|q| q.id);
            if id != self.listening.lyrics_for {
                self.listening.lyrics_for = id;
                self.listening.lines.clear();
                ui.set_lines(Default::default());
                ui.set_lyric_line(-1);
                if let Some(q) = self.queue.current() {
                    ui.set_lyrics_status("Looking for timed lyrics…".into());
                    self.service.lyrics(q.track.clone(), q.id);
                } else {
                    ui.set_lyrics_status("Choose a song first.".into());
                }
            }
            if !self.listening.lines.is_empty() {
                let line = crate::lyrics::active(&self.listening.lines, self.progress.seconds);
                if ui.get_lyric_line() != line {
                    ui.set_lyric_line(line);
                }
            }
        }
        if !self.playing || !self.resolved || self.loading {
            return;
        }
        if let Some(i) = self.successor() {
            if self.progress.duration - self.progress.seconds > 25.0 {
                return;
            }
            let q = &self.queue.entries()[i];
            if self.listening.preload.is_none() {
                self.listening.preload = Some(q.id);
                self.service.resolve(
                    q.track.clone(),
                    self.listening.preload_id,
                    Some(q.id),
                    self.progress.quality,
                );
            }
        } else if self.progress.autoplay
            && self.progress.duration - self.progress.seconds < 45.
            && self.listening.radio != Some(self.stream_id)
            && let Some(q) = self.queue.current()
            && !q.track.id.starts_with("sample:")
            && !q.track.id.starts_with("file:")
        {
            self.listening.radio = Some(self.stream_id);
            self.listening.fetching = true;
            self.service.radio(q.track.id.to_string(), self.stream_id);
        }
    }

    pub(super) fn transitioned(&mut self, ui: &AppWindow) {
        let Some(i) = self
            .successor()
            .filter(|&i| Some(self.queue.entries()[i].id) == self.listening.preload)
        else {
            self.next(ui, true);
            return;
        };
        self.queue.select(i);
        self.stream_id += 1;
        self.listening.preload = None;
        self.listening.preload_id += 1;
        self.progress.duration = self
            .player
            .duration()
            .unwrap_or(self.queue.entries()[i].track.duration as f64);
        self.progress.seconds = self.player.position();
        self.loading = true;
        self.show_position(ui);
        self.now_playing(ui);
    }

    pub(super) fn received_radio(&mut self, ui: &AppWindow, result: Result<Vec<Track>>) {
        let waiting = std::mem::take(&mut self.listening.waiting);
        let mut added = 0;
        if self.progress.autoplay && self.successor().is_none() {
            let mut seen: std::collections::HashSet<_> = self
                .queue
                .entries()
                .iter()
                .map(|q| q.track.id.clone())
                .collect();
            for track in result
                .unwrap_or_default()
                .into_iter()
                .filter(|t| seen.insert(t.id.clone()))
                .take(20)
            {
                self.queue.push(track);
                added += 1;
            }
            if added > 0 {
                self.queue_dirty = true;
                self.render_queue(ui);
            } else {
                self.notice(ui, "No more radio recommendations available.");
            }
        }
        if waiting {
            self.next(ui, true);
        }
    }
}
