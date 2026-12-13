//! Start fragmented MP4s at the target segment. Symphonia 0.5 otherwise scans
//! every moof before decoding the first packet of a seekable source.
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use symphonia::core::io::{MediaSource, ReadOnlySource};

pub(crate) struct Input {
    pub media: Box<dyn MediaSource>,
    pub base: f64,
    pub duration: Option<f64>,
}

pub(crate) fn prepare(mut media: Box<dyn MediaSource>, offset: f64) -> io::Result<Input> {
    let mut header = [0; 8];
    let mut prefix = Vec::new();
    let mut movie = false;
    loop {
        media.read_exact(&mut header)?;
        if prefix.is_empty() && &header[4..] != b"ftyp" {
            break;
        }
        if movie && &header[4..] == b"moof" {
            media.rewind()?;
            return Ok(Input {
                media: Box::new(ReadOnlySource::new(media)),
                base: 0.0,
                duration: None,
            });
        }
        let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        if size < 8 || size > 256 * 1024 - prefix.len() || &header[4..] == b"mdat" {
            break;
        }
        let start = prefix.len();
        prefix.extend_from_slice(&header);
        prefix.resize(start + size, 0);
        media.read_exact(&mut prefix[start + 8..])?;
        movie |= &header[4..] == b"moov";
        if movie && &header[4..] == b"sidx" {
            let Some(index) = segment(&prefix[start + 8..], offset) else {
                break;
            };
            let position = prefix.len() as u64 + index.skip;
            if media.byte_len().is_some_and(|len| position >= len) {
                break;
            }
            media.seek(SeekFrom::Start(position))?;
            // A sparse free atom preserves absolute tfhd offsets without
            // transferring or allocating the skipped audio.
            let mut padding = 0;
            if index.skip > 0 {
                prefix.extend_from_slice(&(index.skip as u32).to_be_bytes());
                prefix.extend_from_slice(b"free");
                padding = index.skip - 8;
            }
            let stream = Cursor::new(prefix)
                .chain(io::repeat(0).take(padding))
                .chain(media);
            return Ok(Input {
                media: Box::new(ReadOnlySource::new(stream)),
                base: index.base,
                duration: Some(index.duration),
            });
        }
    }
    media.rewind()?;
    Ok(Input {
        media,
        base: 0.0,
        duration: None,
    })
}

struct Segment {
    skip: u64,
    base: f64,
    duration: f64,
}

fn segment(body: &[u8], offset: f64) -> Option<Segment> {
    let word = |i: usize| Some(u32::from_be_bytes(body.get(i..i + 4)?.try_into().ok()?));
    let scale = word(8)? as f64;
    if scale == 0.0 {
        return None;
    }
    let (count_pos, first) = match body[0] {
        0 => (20, word(16)? as u64),
        1 => (28, u64::from_be_bytes(body.get(20..28)?.try_into().ok()?)),
        _ => return None,
    };
    let count = word(count_pos)? & 0xffff;
    let mut bytes = first;
    let mut ticks = 0_u64;
    let mut selected = None;
    for i in 0..count as usize {
        let at = count_pos + 4 + i * 12;
        body.get(at..at + 12)?;
        let len = word(at)?;
        let duration = word(at + 4)?;
        if len & 0x8000_0000 != 0 || len < 8 || duration == 0 {
            return None;
        }
        let base = ticks as f64 / scale;
        if i == 0 || base <= offset - 0.08 {
            selected = Some((bytes, base));
        }
        bytes = bytes.checked_add(len as u64)?;
        ticks += duration as u64;
    }
    let (skip, base) = selected?;
    if (1..8).contains(&skip) || skip > u32::MAX as u64 {
        return None;
    }
    Some(Segment {
        skip,
        base,
        duration: ticks as f64 / scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_seek_preserves_fragment_addresses_and_preroll() -> io::Result<()> {
        // A reduced ISO-BMFF stream with two three-second fragments. Only
        // the index and offsets matter here, not the AAC payload.
        let mut bytes = b"\0\0\0\x08ftyp\0\0\0\x08moov\0\0\0\x38sidx".to_vec();
        for word in [0u32, 1, 48_000, 0, 0, 2, 12, 144_000, 0, 12, 144_000, 0] {
            bytes.extend_from_slice(&word.to_be_bytes());
        }
        bytes.extend_from_slice(b"\0\0\0\x0cmoofA001\0\0\0\x0cmoofA002");
        let mut input = prepare(Box::new(Cursor::new(bytes.clone())), 4.5)?;
        assert_eq!(input.base, 3.0);
        assert_eq!(input.duration, Some(6.0));
        let mut view = Vec::new();
        input.media.read_to_end(&mut view)?;
        assert_eq!(&view[76..80], b"free");
        assert_eq!(&view[84..], &bytes[84..]);
        let near_boundary = prepare(Box::new(Cursor::new(bytes)), 3.02)?;
        assert_eq!(near_boundary.base, 0.0);
        Ok(())
    }
}
