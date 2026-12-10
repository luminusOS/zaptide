//! Removes personal metadata from video and audio files before they are sent.
//!
//! Nothing is re-encoded: metadata is overwritten where it sits, so every
//! offset into the media data stays valid. A format this module cannot clean
//! is refused instead of being sent as it is.

use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};

use crate::i18n::gettext;

/// Largest `moov` or `moof` box read into memory.
const MAX_INDEX: u64 = 64 << 20;
/// Deepest box nesting followed inside `moov` and `moof`.
const MAX_DEPTH: usize = 8;

/// The error text a send fails with when a file cannot be cleaned.
pub(crate) const REFUSED: &str = "metadata cannot be removed";

fn refused() -> Error {
    Error::new(ErrorKind::Unsupported, REFUSED)
}

/// A scrubbing failure as send errors are reported. A truncated or otherwise
/// unreadable structure counts as refused.
pub(crate) fn failure(error: Error) -> String {
    match error.kind() {
        ErrorKind::Unsupported | ErrorKind::UnexpectedEof => REFUSED.to_owned(),
        _ => error.to_string(),
    }
}

/// Whether a photo of this type is sent as a re-encoded JPEG, which is what
/// removes its metadata and what HD resizes. Other images, such as HEIC, AVIF
/// or SVG, are refused as photos and go out only as documents.
pub(crate) fn is_photo(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/png" | "image/webp" | "image/bmp" | "image/tiff"
    )
}

pub(crate) fn chat_notice() -> String {
    gettext("Not sent: metadata could not be removed. Send it as a document")
}

pub(crate) fn conversion_notice() -> String {
    gettext("Not sent: the video could not be converted. Send it as a document")
}

pub(crate) fn status_notice() -> String {
    gettext("Not posted: the metadata could not be removed from this file")
}

