//! Native playback and the active play queue.
mod decode;
mod mp4;
mod output;
mod queue;
mod range;
pub use queue::{Queue, QueueEntry};

use anyhow::{Result, ensure};
use decode::Audio;
use output::Output;
use range::RangeReader;
use std::{
    fs::File,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::Duration,
};
use symphonia::core::io::MediaSource;

#[derive(Debug)]
pub enum Event {
    Started,
    Ended,
    Error(String),
}

enum Source {
    Local(String),
    Remote { url: String, agent: Option<String> },
}

/// One budget per interruption. Keep cancellation responsive during backoff,
/// including when both playback workers have been superseded.
#[derive(Default)]
struct Retries(usize);

impl Retries {
    fn wait(&mut self, cancelled: &AtomicBool) -> bool {
        const DELAYS_MS: [u64; 3] = [200, 600, 1600];
        let Some(&delay) = DELAYS_MS.get(self.0) else {
            return false;
        };
        self.0 += 1;
        for _ in 0..delay / 25 {
            if cancelled.load(Relaxed) {
                return false;
            }
            thread::sleep(Duration::from_millis(25));
        }
        !cancelled.load(Relaxed)
    }
}

struct Session {
    source: Arc<Source>,
    cancelled: Arc<AtomicBool>,
    paused: AtomicBool,
    volume: AtomicU32,
    position: AtomicU64,
    duration: AtomicU64,
    started: AtomicBool,
    underruns: AtomicU64,
}

impl Session {
    fn position(&self) -> f64 {
        f64::from_bits(self.position.load(Relaxed))
    }

