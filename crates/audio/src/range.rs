//! A bounded, seekable media source. No response bodies or signed URLs enter logs.
use crate::Retries;
use reqwest::{
    StatusCode,
    blocking::{Client, Response},
    header::{ACCEPT_ENCODING, CONTENT_RANGE, ETAG, HeaderValue, ORIGIN, RANGE},
};
use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use symphonia::core::io::MediaSource;

const INITIAL: u64 = 32 * 1024;
const WINDOW: u64 = 256 * 1024;

pub(crate) struct RangeReader {
    client: Client,
    url: String,
    cancelled: Arc<AtomicBool>,
    len: u64,
    pos: u64,
    start: u64,
    data: Vec<u8>,
    received: usize,
    body: Option<Response>,
    retries: Retries,
    etag: Option<HeaderValue>,
}

impl RangeReader {
    pub fn open(
        url: &str,
        user_agent: Option<&str>,
        cancelled: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let mut builder = Client::builder()
            .https_only(true)
            // The resolver has already validated every redirect to the CDN.
            .redirect(reqwest::redirect::Policy::none())
            // Bound individual blocking sends and reads, including superseded jobs.
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(4));
        if let Some(agent) = user_agent {
            builder = builder.user_agent(agent);
        }
        let client = builder
            .build()
            .map_err(|_| io::Error::other("Could not initialize audio network client"))?;
        Self::with_client(client, url, cancelled)
    }

    fn with_client(client: Client, url: &str, cancelled: Arc<AtomicBool>) -> io::Result<Self> {
        let mut reader = Self {
            client,
            url: url.to_owned(),
            cancelled,
            len: 0,
            pos: 0,
            start: 0,
            data: Vec::with_capacity(INITIAL as usize),
            received: 0,
            body: None,
            retries: Retries::default(),
            etag: None,
        };
        reader.refill(INITIAL)?;
        Ok(reader)
    }

    fn refill(&mut self, size: u64) -> io::Result<()> {
        self.body = None;
        let mut end = self.pos.saturating_add(size - 1);
        if self.len > 0 {
            end = end.min(self.len - 1);
        }
        loop {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(io::Error::other("Playback cancelled"));
            }
            let result = self
                .client
                .get(&self.url)
                .header(ORIGIN, "https://music.youtube.com")
                .header(ACCEPT_ENCODING, "identity")
                .header(RANGE, format!("bytes={}-{end}", self.pos))
                .send();
            let response = match result {
                Ok(r)
                    if (r.status().is_server_error()
                        || r.status() == StatusCode::REQUEST_TIMEOUT)
                        && self.retries.wait(&self.cancelled) =>
                {
                    continue;
                }
                Ok(r) => r,
                Err(e) if !e.is_builder() && self.retries.wait(&self.cancelled) => continue,
                Err(_) => {
                    return Err(io::Error::other(
                        "Audio request failed. Check your connection.",
                    ));
                }
            };
            let (last, total) = match response.status() {
                StatusCode::PARTIAL_CONTENT => response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|h| h.to_str().ok())
                    .and_then(|s| parse_range(s, self.pos, end))
                    .ok_or_else(|| io::Error::other("Inconsistent audio byte range"))?,
                StatusCode::OK if self.pos == 0 => {
                    let len = response
                        .content_length()
                        .filter(|&n| n > 0 && n <= WINDOW)
                        .ok_or_else(|| {
                            io::Error::other("Audio server does not support range requests")
                        })?;
                    (len - 1, len)
                }
                status => return Err(io::Error::other(format!("Audio server returned {status}"))),
            };
            let etag = response.headers().get(ETAG);
            if (self.len != 0 && self.len != total)
                || self
                    .etag
                    .as_ref()
                    .zip(etag)
                    .is_some_and(|(old, new)| old != new)
            {
                return Err(io::Error::other("Audio representation changed mid-stream"));
            }
            if self.etag.is_none() {
                self.etag = etag.cloned();
            }
            self.data.resize((last - self.pos + 1) as usize, 0);
            self.received = 0;
            self.body = Some(response);
            self.start = self.pos;
            self.len = total;
            return Ok(());
        }
    }
}

fn parse_range(s: &str, position: u64, requested_end: u64) -> Option<(u64, u64)> {
    let (range, total) = s.strip_prefix("bytes ")?.split_once('/')?;
    let (start, last) = range.split_once('-')?;
    let start = start.parse::<u64>().ok()?;
    let last = last.parse::<u64>().ok()?;
    let total = total.parse::<u64>().ok()?;
    (start == position && start <= last && last <= requested_end && last < total)
        .then_some((last, total))
}