/// Cleans `file` in place. Returns the length to keep: tags appended after the
/// media are cut off by the caller.
///
/// On error the contents may be partly rewritten and must not be sent.
pub(crate) fn scrub<F: Read + Write + Seek>(file: &mut F) -> Result<u64> {
    let length = file.seek(SeekFrom::End(0))?;
    let head = read_at(file, 0, length.min(12) as usize)?;
    if head.get(4..8) == Some(&b"ftyp"[..]) {
        mp4(file, length)
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(&b"WAVE"[..]) {
        wav(file, length)
    } else if head.starts_with(b"fLaC") {
        flac(file, length)
    } else if head.starts_with(b"OggS") {
        ogg(file, length)
    } else if head.starts_with(b"ID3")
        || (head.len() > 1 && head[0] == 0xff && head[1] & 0xe0 == 0xe0)
    {
        mpeg_audio(file, length)
    } else {
        Err(refused())
    }
}

fn read_at<F: Read + Seek>(file: &mut F, at: u64, length: usize) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn write_at<F: Write + Seek>(file: &mut F, at: u64, bytes: &[u8]) -> Result<()> {
    file.seek(SeekFrom::Start(at))?;
    file.write_all(bytes)
}

fn zero_at<F: Write + Seek>(file: &mut F, at: u64, mut length: u64) -> Result<()> {
    let zeros = [0; 8192];
    file.seek(SeekFrom::Start(at))?;
    while length > 0 {
        let step = length.min(zeros.len() as u64) as usize;
        file.write_all(&zeros[..step])?;
        length -= step as u64;
    }
    Ok(())
}

fn be32(bytes: &[u8], at: usize) -> Result<u32> {
    let field = bytes.get(at..at + 4).ok_or_else(refused)?;
    Ok(u32::from_be_bytes(field.try_into().map_err(|_| refused())?))
}

fn be64(bytes: &[u8], at: usize) -> Result<u64> {
    Ok((u64::from(be32(bytes, at)?) << 32) | u64::from(be32(bytes, at + 4)?))
}

struct BoxHeader {
    name: [u8; 4],
    header: u64,
    size: u64,
}

/// Parses an ISO media box header; `rest` is what remains from its start.
fn box_header(bytes: &[u8], rest: u64) -> Result<BoxHeader> {
    let name: [u8; 4] = bytes
        .get(4..8)
        .and_then(|name| name.try_into().ok())
        .ok_or_else(refused)?;
    let (header, size) = match be32(bytes, 0)? {
        0 => (8, rest),
        1 => (16, be64(bytes, 8)?),
        size => (8, u64::from(size)),
    };
    if size < header || size > rest {
        return Err(refused());
    }
    Ok(BoxHeader { name, header, size })
}

/// Boxes that only describe the file or leftovers of earlier edits.
fn is_metadata(name: &[u8; 4]) -> bool {
    matches!(
        name,
        b"udta" | b"meta" | b"uuid" | b"XMP_" | b"free" | b"skip"
    )
}

fn mp4<F: Read + Write + Seek>(file: &mut F, length: u64) -> Result<u64> {
    let mut at = 0;
    let mut movie = false;
    let mut fragmented = false;
    let mut dropped_track = false;
    let mut samples = Vec::new();
    while at + 8 <= length {
        let head = read_at(file, at, (length - at).min(16) as usize)?;
        let item = box_header(&head, length - at)?;
        if is_metadata(&item.name) {
            write_at(file, at + 4, b"free")?;
            zero_at(file, at + item.header, item.size - item.header)?;
        } else if matches!(&item.name, b"moov" | b"moof") {
            if item.size > MAX_INDEX {
                return Err(refused());
            }
            movie |= &item.name == b"moov";
            fragmented |= &item.name == b"moof";
            let mut bytes = read_at(file, at, item.size as usize)?;
            dropped_track |= clean_boxes(&mut bytes[item.header as usize..], 0, &mut samples)?;
            write_at(file, at, &bytes)?;
        }
        at += item.size;
    }
    // Fragments would still point at the dropped track.
    if !movie || (fragmented && dropped_track) {
        return Err(refused());
    }
    for (start, size) in samples {
        if start < length {
            zero_at(file, start, size.min(length - start))?;
        }
    }
    Ok(length)
}

/// Cleans the boxes inside `moov` or `moof`. Returns whether a track was
/// dropped, collecting where its samples lie.
fn clean_boxes(bytes: &mut [u8], depth: usize, samples: &mut Vec<(u64, u64)>) -> Result<bool> {
    if depth > MAX_DEPTH {
        return Err(refused());
    }
    let mut at = 0;
    let mut dropped = false;
    while at + 8 <= bytes.len() {
        let item = box_header(&bytes[at..], (bytes.len() - at) as u64)?;
        let (header, end) = (item.header as usize, at + item.size as usize);
        // Timed metadata tracks record things such as the position over time.
        let dropping = &item.name == b"trak"
            && !matches!(
                handler(&bytes[at + header..end]),
                Some(b"vide" | b"soun" | b"text" | b"sbtl" | b"subt" | b"tmcd" | b"clcp")
            );
        if dropping {
            sample_ranges(&bytes[at + header..end], samples)?;
            dropped = true;
        }
        if dropping || is_metadata(&item.name) {
            bytes[at + 4..at + 8].copy_from_slice(b"free");
            bytes[at + header..end].fill(0);
        } else {
            let body = &mut bytes[at + header..end];
            match &item.name {
                b"trak" | b"mdia" | b"minf" | b"stbl" | b"mvex" | b"edts" | b"traf" => {
                    dropped |= clean_boxes(body, depth + 1, samples)?;
                }
                // Creation and modification times.
                b"mvhd" | b"tkhd" | b"mdhd" => {
                    let times = if body.first() == Some(&1) { 16 } else { 8 };
                    body.get_mut(4..4 + times).ok_or_else(refused)?.fill(0);
                }
                b"cmov" => return Err(refused()),
                _ => {}
            }
        }
        at = end;
    }
    Ok(dropped)
}

/// The body of the first box called `name` directly inside `bytes`.
fn child<'a>(bytes: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let item = box_header(&bytes[at..], (bytes.len() - at) as u64).ok()?;
        let end = at + item.size as usize;
        if &item.name == name {
            return Some(&bytes[at + item.header as usize..end]);
        }
        at = end;
    }
    None
}

fn handler(track: &[u8]) -> Option<&[u8; 4]> {
    child(child(track, b"mdia")?, b"hdlr")?
        .get(8..12)?
        .try_into()
        .ok()
}

