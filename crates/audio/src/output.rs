use crate::Session;
use anyhow::{Context, Result, bail, ensure};
use cpal::{
    BuildStreamError, DefaultStreamConfigError, Device, FromSample, PlayStreamError, SampleFormat,
    SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

type Frame = [f32; 2];

pub(crate) struct Output {
    written: u64,
    _stream: Stream,
    session: Arc<Session>,
    lost: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    producer: Producer<Frame>,
    rate: u32,
    previous: Option<Frame>,
    phase: f64,
}

impl Output {
    pub fn open(session: &Arc<Session>) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(DefaultStreamConfigError::DeviceNotAvailable)
            .context("No default audio output. Connect a speaker or headphones and retry.")?;
        let config = device.default_output_config()?;
        let rate = config.sample_rate().0;
        let (producer, consumer) = RingBuffer::new(rate as usize * 2);
        let lost = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let callback = Callback {
            session: session.clone(),
            consumer,
            lost: lost.clone(),
            finished: finished.clone(),
            start: session.position(),
            rendered: 0,
            starved: false,
        };
        let stream = match config.sample_format() {
            SampleFormat::F32 => callback.connect::<f32>(&device, &config.config()),
            SampleFormat::I16 => callback.connect::<i16>(&device, &config.config()),
            SampleFormat::I32 => callback.connect::<i32>(&device, &config.config()),
            SampleFormat::U16 => callback.connect::<u16>(&device, &config.config()),
            SampleFormat::F64 => callback.connect::<f64>(&device, &config.config()),
            format => bail!("Unsupported output sample format {format}"),
        }?;
        stream.play()?;
        Ok(Self {
            written: 0,
            _stream: stream,
            session: session.clone(),
            lost,
            finished,
            producer,
            rate,
            previous: None,
            phase: 0.0,
        })
    }

    pub fn buffered_seconds(&self) -> f64 {
        (self.producer.buffer().capacity() - self.producer.slots()) as f64 / self.rate as f64
    }

    pub fn mark_boundary(&mut self, duration: Option<f64>) {
        self.previous = None;
        self.phase = 0.;
        self.session
            .next_duration
            .store(duration.unwrap_or_default().to_bits(), Relaxed);
        self.session
            .boundary
            .store(self.written, std::sync::atomic::Ordering::Release);
    }

    pub fn disconnected(&self) -> bool {
        self.lost.load(Relaxed)
    }

    pub fn retryable(error: &anyhow::Error) -> bool {
        matches!(
            error.downcast_ref::<DefaultStreamConfigError>(),
            Some(
                DefaultStreamConfigError::DeviceNotAvailable
                    | DefaultStreamConfigError::BackendSpecific { .. }
            )
        ) || matches!(
            error.downcast_ref::<BuildStreamError>(),
            Some(BuildStreamError::DeviceNotAvailable | BuildStreamError::BackendSpecific { .. })
        ) || error.is::<PlayStreamError>()
    }

    fn check_output(&self) -> Result<()> {
        ensure!(!self.session.cancelled.load(Relaxed), "Playback cancelled");
        ensure!(!self.disconnected(), "Audio device disconnected");
        Ok(())
    }

    fn wait_for_space(&self, required: usize) -> Result<()> {
        let mut slots = self.producer.slots();
        let mut since = Instant::now();
        while slots < required {
            self.check_output()?;
            let paused = self.session.paused.load(Relaxed);
            thread::sleep(Duration::from_millis(if paused { 40 } else { 10 }));
            let available = self.producer.slots();
            if paused || available > slots {
                since = Instant::now();
            } else if since.elapsed() > Duration::from_secs(3) {
                self.lost.store(true, Relaxed);
                bail!("Audio device stopped responding");
            }
            slots = available;
        }
        Ok(())
    }

    /// Resample across packet boundaries on the producer thread. Both channels
    /// enter the ring together so an underrun cannot swap stereo channels.
    pub fn write(&mut self, pcm: &[f32], channels: usize, rate: u32) -> Result<()> {
        self.check_output()?;
        // Already aligned stereo can be published one block at a time. If the
        // input rate changes, preserve the previous frame and fractional phase.
        if channels == 2 && rate == self.rate && (self.previous.is_none() || self.phase == 1.0) {
            let (frames, _) = pcm.as_chunks::<2>();
            let Some(&last) = frames.last() else {
                return Ok(());
            };
            let (_, mut rest) = self.producer.push_partial_slice(frames);
            while !rest.is_empty() {
                self.wait_for_space(self.rate as usize / 20)?;
                (_, rest) = self.producer.push_partial_slice(rest);
            }
            self.written += frames.len() as u64;
            self.previous = Some(last);
            self.phase = 1.0;
            return Ok(());
        }
        let step = rate as f64 / self.rate as f64;
        for samples in pcm.chunks_exact(channels) {
            let current = [samples[0], samples.get(1).copied().unwrap_or(samples[0])];
            let Some(previous) = self.previous.replace(current) else {
                self.push(current)?;
                self.phase = step;
                continue;
            };
            while self.phase <= 1.0 {
                let t = self.phase as f32;
                self.push([
                    previous[0] + t * (current[0] - previous[0]),
                    previous[1] + t * (current[1] - previous[1]),
                ])?;
                self.phase += step;
            }
            self.phase -= 1.0;
        }
        Ok(())
    }

    fn push(&mut self, frame: Frame) -> Result<()> {
        if self.producer.push(frame).is_err() {
            self.wait_for_space(self.rate as usize / 20)?;
            self.producer.push(frame)?;
        }
        self.written += 1;
        Ok(())
    }

    pub fn drain(&self) -> Result<()> {
        self.finished.store(true, Relaxed);
        self.wait_for_space(self.producer.buffer().capacity())?;
        // The device may still be playing the last callback's samples.
        thread::sleep(Duration::from_millis(40));
        self.check_output()
    }
}