impl Read for RangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::other("Playback cancelled"));
        }
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        if self.pos < self.start
            || self.pos - self.start >= self.data.len() as u64
            || self.pos - self.start > self.received as u64 + INITIAL
        {
            self.refill(WINDOW)?;
        }
        // Expose bytes to the decoder as soon as they arrive, without waiting
        // for the whole range or discarding already buffered data on backseek.
        while self.pos - self.start >= self.received as u64 {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(io::Error::other("Playback cancelled"));
            }
            let response = self
                .body
                .as_mut()
                .ok_or_else(|| io::Error::other("Audio transfer interrupted"))?;
            match response.read(&mut self.data[self.received..]) {
                Ok(n) if n > 0 => {
                    self.received += n;
                    // A partial body is not proof of recovery. Preserve the
                    // same retry budget across failed requests and short reads.
                    if self.received == self.data.len() {
                        self.retries = Retries::default();
                    }
                }
                _ if self.retries.wait(&self.cancelled) => self.refill(WINDOW)?,
                _ => return Err(io::Error::other("Audio transfer interrupted")),
            }
        }
        let data = &self.data[(self.pos - self.start) as usize..self.received];
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

impl MediaSource for RangeReader {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::Audio;
    use std::{
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
        sync::atomic::AtomicUsize,
        thread,
    };

    #[test]
    fn refuses_shifted_truncated_and_oversized_audio_ranges() {
        assert_eq!(parse_range("bytes 32-39/40", 32, 48), Some((39, 40)));
        assert_eq!(parse_range("bytes 0-7/40", 32, 48), None);
        assert_eq!(parse_range("bytes 32-50/64", 32, 48), None);
        assert_eq!(parse_range("bytes 32-40/40", 32, 48), None);
        assert_eq!(parse_range("bytes 32-0/40", 32, 48), None);
    }

    #[test]
    fn streams_then_seeks_past_buffer_over_loopback() -> anyhow::Result<()> {
        // Twelve seconds of mono PCM. The sample value changes at six seconds
        // so we can verify the actual output after a distant seek.
        const LEN: u32 = 12 * 48_000 * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + LEN).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&96_000u32.to_le_bytes());
        wav.extend_from_slice(b"\x02\0\x10\0data");
        wav.extend_from_slice(&LEN.to_le_bytes());
        wav.extend_from_slice(&[0, 32].repeat((LEN / 4) as usize));
        wav.extend_from_slice(&[0, 64].repeat((LEN / 4) as usize));

        let socket = TcpListener::bind("127.0.0.1:0")?;
        let address = socket.local_addr()?;
        let downloaded = Arc::new(AtomicUsize::new(0));
        let count = downloaded.clone();
        let server = thread::spawn(move || -> anyhow::Result<()> {
            let mut interruptions = [100, 0].into_iter();
            for stream in socket.incoming() {
                let mut stream = stream?;
                stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                let mut range = None;
                for line in BufReader::new(&stream).lines() {
                    let line = line?.to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some((a, b)) = line
                        .strip_prefix("range: bytes=")
                        .and_then(|r| r.split_once('-'))
                    {
                        range = Some((a.parse::<usize>()?, b.parse::<usize>()?));
                    }
                }
                let Some((start, end)) = range else { break };
                let mut body = &wav[start..=end];
                write!(
                    stream,
                    "HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\n\r\n",
                    body.len(),
                    start,
                    end,
                    wav.len()
                )?;
                if let Some(n) = interruptions.next() {
                    // Lose the connection after the header, then lose the first
                    // resumed transfer before receiving another media byte.
                    body = &body[..n];
                }
                count.fetch_add(body.len(), Ordering::Relaxed);
                stream.write_all(body)?;
            }
            Ok(())
        });

        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?;
        for (offset, expected) in [(0.0, 0.25), (10.0, 0.5), (1.0, 0.25)] {
            let stop = Arc::new(AtomicBool::new(false));
            let reader = RangeReader::with_client(
                client.clone(),
                &format!("http://{address}"),
                stop.clone(),
            )?;
            let audio = Audio::open(Box::new(reader), offset)?;
            audio.decode(offset, &stop, |samples, _, _| {
                assert_eq!(samples[0], expected);
                stop.store(true, Ordering::Relaxed);
                Ok(())
            })?;
            assert!(stop.load(Ordering::Relaxed));
            assert!(downloaded.swap(0, Ordering::Relaxed) < LEN as usize / 2);
        }
        drop(TcpStream::connect(address)?);
        server.join().unwrap()?;
        Ok(())
    }
}