/// Where each chunk of a track's samples lies in the file.
fn sample_ranges(track: &[u8], ranges: &mut Vec<(u64, u64)>) -> Result<()> {
    let table = child(track, b"mdia")
        .and_then(|media| child(media, b"minf"))
        .and_then(|info| child(info, b"stbl"))
        .ok_or_else(refused)?;
    let sizes = child(table, b"stsz").ok_or_else(refused)?;
    let runs = child(table, b"stsc").ok_or_else(refused)?;
    let (offsets, wide) = match child(table, b"stco") {
        Some(offsets) => (offsets, false),
        None => (child(table, b"co64").ok_or_else(refused)?, true),
    };
    let uniform = u64::from(be32(sizes, 4)?);
    let count = u64::from(be32(sizes, 8)?);
    let run_count = be32(runs, 4)? as usize;
    let mut run = 0;
    let mut per_chunk = 0u64;
    let mut sample = 0u64;
    for chunk in 0..be32(offsets, 4)? as usize {
        if run < run_count && be32(runs, 8 + run * 12)? as usize == chunk + 1 {
            per_chunk = u64::from(be32(runs, 12 + run * 12)?);
            run += 1;
        }
        let in_chunk = per_chunk.min(count - sample);
        let size = if uniform > 0 {
            uniform.saturating_mul(in_chunk)
        } else {
            let mut total = 0;
            for index in sample..sample + in_chunk {
                total += u64::from(be32(sizes, 12 + index as usize * 4)?);
            }
            total
        };
        sample += in_chunk;
        let start = if wide {
            be64(offsets, 8 + chunk * 8)?
        } else {
            u64::from(be32(offsets, 8 + chunk * 4)?)
        };
        ranges.push((start, size));
    }
    Ok(())
}

fn wav<F: Read + Write + Seek>(file: &mut F, length: u64) -> Result<u64> {
    let declared = read_at(file, 4, 4)?;
    let declared = u32::from_le_bytes(declared.try_into().map_err(|_| refused())?);
    if declared < 4 {
        return Err(refused());
    }
    let end = length.min(8 + u64::from(declared));
    let mut at = 12;
    let mut has_data = false;
    while at + 8 <= end {
        let head = read_at(file, at, 8)?;
        let size = u64::from(u32::from_le_bytes(
            head[4..8].try_into().map_err(|_| refused())?,
        ));
        let body = size.min(end - at - 8);
        has_data |= &head[..4] == b"data";
        if !matches!(&head[..4], b"fmt " | b"data" | b"fact") {
            write_at(file, at, b"JUNK")?;
            zero_at(file, at + 8, body)?;
        }
        at += 8 + body + (body & 1);
    }
    // A size that stops short of the audio would cut the file to nothing.
    if !has_data {
        return Err(refused());
    }
    Ok(end)
}

fn flac<F: Read + Write + Seek>(file: &mut F, length: u64) -> Result<u64> {
    let mut at = 4;
    loop {
        let head = read_at(file, at, 4)?;
        let size = u64::from(u32::from_be_bytes([0, head[1], head[2], head[3]]));
        if at + 4 + size > length {
            return Err(refused());
        }
        // Stream info, padding and the seek table are all playback needs.
        if !matches!(head[0] & 0x7f, 0 | 1 | 3) {
            write_at(file, at, &[(head[0] & 0x80) | 1])?;
            zero_at(file, at + 4, size)?;
        }
        at += 4 + size;
        if head[0] & 0x80 != 0 {
            return Ok(length);
        }
    }
}

/// Size of an ID3v2 tag whose ten-byte header or footer is `head`.
fn id3_size(head: &[u8]) -> u64 {
    head[6..10]
        .iter()
        .fold(0u64, |size, byte| (size << 7) | u64::from(byte & 0x7f))
}

fn mpeg_audio<F: Read + Write + Seek>(file: &mut F, length: u64) -> Result<u64> {
    let mut at = 0;
    while at + 10 <= length {
        let head = read_at(file, at, 10)?;
        if !head.starts_with(b"ID3") {
            break;
        }
        let size = id3_size(&head);
        let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
        if at + 10 + size + footer > length {
            return Err(refused());
        }
        // An emptied tag is valid padding.
        zero_at(file, at + 10, size)?;
        at += 10 + size + footer;
    }
    let sync = read_at(file, at, (length - at).min(2) as usize)?;
    if sync.len() < 2 || sync[0] != 0xff || sync[1] & 0xe0 != 0xe0 {
        return Err(refused());
    }
    // ID3v1, APE and appended ID3v2 tags, in any order, after the audio.
    let mut end = length;
    loop {
        if end >= at + 128 && read_at(file, end - 128, 3)? == b"TAG" {
            end -= 128;
            continue;
        }
        if end >= at + 32 {
            let foot = read_at(file, end - 32, 32)?;
            if foot.starts_with(b"APETAGEX") {
                let field = |from: usize| -> Result<u32> {
                    Ok(u32::from_le_bytes(
                        foot[from..from + 4].try_into().map_err(|_| refused())?,
                    ))
                };
                let header = if field(20)? & 0x8000_0000 != 0 { 32 } else { 0 };
                let tag = u64::from(field(12)?) + header;
                if tag < 32 || tag > end - at {
                    return Err(refused());
                }
                end -= tag;
                continue;
            }
        }
        if end >= at + 20 {
            let foot = read_at(file, end - 10, 10)?;
            if foot.starts_with(b"3DI") {
                let tag = id3_size(&foot) + 20;
                if tag > end - at {
                    return Err(refused());
                }
                end -= tag;
                continue;
            }
        }
        return Ok(end);
    }
}