struct Callback {
    session: Arc<Session>,
    consumer: Consumer<Frame>,
    lost: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    start: f64,
    rendered: u64,
    starved: bool,
}

/// Read both spans of a wrapped ring directly. Publish the new read position
/// once per callback, and count only frames actually consumed.
fn render<T: SizedSample + FromSample<f32>>(
    consumer: &mut Consumer<Frame>,
    data: &mut [T],
    channels: usize,
    gain: f32,
) -> usize {
    let count = consumer.slots().min(data.len() / channels);
    let Ok(chunk) = consumer.read_chunk(count) else {
        data.fill(T::EQUILIBRIUM);
        return 0;
    };
    let (first, second) = chunk.as_slices();
    let (output, tail) = data.split_at_mut(count * channels);
    tail.fill(T::EQUILIBRIUM);
    if gain == 0.0 {
        output.fill(T::EQUILIBRIUM);
    } else {
        for (&[left, right], frame) in first
            .iter()
            .chain(second)
            .zip(output.chunks_exact_mut(channels))
        {
            if channels == 1 {
                frame[0] = T::from_sample(((left + right) * gain * 0.5).clamp(-1.0, 1.0));
            } else {
                frame[0] = T::from_sample((left * gain).clamp(-1.0, 1.0));
                frame[1] = T::from_sample((right * gain).clamp(-1.0, 1.0));
                frame[2..].fill(T::EQUILIBRIUM);
            }
        }
    }
    chunk.commit_all();
    count
}

impl Callback {
    fn connect<T>(mut self, device: &Device, config: &StreamConfig) -> Result<Stream>
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = config.channels as usize;
        let rate = config.sample_rate.0;
        let lost = self.lost.clone();
        Ok(device.build_output_stream(
            config,
            move |data: &mut [T], _| {
                if self.session.cancelled.load(Relaxed)
                    || self.session.paused.load(Relaxed)
                    || self.lost.load(Relaxed)
                {
                    data.fill(T::EQUILIBRIUM);
                    return;
                }
                // Prime 125 ms of PCM after a seek or starvation. Release the
                // final partial buffer immediately for short tracks and tails.
                if (self.rendered == 0 || self.starved)
                    && !self.finished.load(Relaxed)
                    && self.consumer.slots() < rate as usize / 8
                {
                    data.fill(T::EQUILIBRIUM);
                    return;
                }
                let gain = f32::from_bits(self.session.volume.load(Relaxed));
                let before = self.rendered;
                self.rendered += render(&mut self.consumer, data, channels, gain) as u64;
                if self.rendered > before {
                    let boundary = self
                        .session
                        .boundary
                        .load(std::sync::atomic::Ordering::Acquire);
                    let transition = self.rendered > boundary;
                    if transition {
                        self.start = -(boundary as f64) / rate as f64;
                        self.session.boundary.store(u64::MAX, Relaxed);
                        self.session
                            .duration
                            .store(self.session.next_duration.load(Relaxed), Relaxed);
                    }
                    if self.starved {
                        self.session.underruns.fetch_add(1, Relaxed);
                    }
                    let seconds = self.start + self.rendered as f64 / rate as f64;
                    self.session.position.store(seconds.to_bits(), Relaxed);
                    if transition {
                        self.session
                            .crossed
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                    if before == 0 {
                        self.session.started.store(true, Relaxed);
                    }
                }
                self.starved =
                    self.rendered != 0 && self.rendered - before < (data.len() / channels) as u64;
            },
            move |_| lost.store(true, Relaxed),
            None,
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_pcm_preserves_stereo_order_and_silences_only_the_missing_tail() {
        let (mut producer, mut consumer) = RingBuffer::new(3);
        producer
            .push_entire_slice(&[[0.5, -0.5], [-0.25, 0.25]])
            .unwrap();
        let mut frame = [1.0f32; 2];
        assert_eq!(render(&mut consumer, &mut frame, 2, 0.0), 1);
        assert_eq!(frame, [0.0, 0.0]);
        producer
            .push_entire_slice(&[[3.0, -3.0], [0.5, -0.25]])
            .unwrap();
        let mut output = [1.0f32; 8];
        assert_eq!(render(&mut consumer, &mut output, 2, 0.5), 3);
        assert_eq!(output, [-0.125, 0.125, 1.0, -1.0, 0.25, -0.125, 0.0, 0.0]);
        assert_eq!(consumer.slots(), 0);
    }

    #[test]
    fn non_stereo_outputs_downmix_or_silence_unused_channels() {
        let (mut producer, mut consumer) = RingBuffer::new(2);
        producer
            .push_entire_slice(&[[0.25, 0.75], [1.0, -1.0]])
            .unwrap();
        let mut mono = [0.0f32];
        assert_eq!(render(&mut consumer, &mut mono, 1, 1.0), 1);
        assert_eq!(mono, [0.5]);
        let mut surround = [1.0f32; 6];
        assert_eq!(render(&mut consumer, &mut surround, 6, 1.0), 1);
        assert_eq!(surround, [1.0, -1.0, 0.0, 0.0, 0.0, 0.0]);
    }
}
