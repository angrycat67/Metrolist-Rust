use anyhow::{Context, Result, bail, ensure};
use ruopus::OpusDecoder;
use std::{
    io::ErrorKind,
    sync::atomic::{AtomicBool, Ordering},
};
use symphonia::{
    core::{
        audio::SampleBuffer,
        codecs::{CODEC_TYPE_OPUS, Decoder},
        errors::Error,
        formats::{FormatReader, SeekMode, SeekTo},
        io::{MediaSource, MediaSourceStream},
        probe::Hint,
        units::{Time, TimeBase},
    },
    default::{get_codecs, get_probe},
};

enum Codec {
    Symphonia(Box<dyn Decoder>),
    Opus(Box<OpusDecoder>),
}

pub(crate) struct Audio {
    format: Box<dyn FormatReader>,
    codec: Codec,
    id: u32,
    time_base: Option<TimeBase>,
    pub duration: Option<f64>,
    pre_skip: usize,
    base: f64,
}

fn seconds(time: Time) -> f64 {
    time.seconds as f64 + time.frac
}

impl Audio {
    pub fn open(media: Box<dyn MediaSource>, offset: f64) -> Result<Self> {
        let input = crate::mp4::prepare(media, offset)?;
        let stream = MediaSourceStream::new(input.media, Default::default());
        let format = get_probe()
            .format(
                &Hint::new(),
                stream,
                &Default::default(),
                &Default::default(),
            )?
            .format;
        for track in format.tracks() {
            let params = &track.codec_params;
            let mut pre_skip = 0;
            let codec = if params.codec == CODEC_TYPE_OPUS {
                if let Some(header) = params.extra_data.as_deref()
                    && header.starts_with(b"OpusHead")
                    && header.len() >= 12
                {
                    pre_skip = u16::from_le_bytes([header[10], header[11]]) as usize;
                }
                Codec::Opus(Box::new(OpusDecoder::new(2)))
            } else if let Ok(decoder) = get_codecs().make(params, &Default::default()) {
                Codec::Symphonia(decoder)
            } else {
                // A muxed stream may put a video or metadata track first.
                continue;
            };
            let time_base = params.time_base;
            let duration = params
                .n_frames
                .zip(time_base)
                .map(|(frames, base)| seconds(base.calc_time(frames)))
                .filter(|n| *n > 0.0);
            return Ok(Self {
                id: track.id,
                time_base,
                duration: input.duration.or(duration),
                base: input.base,
                codec,
                format,
                pre_skip,
            });
        }
        bail!("This stream has no supported audio track")
    }

