use crate::{demo, rows::Rows};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    io::{Cursor, Read},
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

type Decoded = (String, Option<Vec<u8>>);

struct Cached {
    image: Image,
    used: Instant,
    retry: Option<Instant>,
}

pub struct Covers {
    cached: RefCell<HashMap<String, Cached>>,
    pending: RefCell<VecDeque<String>>,
    requested: RefCell<HashSet<String>>,
    load: SyncSender<String>,
    ready: Receiver<Decoded>,
}

impl Covers {
    pub fn start() -> Rc<Self> {
        let (load, jobs) = mpsc::sync_channel::<String>(4);
        let jobs = Arc::new(Mutex::new(jobs));
        let (tx, ready) = mpsc::channel();
        for _ in 0..2 {
            let (jobs, tx) = (jobs.clone(), tx.clone());
            thread::spawn(move || {
                let client = reqwest::blocking::Client::builder()
                    .https_only(true)
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(7))
                    .build()
                    .ok();
                loop {
                    let Ok(url) = jobs.lock().unwrap().recv() else {
                        break;
                    };
                    let bytes =
                        if let Some(i) = url.strip_prefix("art:").and_then(|s| s.parse().ok()) {
                            Some(demo::landscape(i))
                        } else {
                            client.as_ref().and_then(|client| fetch(client, &url))
                        };
                    if tx.send((url, bytes)).is_err() {
                        break;
                    }
                }
            });
        }
        Rc::new(Self {
            cached: RefCell::default(),
            pending: RefCell::default(),
            requested: RefCell::default(),
            load,
            ready,
        })
    }

    pub fn get(&self, url: &str) -> Option<Image> {
        if url.is_empty() {
            return Some(Image::default());
        }
        let now = Instant::now();
        if let Some(entry) = self.cached.borrow_mut().get_mut(url)
            && entry.retry.is_none_or(|retry| now < retry)
        {
            entry.used = now;
            return Some(entry.image.clone());
        }
        if self.requested.borrow().contains(url) {
            return None;
        }

        // A long fling should not leave the visible rows behind dozens of
        // obsolete HTTP requests. Keep a short list of the latest requests.
        let mut pending = self.pending.borrow_mut();
        if let Some(i) = pending.iter().position(|u| u == url) {
            pending.remove(i);
        }
        pending.push_front(url.to_owned());
        pending.truncate(48);
        drop(pending);
        self.schedule();
        None
    }

    fn schedule(&self) {
        let mut pending = self.pending.borrow_mut();
        let mut requested = self.requested.borrow_mut();
        while let Some(url) = pending.front() {
            if self.load.try_send(url.clone()).is_err() {
                break;
            }
            requested.insert(pending.pop_front().unwrap());
        }
    }

    pub fn loading(&self) -> bool {
        !self.requested.borrow().is_empty() || !self.pending.borrow().is_empty()
    }

    pub fn drain(&self, models: &[&Rows]) -> bool {
        if !self.loading() {
            return false;
        }
        let mut changed = false;
        for (url, data) in self.ready.try_iter().take(12) {
            self.requested.borrow_mut().remove(&url);
            let used = Instant::now();
            let retry = data.is_none().then(|| used + Duration::from_secs(30));
            let image = data
                .map(|rgba| {
                    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        &rgba, 128, 128,
                    ))
                })
                .unwrap_or_default();
            let mut cache = self.cached.borrow_mut();
            if cache.len() >= 160
                && !cache.contains_key(&url)
                && let Some((key, _)) = cache.iter().min_by_key(|(_, item)| item.used)
            {
                let key = key.clone();
                cache.remove(&key);
            }
            cache.insert(url.clone(), Cached { image, used, retry });
            drop(cache);
            for model in models {
                model.artwork_ready(&url);
            }
            changed = true;
        }
        self.schedule();
        for model in models {
            model.retain_requests(|url| {
                self.requested.borrow().contains(url)
                    || self.pending.borrow().iter().any(|u| u == url)
            });
        }
        changed
    }
}

fn fetch(client: &reqwest::blocking::Client, url: &str) -> Option<Vec<u8>> {
    let url = reqwest::Url::parse(url).ok()?;
    let host = url.host_str()?;
    if ![".ggpht.com", ".ytimg.com", ".googleusercontent.com"]
        .iter()
        .any(|x| host.ends_with(x))
    {
        return None;
    }
    let mut data = Vec::new();
    client
        .get(url)
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .take(3_000_000)
        .read_to_end(&mut data)
        .ok()?;
    let mut reader = image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(48_000_000);
    reader.limits(limits);
    let img = reader
        .decode()
        .ok()?
        .resize_to_fill(128, 128, image::imageops::FilterType::Triangle);
    Some(img.to_rgba8().into_raw())
}