fn ogg_crc(page: &[u8]) -> u32 {
    page.iter().fold(0u32, |mut crc, byte| {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
        crc
    })
}

/// An empty comment header: no vendor and no comments.
const OPUS_TAGS: &[u8] = b"OpusTags\0\0\0\0\0\0\0\0";
const VORBIS_TAGS: &[u8] = b"\x03vorbis\0\0\0\0\0\0\0\0\x01";

#[derive(Default)]
struct OggStream {
    packet: usize,
    offset: usize,
    tags: &'static [u8],
}

/// Replaces the second packet of every stream, which holds its comments.
fn ogg<F: Read + Write + Seek>(file: &mut F, length: u64) -> Result<u64> {
    let mut streams = std::collections::HashMap::<u32, OggStream>::new();
    let mut at = 0;
    while at < length {
        let head = read_at(file, at, 27)?;
        if !head.starts_with(b"OggS") {
            return Err(refused());
        }
        let serial = u32::from_le_bytes(head[14..18].try_into().map_err(|_| refused())?);
        let lacing = read_at(file, at + 27, usize::from(head[26]))?;
        let body: usize = lacing.iter().map(|size| usize::from(*size)).sum();
        let start = 27 + lacing.len();
        let mut page = read_at(file, at, start + body)?;
        // A stream that begins again after an earlier one starts over.
        if head[5] & 0x02 != 0 {
            streams.remove(&serial);
        }
        let stream = streams.entry(serial).or_default();
        let mut position = start;
        let mut changed = false;
        for size in lacing {
            let segment = position..position + usize::from(size);
            position = segment.end;
            if stream.packet == 0 && stream.offset == 0 {
                let first = &page[segment.clone()];
                stream.tags = if first.starts_with(b"OpusHead") {
                    OPUS_TAGS
                } else if first.starts_with(b"\x01vorbis") {
                    VORBIS_TAGS
                } else {
                    return Err(refused());
                };
            }
            if stream.packet == 1 {
                for (index, byte) in page[segment].iter_mut().enumerate() {
                    *byte = stream.tags.get(stream.offset + index).copied().unwrap_or(0);
                }
                changed = true;
            }
            stream.offset += usize::from(size);
            if size < 255 {
                if stream.packet == 1 && stream.offset < stream.tags.len() {
                    return Err(refused());
                }
                stream.packet += 1;
                stream.offset = 0;
            }
        }
        if changed {
            page[22..26].fill(0);
            let crc = ogg_crc(&page);
            page[22..26].copy_from_slice(&crc.to_le_bytes());
            write_at(file, at, &page)?;
        }
        at += page.len() as u64;
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn clean(bytes: Vec<u8>) -> Result<Vec<u8>> {
        let mut file = Cursor::new(bytes);
        let length = scrub(&mut file)?;
        let mut bytes = file.into_inner();
        bytes.truncate(length as usize);
        Ok(bytes)
    }

    fn holds(bytes: &[u8], text: &[u8]) -> bool {
        bytes.windows(text.len()).any(|window| window == text)
    }

    fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut bytes = (body.len() as u32 + 8).to_be_bytes().to_vec();
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(body);
        bytes
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    /// A track whose single sample is `size` bytes at `offset`.
    fn track(kind: &[u8; 4], offset: u32, size: u32) -> Vec<u8> {
        let mut hdlr = words(&[0, 0]);
        hdlr.extend_from_slice(kind);
        let table = [
            atom(b"stsz", &words(&[0, size, 1])),
            atom(b"stsc", &words(&[0, 1, 1, 1, 1])),
            atom(b"stco", &words(&[0, 1, offset])),
        ]
        .concat();
        let media = [atom(b"hdlr", &hdlr), atom(b"minf", &atom(b"stbl", &table))].concat();
        atom(b"trak", &atom(b"mdia", &media))
    }

    #[test]
    fn mp4_loses_location_times_and_metadata_tracks_but_not_media() {
        let ftyp = atom(b"ftyp", b"isom\0\0\0\0");
        let mdat = atom(b"mdat", b"PICTUREDpositions");
        let picture = ftyp.len() as u32 + 8;
        let moov = atom(
            b"moov",
            &[
                atom(b"mvhd", &words(&[0, 1234, 5678, 1000, 1])),
                track(b"vide", picture, 8),
                track(b"meta", picture + 8, 9),
                atom(b"udta", &atom(b"\xa9xyz", b"+12.3456-065.4321/")),
            ]
            .concat(),
        );
        let source = [ftyp, mdat, moov, atom(b"meta", b"device name")].concat();
        let cleaned = clean(source.clone()).unwrap();
        assert_eq!(cleaned.len(), source.len());
        assert!(holds(&cleaned, b"PICTURED"));
        assert!(!holds(&cleaned, b"positions"));
        assert!(!holds(&cleaned, b"+12.3456"));
        assert!(!holds(&cleaned, b"device name"));
        assert!(!holds(&cleaned, &words(&[1234, 5678])));
        assert!(holds(&cleaned, b"vide"));
    }

    #[test]
    fn mp3_tags_are_emptied_or_cut() {
        let mut source = b"ID3\x04\0\0\0\0\0\x06secret".to_vec();
        source.extend_from_slice(&[0xff, 0xfb, 1, 2, 3]);
        let audio = source.len();
        source.extend_from_slice(b"TAG");
        source.extend_from_slice(&[b'x'; 125]);
        let cleaned = clean(source).unwrap();
        assert_eq!(cleaned.len(), audio);
        assert!(!holds(&cleaned, b"secret"));
    }

    #[test]
    fn wav_and_flac_keep_only_what_playback_needs() {
        let chunk = |name: &[u8; 4], body: &[u8]| {
            let mut bytes = name.to_vec();
            bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
            bytes.extend_from_slice(body);
            bytes
        };
        let body = [
            b"WAVE".to_vec(),
            chunk(b"LIST", b"secret"),
            chunk(b"data", b"sound!"),
        ]
        .concat();
        let cleaned = clean(chunk(b"RIFF", &body)).unwrap();
        assert!(!holds(&cleaned, b"secret"));
        assert!(holds(&cleaned, b"sound!"));

        for broken in [
            chunk(b"RIFF", b"WAVE"),
            chunk(
                b"RIFF",
                &[b"WAVE".to_vec(), chunk(b"fmt ", b"pcm")].concat(),
            ),
            [b"RIFF\0\0\0\0WAVE".to_vec(), chunk(b"data", b"sound!")].concat(),
        ] {
            assert!(clean(broken).is_err());
        }

        let source = [&b"fLaC\0\0\0\x04info\x84\0\0\x06secret"[..], b"frames"].concat();
        let cleaned = clean(source).unwrap();
        assert!(!holds(&cleaned, b"secret"));
        assert!(holds(&cleaned, b"frames"));
    }

    #[test]
    fn ogg_comments_are_replaced_with_a_valid_checksum() {
        let page = |flags: u8, packet: &[u8]| {
            let mut bytes = b"OggS\0".to_vec();
            bytes.push(flags);
            bytes.extend_from_slice(&[0; 20]);
            bytes.push(1);
            bytes.push(packet.len() as u8);
            bytes.extend_from_slice(packet);
            let crc = ogg_crc(&bytes);
            bytes[22..26].copy_from_slice(&crc.to_le_bytes());
            bytes
        };
        let source = [
            page(2, b"OpusHead"),
            page(0, b"OpusTags\x06\0\0\0secret\0\0\0\0"),
            page(0, b"sound!"),
        ]
        .concat();
        let cleaned = clean(source.clone()).unwrap();
        assert_eq!(cleaned.len(), source.len());
        assert!(!holds(&cleaned, b"secret"));
        assert!(holds(&cleaned, b"sound!"));
        let first = 28 + 8;
        let second = 28 + 22;
        let mut changed = cleaned[first..first + second].to_vec();
        let stored = u32::from_le_bytes(changed[22..26].try_into().unwrap());
        changed[22..26].fill(0);
        assert_eq!(stored, ogg_crc(&changed));
    }

    #[test]
    fn unknown_formats_are_refused() {
        assert!(clean(b"\x1a\x45\xdf\xa3 matroska".to_vec()).is_err());
        assert!(clean(atom(b"ftyp", b"isom\0\0\0\0")).is_err());
    }

    #[test]
    fn wide_offsets_and_extended_box_sizes_are_followed() {
        let ftyp = atom(b"ftyp", b"isom\0\0\0\0");
        let payload = b"PICTUREDpositions";
        let mut mdat = words(&[1]);
        mdat.extend_from_slice(b"mdat");
        mdat.extend_from_slice(&words(&[0, 16 + payload.len() as u32]));
        mdat.extend_from_slice(payload);
        let positions = ftyp.len() as u32 + 16 + 8;
        let mut hdlr = words(&[0, 0]);
        hdlr.extend_from_slice(b"meta");
        let table = [
            atom(b"stsz", &words(&[0, 0, 1, 9])),
            atom(b"stsc", &words(&[0, 1, 1, 1, 1])),
            atom(b"co64", &words(&[0, 1, 0, positions])),
        ]
        .concat();
        let media = [atom(b"hdlr", &hdlr), atom(b"minf", &atom(b"stbl", &table))].concat();
        let moov = atom(
            b"moov",
            &[
                atom(b"mvhd", &words(&[0x0100_0000, 0, 1234, 0, 5678, 1000])),
                atom(b"trak", &atom(b"mdia", &media)),
            ]
            .concat(),
        );
        let cleaned = clean([ftyp, mdat, moov].concat()).unwrap();
        assert!(holds(&cleaned, b"PICTURED"));
        assert!(!holds(&cleaned, b"positions"));
        assert!(!holds(&cleaned, &words(&[1234])));
        assert!(!holds(&cleaned, &words(&[5678])));
    }

    #[test]
    fn mp4_layouts_that_cannot_be_cleaned_are_refused() {
        let ftyp = atom(b"ftyp", b"isom\0\0\0\0");
        let compressed = atom(b"moov", &atom(b"cmov", b"packed"));
        let fragmented = [
            atom(b"moov", &track(b"meta", 0, 1)),
            atom(b"moof", &atom(b"traf", b"")),
        ]
        .concat();
        let mut nested = atom(b"stbl", b"");
        for _ in 0..=MAX_DEPTH {
            nested = atom(b"stbl", &nested);
        }
        let oversized = [words(&[64]), b"moov".to_vec()].concat();
        let sampleless = atom(b"moov", &atom(b"trak", b""));
        for body in [
            compressed,
            fragmented,
            atom(b"moov", &nested),
            oversized,
            sampleless,
        ] {
            assert!(clean([ftyp.clone(), body].concat()).is_err());
        }
    }

    #[test]
    fn id3_footers_and_trailing_tags_are_handled() {
        let tag = |name: &[u8], flags: u8, body: &[u8]| {
            let mut bytes = name.to_vec();
            bytes.extend_from_slice(&[4, 0, flags, 0, 0, 0, body.len() as u8]);
            bytes.extend_from_slice(body);
            bytes
        };
        let audio = [0xff, 0xfb, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let source = [
            tag(b"ID3", 0x10, b"secret"),
            tag(b"3DI", 0x10, b""),
            audio.to_vec(),
        ]
        .concat();
        let cleaned = clean(source).unwrap();
        assert!(!holds(&cleaned, b"secret"));
        assert!(holds(&cleaned, &audio));

        let appended = [
            audio.to_vec(),
            tag(b"ID3", 0x10, b"secret"),
            tag(b"3DI", 0x10, b""),
        ];
        let mut appended = appended.concat();
        let footer = appended.len() - 1;
        appended[footer] = 6;
        assert_eq!(clean(appended).unwrap(), audio);

        assert!(clean(tag(b"ID3", 0, b"no sync after the tag")).is_err());
        assert!(clean(b"ID3\x04\0\0\0\0\x7f\x7f".to_vec()).is_err());
    }

    #[test]
    fn truncated_audio_containers_are_refused() {
        for broken in [
            b"fLaC\x84\0\0\x40short".to_vec(),
            b"RIFF\x02\0\0\0WAVEdata".to_vec(),
            b"OggS".to_vec(),
        ] {
            assert!(clean(broken).is_err());
        }
    }

    #[test]
    fn failures_are_reported_as_refusals_or_as_the_original_error() {
        assert_eq!(failure(refused()), REFUSED);
        assert_eq!(failure(Error::from(ErrorKind::UnexpectedEof)), REFUSED);
        assert_eq!(failure(Error::other("disk full")), "disk full");
        for notice in [chat_notice(), conversion_notice(), status_notice()] {
            assert!(!notice.is_empty());
        }
        assert!(is_photo("image/png"));
        assert!(!is_photo("image/heic"));
    }
}