    pub fn decode(
        mut self,
        offset: f64,
        cancelled: &AtomicBool,
        mut write: impl FnMut(&[f32], usize, u32) -> Result<()>,
    ) -> Result<()> {
        // Warm the decoder before the target packet, especially for Opus.
        let local = offset - self.base;
        let seek_to = (local - 0.08).max(0.0);
        let mut discard = local;
        if seek_to > 0.0 {
            let seek = self
                .format
                .seek(
                    SeekMode::Accurate,
                    SeekTo::Time {
                        time: Time::new(seek_to as u64, seek_to.fract()),
                        track_id: Some(self.id),
                    },
                )
                .context("Cannot seek this stream")?;
            let actual = self
                .time_base
                .map(|b| seconds(b.calc_time(seek.actual_ts)))
                .unwrap_or(seek_to);
            discard = (local - actual).max(0.0);
            if seek.actual_ts > 0 {
                self.pre_skip = 0;
            }
        }

        let mut pcm: Option<SampleBuffer<f32>> = None;
        let mut played = 0.0;
        while !cancelled.load(Ordering::Relaxed) {
            let packet = match self.format.next_packet() {
                Ok(p) if p.track_id() == self.id => p,
                Ok(_) => continue,
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e.into()),
            };
            let opus;
            let (samples, channels, rate) = match &mut self.codec {
                Codec::Opus(decoder) => {
                    opus = decoder.decode_packet(&packet.data)?;
                    (opus.as_slice(), 2, 48_000)
                }
                Codec::Symphonia(decoder) => {
                    let decoded = decoder.decode(&packet)?;
                    let spec = *decoded.spec();
                    let channels = spec.channels.count();
                    if pcm
                        .as_ref()
                        .is_none_or(|buf| buf.capacity() < decoded.frames() * channels)
                    {
                        pcm = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
                    }
                    let buffer = pcm.as_mut().expect("allocated above");
                    buffer.copy_interleaved_ref(decoded);
                    (buffer.samples(), channels, spec.rate)
                }
            };
            ensure!(rate != 0 && channels != 0, "Invalid audio format");
            let frames = samples.len() / channels;
            let priming = self.pre_skip.min(frames);
            self.pre_skip -= priming;
            let skip = ((discard * rate as f64).round() as usize).min(frames - priming);
            discard -= skip as f64 / rate as f64;
            let samples = &samples[(skip + priming) * channels..];
            if !samples.is_empty() {
                write(samples, channels, rate)?;
                played += (samples.len() / channels) as f64 / rate as f64;
            }
        }
        if !cancelled.load(Ordering::Relaxed) {
            ensure!(played > 0.0, "No audio could be decoded at this position");
            // Allow for codec priming and one partial packet. Truncated
            // audio must leave the current track available for retry.
            ensure!(
                self.duration
                    .is_none_or(|duration| offset + played + 0.120 >= duration),
                "Audio ended before the track was complete"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const AAC: &[u8] = include_bytes!("../../../tests/fixtures/ffmpeg/aac-140.m4a");
    const OPUS: &[u8] = include_bytes!("../../../tests/fixtures/ffmpeg/opus-251.webm");

    #[test]
    fn a_truncated_aac_tail_is_not_an_end_of_track() -> Result<()> {
        // Keep a complete mdat atom but end its payload half a second
        // before the advertised sample table ends.
        let mut truncated = AAC[..AAC.len() - 8_000].to_vec();
        let mdat = truncated.windows(4).position(|tag| tag == b"mdat").unwrap() - 4;
        let size = (truncated.len() - mdat) as u32;
        truncated[mdat..mdat + 4].copy_from_slice(&size.to_be_bytes());
        let audio = Audio::open(Box::new(Cursor::new(truncated)), 0.0)?;
        let mut frames = 0;
        let result = audio.decode(0.0, &AtomicBool::new(false), |samples, channels, _| {
            frames += samples.len() / channels;
            Ok(())
        });
        assert!(frames > 44_100);
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn decodes_and_seeks_the_upstream_stereo_tones() -> Result<()> {
        for (source, expected_rate) in [(AAC, 44_100), (OPUS, 48_000)] {
            for offset in [0.0, 1.25, 0.25] {
                let audio = Audio::open(Box::new(Cursor::new(source)), offset)?;
                let mut count = 0;
                let mut crossings = 0;
                let mut previous = 0.0;
                audio.decode(
                    offset,
                    &AtomicBool::new(false),
                    |samples, channels, rate| {
                        assert_eq!((channels, rate), (2, expected_rate));
                        for frame in samples.as_chunks::<2>().0 {
                            crossings += usize::from(frame[0] > 0.0 && previous <= 0.0);
                            previous = frame[0];
                            count += 1;
                        }
                        Ok(())
                    },
                )?;
                let seconds = count as f64 / expected_rate as f64;
                let hz = crossings as f64 / seconds;
                assert!(
                    (seconds + offset - 2.0).abs() < 0.08,
                    "{expected_rate} Hz, start {offset}, decoded {seconds}s"
                );
                assert!(
                    (hz - 440.0).abs() < 25.0,
                    "{expected_rate} Hz, start {offset}, tone {hz} Hz"
                );
            }
        }
        Ok(())
    }
}