    fn run(self: &Arc<Self>) -> Result<()> {
        let mut retries = Retries::default();
        while !self.cancelled.load(Relaxed) {
            let offset = self.position();
            let source: Box<dyn MediaSource> = match &*self.source {
                Source::Local(path) => Box::new(File::open(path)?),
                Source::Remote { url, agent } => {
                    ensure!(url.starts_with("https://"), "Audio streams require HTTPS");
                    Box::new(RangeReader::open(
                        url,
                        agent.as_deref(),
                        self.cancelled.clone(),
                    )?)
                }
            };
            let audio = Audio::open(source, offset)?;
            if let Some(duration) = audio.duration {
                self.duration.store(duration.to_bits(), Relaxed);
            }
            if self.cancelled.load(Relaxed) {
                return Ok(());
            }
            // Windows can temporarily report no default device while switching
            // endpoints. Keep the prepared decoder until an output is ready.
            let mut output = loop {
                match Output::open(self) {
                    Ok(output) => break output,
                    Err(error) if Output::retryable(&error) && retries.wait(&self.cancelled) => {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            let result = audio
                .decode(offset, &self.cancelled, |samples, channels, rate| {
                    output.write(samples, channels, rate)
                })
                .and_then(|()| output.drain());
            if !output.disconnected() {
                return result;
            }
            // Drop the old callback before reading the last consumed position.
            // Decoded frames still in the ring have not been heard.
            drop(output);
            if self.position() - offset >= 30.0 {
                retries = Retries::default();
            }
            ensure!(
                retries.wait(&self.cancelled),
                "Audio device disconnected. Check the output and retry."
            );
        }
        Ok(())
    }
}

struct Job {
    session: Arc<Session>,
    result: Sender<Event>,
}

/// A second worker lets a skip start while an old HTTP request times out.
/// Superseded jobs have independent, muted outputs and discarded event channels.
fn workers() -> Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    let queue = Arc::new(Mutex::new(rx));
    for _ in 0..2 {
        let queue = queue.clone();
        thread::spawn(move || {
            loop {
                let next = queue.lock().expect("audio job receiver").recv();
                let Ok(job) = next else { return };
                let event = match job.session.run() {
                    Ok(()) => Event::Ended,
                    Err(e) => Event::Error(format!("{e:#}")),
                };
                let _ = job.result.send(event);
            }
        });
    }
    tx
}

/// All play, pause, seek, and stop methods are non-blocking. Times are seconds.
pub struct Player {
    jobs: Option<Sender<Job>>,
    active: Option<(Arc<Session>, Receiver<Event>)>,
    volume: f32,
    last_underruns: u64,
    announced: bool,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            jobs: None,
            active: None,
            volume: 1.0,
            last_underruns: 0,
            announced: false,
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Player {
    fn start(&mut self, source: Arc<Source>, offset: f64, paused: bool, duration: Option<f64>) {
        self.stop();
        self.announced = false;
        let (result, events) = mpsc::channel();
        let session = Arc::new(Session {
            source,
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: AtomicBool::new(paused),
            volume: AtomicU32::new(self.volume.to_bits()),
            position: AtomicU64::new(offset.to_bits()),
            duration: AtomicU64::new(duration.unwrap_or_default().to_bits()),
            started: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
        });
        self.active = Some((session.clone(), events));
        let _ = self
            .jobs
            .get_or_insert_with(workers)
            .send(Job { session, result });
    }

    pub fn play(&mut self, source: String) {
        self.play_at(source, 0.0);
    }

    pub fn play_at(&mut self, source: String, offset: f64) {
        let source = if source.contains("://") {
            Source::Remote {
                url: source,
                agent: None,
            }
        } else {
            Source::Local(source)
        };
        self.start(Arc::new(source), offset, false, None);
    }

    pub fn play_remote(&mut self, url: String, user_agent: impl Into<String>) {
        self.play_remote_at(url, user_agent, 0.0);
    }

    pub fn play_remote_at(&mut self, url: String, user_agent: impl Into<String>, offset: f64) {
        self.start(
            Arc::new(Source::Remote {
                url,
                agent: Some(user_agent.into()),
            }),
            offset,
            false,
            None,
        );
    }

    pub fn stop(&mut self) {
        if let Some((session, _)) = self.active.take() {
            session.cancelled.store(true, Relaxed);
            self.last_underruns = session.underruns.load(Relaxed);
        }
    }

    pub fn pause(&self) {
        if let Some((session, _)) = &self.active {
            session.paused.store(true, Relaxed);
        }
    }

    pub fn resume(&self) {
        if let Some((session, _)) = &self.active {
            session.paused.store(false, Relaxed);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.active
            .as_ref()
            .is_none_or(|(session, _)| session.paused.load(Relaxed))
    }

    pub fn seek(&mut self, seconds: f64) {
        if let Some((session, _)) = &self.active
            && seconds.is_finite()
        {
            let duration = self.duration();
            let limit = duration.map_or(f64::MAX, |d| (d - 0.05).max(0.0));
            self.start(
                session.source.clone(),
                seconds.clamp(0.0, limit),
                self.is_paused(),
                duration,
            );
        }
    }

    pub fn position(&self) -> f64 {
        self.active
            .as_ref()
            .map_or(0.0, |(session, _)| session.position())
    }

    pub fn duration(&self) -> Option<f64> {
        let (session, _) = self.active.as_ref()?;
        let seconds = f64::from_bits(session.duration.load(Relaxed));
        (seconds > 0.0).then_some(seconds)
    }

    pub fn set_volume(&mut self, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        self.volume = volume.clamp(0.0, 1.0);
        if let Some((session, _)) = &self.active {
            session.volume.store(self.volume.to_bits(), Relaxed);
        }
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Gaps in decoded data since play or seek. Excludes initial buffering,
    /// explicit pauses and the trailing silence after the last packet.
    pub fn underruns(&self) -> u64 {
        self.active
            .as_ref()
            .map_or(self.last_underruns, |(session, _)| {
                session.underruns.load(Relaxed)
            })
    }

    pub fn poll(&mut self) -> Option<Event> {
        let (session, events) = self.active.as_ref()?;
        if !self.announced && session.started.load(Relaxed) {
            self.announced = true;
            return Some(Event::Started);
        }
        let result = match events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                Event::Error("Audio worker stopped unexpectedly".into())
            }
        };
        self.stop();
        Some(result)
    }
}
