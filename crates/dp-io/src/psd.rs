//! Photoshop documents (`.psd`): 8-bit RGB with pixel layers and groups,
//! which is the part of the format most painting programs share.

use std::path::Path;

use dp_core::{painted_bounds, BlendMode, Document, LayerId, LayerProps, Rect};

use crate::interchange::{
    blank, build, paper_pixel, place, straight, walk, Item, Step, BLEND_NAMES, PAPER_LAYER_NAME,
};
use crate::{check_buffer, IoError, LoadedDocument};

pub const PSD_EXTENSION: &str = "psd";
/// Largest side the format allows.
const MAX_PSD_SIDE: u32 = 30_000;
/// Sections of a PSD give their length in 32 bits, with the sign bit unused.
const MAX_SECTION_BYTES: usize = i32::MAX as usize;
/// Largest file read into memory to be opened.
const MAX_FILE_BYTES: u64 = 3 * 1024 * 1024 * 1024;

/// What a group marker in the layer list is for.
const DIVIDER_FOLDER: u32 = 1;
const DIVIDER_END: u32 = 3;

fn unsupported(what: &str) -> IoError {
    IoError::Corrupt(format!("this kind of PSD is not supported: {what}"))
}

// --- Writing ----------------------------------------------------------------

/// Packs one row with the PackBits scheme PSD uses.
fn pack_bits(row: &[u8], out: &mut Vec<u8>) {
    let mut index = 0;
    while index < row.len() {
        let mut run = 1;
        while index + run < row.len() && run < 128 && row[index + run] == row[index] {
            run += 1;
        }
        if run >= 2 {
            out.push((257 - run) as u8);
            out.push(row[index]);
            index += run;
            continue;
        }
        // A stretch with no run of three or more in it, copied as it is.
        let start = index;
        index += 1;
        while index < row.len() && index - start < 128 {
            let repeats =
                index + 2 < row.len() && row[index] == row[index + 1] && row[index] == row[index + 2];
            if repeats {
                break;
            }
            index += 1;
        }
        out.push((index - start - 1) as u8);
        out.extend_from_slice(&row[start..index]);
    }
}

/// One channel of an image, compressed: the compression tag is not
/// included, the row lengths are.
fn packed_channel(rows: impl Iterator<Item = Vec<u8>>) -> (Vec<u8>, Vec<u8>) {
    let (mut lengths, mut data) = (Vec::new(), Vec::new());
    for row in rows {
        let before = data.len();
        pack_bits(&row, &mut data);
        lengths.extend_from_slice(&((data.len() - before) as u16).to_be_bytes());
    }
    (lengths, data)
}

/// A layer as the layer list of the file describes it.
struct Record {
    rect: Rect,
    props: LayerProps,
    /// Set for the two records that mark a group.
    divider: Option<u32>,
    /// Alpha, red, green, blue, each compressed and with its tag.
    channels: [Vec<u8>; 4],
}

impl Record {
    fn marker(props: LayerProps, divider: u32) -> Self {
        let empty = || 1u16.to_be_bytes().to_vec();
        Self {
            rect: Rect::EMPTY,
            props,
            divider: Some(divider),
            channels: [empty(), empty(), empty(), empty()],
        }
    }

    /// A pixel layer from canvas-sized premultiplied `pixels`, cropped to
    /// what is painted.
    fn layer(props: LayerProps, bounds: Rect, pixels: &[u8]) -> Self {
        let rect = painted_bounds(bounds, pixels);
        let pixels = straight(pixels);
        let stride = bounds.width as usize * 4;
        // Channel order in the file: alpha is -1, then red, green, blue.
        let channels = [3usize, 0, 1, 2].map(|channel| {
            let rows = (rect.y..rect.y + rect.height).map(|y| {
                let row = &pixels[y as usize * stride..][rect.x as usize * 4..][..rect.width as usize * 4];
                row.chunks_exact(4).map(|pixel| pixel[channel]).collect::<Vec<u8>>()
            });
            let (lengths, data) = packed_channel(rows);
            [&1u16.to_be_bytes()[..], &lengths, &data].concat()
        });
        Self { rect, props, divider: None, channels }
    }

    fn write(&self, out: &mut Vec<u8>) {
        let Rect { x, y, width, height } = self.rect;
        for edge in [y, x, y + height, x + width] {
            out.extend_from_slice(&(edge as i32).to_be_bytes());
        }
        out.extend_from_slice(&4u16.to_be_bytes());
        for (id, channel) in [-1i16, 0, 1, 2].iter().zip(&self.channels) {
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&(channel.len() as u32).to_be_bytes());
        }
        out.extend_from_slice(b"8BIM");
        let key = BLEND_NAMES.iter().find(|(mode, ..)| *mode == self.props.blend).map_or(b"norm", |n| n.2);
        out.extend_from_slice(key);
        out.push((self.props.opacity.clamp(0.0, 1.0) * 255.0).round() as u8);
        out.push(u8::from(self.props.clip));
        // Bit 0: transparency protected. Bit 1: hidden. Bit 3: bit 4 means
        // something. Bit 4: the pixels do not matter, as for group markers.
        let mut flags = 0b1000u8;
        flags |= u8::from(self.props.alpha_lock);
        flags |= u8::from(!self.props.visible) << 1;
        flags |= u8::from(self.divider.is_some()) << 4;
        out.push(flags);
        out.push(0);

        let mut extra = Vec::new();
        extra.extend_from_slice(&0u32.to_be_bytes()); // no layer mask
        extra.extend_from_slice(&0u32.to_be_bytes()); // no blending ranges
                                                      // The old-style name: one byte of length, then at most 255 bytes,
                                                      // padded so the whole is a multiple of four. Programs that know
                                                      // better read the Unicode name below.
        let ascii: Vec<u8> = self
            .props
            .name
            .chars()
            .map(|c| if c.is_ascii() && !c.is_control() { c as u8 } else { b'?' })
            .take(255)
            .collect();
        extra.push(ascii.len() as u8);
        extra.extend_from_slice(&ascii);
        extra.resize(extra.len().next_multiple_of(4), 0);
        // Blocks are padded to a multiple of four, which every reader accepts.
        let mut block = |key: &[u8; 4], mut data: Vec<u8>| {
            data.resize(data.len().next_multiple_of(4), 0);
            extra.extend_from_slice(b"8BIM");
            extra.extend_from_slice(key);
            extra.extend_from_slice(&(data.len() as u32).to_be_bytes());
            extra.extend_from_slice(&data);
        };
        let utf16: Vec<u16> = self.props.name.encode_utf16().take(255).collect();
        let mut name = (utf16.len() as u32).to_be_bytes().to_vec();
        name.extend(utf16.iter().flat_map(|unit| unit.to_be_bytes()));
        block(b"luni", name);
        if let Some(divider) = self.divider {
            block(b"lsct", divider.to_be_bytes().to_vec());
        }
        out.extend_from_slice(&(extra.len() as u32).to_be_bytes());
        out.extend_from_slice(&extra);
    }
}

/// Writes `document` as a PSD. `layer_pixels` supplies each layer's
/// premultiplied RGBA8 pixels and `merged` is the opaque flattened image.
/// The paper becomes a layer of its colour at the bottom.
pub fn export_psd(
    path: &Path,
    document: &Document,
    mut layer_pixels: impl FnMut(LayerId) -> Vec<u8>,
    merged: &[u8],
) -> Result<(), IoError> {
    let (width, height) = (document.width(), document.height());
    check_buffer(width, height, merged)?;
    if width > MAX_PSD_SIDE || height > MAX_PSD_SIDE {
        return Err(IoError::TooLarge { width, height, max: MAX_PSD_SIDE });
    }
    let bounds = document.bounds();

    // Bottom layer first, as the file lists them. A group is a marker, its
    // contents, and then the folder itself.
    let paper = paper_pixel(document).repeat(width as usize * height as usize);
    let mut records = vec![Record::layer(LayerProps::new(PAPER_LAYER_NAME), bounds, &paper)];
    drop(paper);
    walk(document, &mut |step| {
        records.push(match step {
            Step::EnterFolder => Record::marker(LayerProps::new("</Layer group>"), DIVIDER_END),
            Step::LeaveFolder(folder) => Record::marker(folder.props.clone(), DIVIDER_FOLDER),
            Step::Layer(layer) => {
                let pixels = layer_pixels(layer.id);
                check_buffer(width, height, &pixels)?;
                Record::layer(layer.props.clone(), bounds, &pixels)
            }
        });
        Ok(())
    })?;

    let mut layer_info = (records.len() as i16).to_be_bytes().to_vec();
    for record in &records {
        record.write(&mut layer_info);
    }
    for record in &records {
        for channel in &record.channels {
            layer_info.extend_from_slice(channel);
        }
        if layer_info.len() > MAX_SECTION_BYTES {
            return Err(unsupported(
                "the drawing is too large for a PSD, which holds two gigabytes of layers",
            ));
        }
    }
    layer_info.resize(layer_info.len().next_multiple_of(2), 0);

    let mut file = Vec::new();
    file.extend_from_slice(b"8BPS");
    file.extend_from_slice(&1u16.to_be_bytes());
    file.extend_from_slice(&[0; 6]);
    file.extend_from_slice(&3u16.to_be_bytes()); // channels of the merged image
    file.extend_from_slice(&height.to_be_bytes());
    file.extend_from_slice(&width.to_be_bytes());
    file.extend_from_slice(&8u16.to_be_bytes()); // bits per channel
    file.extend_from_slice(&3u16.to_be_bytes()); // RGB
    file.extend_from_slice(&0u32.to_be_bytes()); // no colour table
    file.extend_from_slice(&0u32.to_be_bytes()); // no image resources
                                                 // Layer and mask section: the layer list, then an empty global mask.
    file.extend_from_slice(&((layer_info.len() + 8) as u32).to_be_bytes());
    file.extend_from_slice(&(layer_info.len() as u32).to_be_bytes());
    file.extend_from_slice(&layer_info);
    file.extend_from_slice(&0u32.to_be_bytes());
    drop(layer_info);

    // The merged image: all the row lengths, then red, green and blue.
    file.extend_from_slice(&1u16.to_be_bytes());
    let stride = width as usize * 4;
    let packed: Vec<(Vec<u8>, Vec<u8>)> = (0..3)
        .map(|channel| {
            packed_channel(
                merged.chunks_exact(stride).map(|row| row.chunks_exact(4).map(|p| p[channel]).collect()),
            )
        })
        .collect();
    for (lengths, _) in &packed {
        file.extend_from_slice(lengths);
    }
    for (_, data) in &packed {
        file.extend_from_slice(data);
    }
    std::fs::write(path, file)?;
    Ok(())
}

// --- Reading ----------------------------------------------------------------

/// A cursor over the bytes of a file that fails instead of running past
/// the end.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], IoError> {
        let end = self.at.checked_add(count).filter(|end| *end <= self.bytes.len());
        let end = end.ok_or_else(|| IoError::Corrupt("the PSD ends before its contents do".to_owned()))?;
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    fn u8(&mut self) -> Result<u8, IoError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, IoError> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().expect("two bytes")))
    }

    fn i16(&mut self) -> Result<i16, IoError> {
        Ok(self.u16()? as i16)
    }

    fn u32(&mut self) -> Result<u32, IoError> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("four bytes")))
    }

    fn i32(&mut self) -> Result<i32, IoError> {
        Ok(self.u32()? as i32)
    }

    /// A reader over the next `count` bytes, which this one skips.
    fn section(&mut self, count: usize) -> Result<Reader<'a>, IoError> {
        Ok(Reader { bytes: self.take(count)?, at: 0 })
    }

    fn rest(&self) -> usize {
        self.bytes.len() - self.at
    }
}

/// Unpacks `rows` rows of `width` bytes each, stored as the row lengths
/// followed by PackBits data.
fn unpack_rows(reader: &mut Reader<'_>, width: usize, rows: usize) -> Result<Vec<u8>, IoError> {
    let lengths: Vec<usize> = (0..rows).map(|_| reader.u16().map(usize::from)).collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(width * rows);
    for length in lengths {
        let mut row = reader.section(length)?;
        let end = out.len() + width;
        while row.rest() > 0 && out.len() < end {
            let header = row.u8()? as i8;
            if header >= 0 {
                let literal = row.take(header as usize + 1)?;
                out.extend_from_slice(&literal[..literal.len().min(end - out.len())]);
            } else if header != -128 {
                let count = (1 - i16::from(header)) as usize;
                let value = row.u8()?;
                out.resize(out.len() + count.min(end - out.len()), value);
            }
        }
        // A short row is padded rather than refused.
        out.resize(end, 0);
    }
    Ok(out)
}

/// One channel of `width` × `height` bytes, in whichever of the two plain
/// encodings the file used.
fn read_channel(reader: &mut Reader<'_>, width: usize, height: usize) -> Result<Vec<u8>, IoError> {
    match reader.u16()? {
        0 => Ok(reader.take(width * height)?.to_vec()),
        1 => unpack_rows(reader, width, height),
        // ZIP, plain or with each row stored as differences.
        kind @ (2 | 3) => {
            use std::io::Read as _;
            let packed = reader.take(reader.rest())?;
            let mut plane = Vec::with_capacity(width * height);
            // No more than the channel holds is ever inflated.
            flate2::read::ZlibDecoder::new(packed).take((width * height) as u64).read_to_end(&mut plane)?;
            plane.resize(width * height, 0);
            if kind == 3 {
                for row in plane.chunks_exact_mut(width) {
                    for index in 1..width {
                        row[index] = row[index].wrapping_add(row[index - 1]);
                    }
                }
            }
            Ok(plane)
        }
        _ => Err(unsupported("its layers are compressed in an unknown way")),
    }
}

/// A layer as read from the layer list, before its pixels.
struct Parsed {
    top: i32,
    left: i32,
    width: u32,
    height: u32,
    /// Channel ids with the length of each one's data.
    channels: Vec<(i16, usize)>,
    props: LayerProps,
    divider: Option<u32>,
}

fn parse_record(reader: &mut Reader<'_>) -> Result<Parsed, IoError> {
    let (top, left, bottom, right) = (reader.i32()?, reader.i32()?, reader.i32()?, reader.i32()?);
    let size = |from: i32, to: i32| u32::try_from(i64::from(to) - i64::from(from)).unwrap_or(0);
    let (width, height) = (size(left, right), size(top, bottom));
    if width > MAX_PSD_SIDE * 2 || height > MAX_PSD_SIDE * 2 {
        return Err(IoError::Corrupt("a layer of the PSD is implausibly large".to_owned()));
    }
    let count = reader.u16()?;
    let channels =
        (0..count).map(|_| Ok((reader.i16()?, reader.u32()? as usize))).collect::<Result<_, IoError>>()?;
    if reader.take(4)? != b"8BIM" {
        return Err(IoError::Corrupt("a layer of the PSD is damaged".to_owned()));
    }
    let key: [u8; 4] = reader.take(4)?.try_into().expect("four bytes");
    let blend = BLEND_NAMES.iter().find(|(_, _, known)| **known == key).map_or(BlendMode::Normal, |n| n.0);
    let opacity = f32::from(reader.u8()?) / 255.0;
    let clip = reader.u8()? != 0;
    let flags = reader.u8()?;
    reader.u8()?;

    let extra_length = reader.u32()? as usize;
    let mut extra = reader.section(extra_length)?;
    let mask_length = extra.u32()? as usize;
    extra.take(mask_length)?;
    let ranges_length = extra.u32()? as usize;
    extra.take(ranges_length)?;
    let name_length = usize::from(extra.u8()?);
    let mut name: String = extra.take(name_length)?.iter().map(|byte| char::from(*byte)).collect();
    extra.take((name_length + 1).next_multiple_of(4) - (name_length + 1))?;

    let mut divider = None;
    // Tagged blocks. Their lengths are padded to two or to four depending
    // on who wrote the file, so the next tag is looked for at each.
    while extra.rest() >= 12 {
        let signature = extra.take(4)?;
        if signature != b"8BIM" && signature != b"8B64" {
            break;
        }
        let key: [u8; 4] = extra.take(4)?.try_into().expect("four bytes");
        let length = extra.u32()? as usize;
        let start = extra.at;
        let mut data = extra.section(length.min(extra.rest()))?;
        match &key {
            b"luni" => {
                let units = data.u32()? as usize;
                let utf16: Vec<u16> = (0..units.min(1024)).map_while(|_| data.u16().ok()).collect();
                name = String::from_utf16_lossy(&utf16);
            }
            b"lsct" => divider = Some(data.u32()?),
            _ => {}
        }
        let is_tag = |at: usize| {
            at == extra.bytes.len()
                || extra.bytes.get(at..at + 4).is_some_and(|tag| tag == b"8BIM" || tag == b"8B64")
        };
        let padded = [length, length.next_multiple_of(2), length.next_multiple_of(4)];
        extra.at =
            padded.iter().map(|length| start + length).find(|at| is_tag(*at)).unwrap_or(extra.bytes.len());
    }

    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    let props = LayerProps {
        name: if name.is_empty() { "Capa".to_owned() } else { name },
        visible: flags & 0b10 == 0,
        opacity,
        blend,
        alpha_lock: flags & 0b1 != 0,
        clip,
        mask_enabled: true,
    };
    Ok(Parsed { top, left, width, height, channels, props, divider })
}

/// Opens a PSD. Only 8-bit RGB documents are read. Layer masks, effects,
/// adjustment layers and text are left out: a text layer comes in as the
/// pixels the file stored for it.
pub fn import_psd(path: &Path, max_side: u32) -> Result<LoadedDocument, IoError> {
    if std::fs::metadata(path)?.len() > MAX_FILE_BYTES {
        return Err(unsupported("the file is too large"));
    }
    let bytes = std::fs::read(path)?;
    let mut reader = Reader { bytes: &bytes, at: 0 };
    if reader.take(4)? != b"8BPS" {
        return Err(IoError::Corrupt("the file is not a PSD".to_owned()));
    }
    if reader.u16()? != 1 {
        return Err(unsupported("it is in the large document format (PSB)"));
    }
    reader.take(6)?;
    let merged_channels = usize::from(reader.u16()?);
    let (height, width) = (reader.u32()?, reader.u32()?);
    let (depth, mode) = (reader.u16()?, reader.u16()?);
    if depth != 8 {
        return Err(unsupported(&format!("it has {depth} bits per channel, not 8")));
    }
    if mode != 3 {
        return Err(unsupported("its colour mode is not RGB"));
    }
    if width == 0 || height == 0 || width > max_side || height > max_side {
        return Err(IoError::TooLarge { width, height, max: max_side });
    }
    let canvas = (width, height);
    for _ in 0..2 {
        // The colour table and the image resources: nothing needed there.
        let length = reader.u32()? as usize;
        reader.take(length)?;
    }

    let section_length = reader.u32()? as usize;
    let mut section = reader.section(section_length)?;
    let mut items: Vec<Item> = Vec::new();
    if section.rest() >= 4 {
        let info_length = section.u32()? as usize;
        let mut info = section.section(info_length.min(section.rest()))?;
        let count = if info.rest() >= 2 { usize::from(info.i16()?.unsigned_abs()) } else { 0 };
        if count > Document::MAX_LAYERS * 4 {
            return Err(IoError::Corrupt("the PSD has far too many layers".to_owned()));
        }
        let parsed: Vec<Parsed> = (0..count).map(|_| parse_record(&mut info)).collect::<Result<_, _>>()?;

        // Folders being read: the id each will have.
        let mut open: Vec<u64> = Vec::new();
        let mut next_id = 1u64;
        for layer in parsed {
            let (w, h) = (layer.width as usize, layer.height as usize);
            let mut planes: [Option<Vec<u8>>; 4] = [None, None, None, None];
            for (id, length) in &layer.channels {
                let mut data = info.section(*length)?;
                // Red, green, blue, and alpha as -1. Masks are skipped.
                let slot = match id {
                    0..=2 => *id as usize,
                    -1 => 3,
                    _ => continue,
                };
                if w > 0 && h > 0 {
                    planes[slot] = Some(read_channel(&mut data, w, h)?);
                }
            }
            match layer.divider {
                Some(DIVIDER_END) => {
                    open.push(next_id);
                    next_id += 1;
                }
                Some(1 | 2) => {
                    // Without its opening marker the folder is dropped and
                    // its layers stay where they are.
                    if let Some(id) = open.pop() {
                        items.push(Item {
                            id,
                            parent: open.last().copied(),
                            props: layer.props,
                            pixels: None,
                        });
                    }
                }
                _ => {
                    let mut pixels = blank(width, height);
                    if w > 0 && h > 0 {
                        let plane = |slot: usize, fallback: u8| {
                            planes[slot].clone().unwrap_or_else(|| vec![fallback; w * h])
                        };
                        let (r, g, b, a) = (plane(0, 0), plane(1, 0), plane(2, 0), plane(3, 255));
                        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [r[i], g[i], b[i], a[i]]).collect();
                        let at = (i64::from(layer.left), i64::from(layer.top));
                        place(&mut pixels, canvas, &rgba, (layer.width, layer.height), at);
                    }
                    let parent = open.last().copied();
                    items.push(Item { id: next_id, parent, props: layer.props, pixels: Some(pixels) });
                    next_id += 1;
                }
            }
        }
    }

    if items.is_empty() {
        // A flattened PSD: the merged image is all there is.
        let compression = reader.u16()?;
        let (w, h) = (width as usize, height as usize);
        let planes: Vec<Vec<u8>> = match compression {
            0 => (0..merged_channels)
                .map(|_| reader.take(w * h).map(<[u8]>::to_vec))
                .collect::<Result<_, _>>()?,
            1 => {
                // Every channel's row lengths come first, then the rows.
                let mut lengths = reader.section(merged_channels * h * 2)?;
                (0..merged_channels)
                    .map(|_| {
                        let mut out = Vec::with_capacity(w * h);
                        for _ in 0..h {
                            let length = usize::from(lengths.u16()?);
                            let mut one = Reader {
                                bytes: &[&(length as u16).to_be_bytes()[..], reader.take(length)?].concat(),
                                at: 0,
                            };
                            out.extend(unpack_rows(&mut one, w, 1)?);
                        }
                        Ok(out)
                    })
                    .collect::<Result<_, IoError>>()?
            }
            _ => return Err(unsupported("its image is ZIP-compressed")),
        };
        if planes.len() < 3 {
            return Err(unsupported("it has fewer than three colour channels"));
        }
        let alpha = planes.get(3);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| [planes[0][i], planes[1][i], planes[2][i], alpha.map_or(255, |alpha| alpha[i])])
            .collect();
        let mut pixels = blank(width, height);
        place(&mut pixels, canvas, &rgba, canvas, (0, 0));
        items.push(Item { id: 1, parent: None, props: LayerProps::new("Capa 1"), pixels: Some(pixels) });
    }
    build(width, height, items)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dp_core::{Edit, History, PixelStore};
    use std::collections::HashMap;

    /// Layer pixels kept in memory, standing in for the GPU.
    #[derive(Default)]
    struct Memory(HashMap<LayerId, Vec<u8>>, u32);

    impl PixelStore for Memory {
        fn read_rect(&mut self, layer: LayerId, _: Rect) -> Vec<u8> {
            self.0[&layer].clone()
        }
        fn write_rect(&mut self, layer: LayerId, _: Rect, pixels: &[u8]) {
            self.0.insert(layer, pixels.to_vec());
        }
        fn create_layer(&mut self, layer: LayerId) {
            self.0.insert(layer, vec![0; (self.1 * self.1 * 4) as usize]);
        }
        fn delete_layer(&mut self, layer: LayerId) {
            self.0.remove(&layer);
        }
    }

    /// A 16 × 16 document: a painted layer, and above it a folder holding a
    /// hidden multiply layer with a half-transparent pixel.
    pub(crate) fn sample() -> (Document, HashMap<LayerId, Vec<u8>>) {
        let mut document = Document::new(16, 16).unwrap();
        document.background = [0.2, 0.4, 0.6];
        let mut store = Memory(HashMap::new(), 16);
        let mut history = History::new(1 << 20);
        let bottom = document.active();
        store.create_layer(bottom);
        let folder = document.new_folder();
        let folder_id = folder.id;
        history.perform(
            Edit::InsertLayer { index: 1, layer: folder, pixels: None },
            &mut document,
            &mut store,
        );
        let mut inner = document.new_layer();
        inner.parent = Some(folder_id);
        inner.props = LayerProps {
            name: "Sombra ñ 影".to_owned(),
            visible: false,
            opacity: 0.5,
            blend: BlendMode::Multiply,
            alpha_lock: true,
            clip: false,
            mask_enabled: true,
        };
        let inner_id = inner.id;
        history.perform(
            Edit::InsertLayer { index: 1, layer: inner, pixels: None },
            &mut document,
            &mut store,
        );

        let mut pixels = vec![0u8; 16 * 16 * 4];
        // A red block from (2, 3) to (9, 5), and noise so rows do not pack to nothing.
        for y in 3..6 {
            for x in 2..10 {
                pixels[(y * 16 + x) * 4..][..4].copy_from_slice(&[255, (x * 20) as u8, (y * 9) as u8, 255]);
            }
        }
        store.0.insert(bottom, pixels);
        let mut pixels = vec![0u8; 16 * 16 * 4];
        // Premultiplied half-transparent green at (15, 15).
        pixels[(15 * 16 + 15) * 4..][..4].copy_from_slice(&[0, 128, 0, 128]);
        store.0.insert(inner_id, pixels);
        (document, store.0)
    }

    fn temp_file(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("drawpaint-{}-{name}", std::process::id()))
    }

    /// Checks a document that went out to a file and came back: the paper as
    /// a layer at the bottom, then the layers as they were.
    pub(crate) fn check_round_trip(
        loaded: &LoadedDocument,
        original: &Document,
        pixels: &HashMap<LayerId, Vec<u8>>,
        keeps_lock: bool,
    ) {
        let layers = loaded.document.layers();
        assert_eq!(layers.len(), original.layers().len() + 1);
        assert_eq!(layers[0].props.name, PAPER_LAYER_NAME);
        let paper = &loaded.layers.iter().find(|(id, _)| *id == layers[0].id).unwrap().1;
        assert!(paper.chunks_exact(4).all(|pixel| pixel == [51, 102, 153, 255]));
        for (read, written) in layers[1..].iter().zip(original.layers()) {
            let mut expected = written.props.clone();
            expected.alpha_lock &= keeps_lock;
            assert_eq!(read.props.name, expected.name);
            assert_eq!((read.props.visible, read.props.blend), (expected.visible, expected.blend));
            assert_eq!(read.props.alpha_lock, expected.alpha_lock);
            assert!((read.props.opacity - expected.opacity).abs() < 0.01);
            assert_eq!(read.is_folder(), written.is_folder());
            // In the same folder, by position.
            let position = |document: &Document, id| document.layers().iter().position(|l| Some(l.id) == id);
            assert_eq!(
                position(&loaded.document, read.parent).map(|index| index - 1),
                position(original, written.parent)
            );
            if !written.is_folder() {
                let got = &loaded.layers.iter().find(|(id, _)| *id == read.id).unwrap().1;
                assert_eq!(got, &pixels[&written.id], "{}", written.props.name);
            }
        }
    }

    #[test]
    fn pack_bits_round_trips_awkward_rows() {
        let rows: [&[u8]; 6] = [
            &[],
            &[7],
            &[1, 1],
            &[1, 2, 3, 3, 3, 3, 4, 5, 5, 6],
            &[9; 300],
            &[0, 1, 0, 1, 0, 1, 1, 1, 1, 1, 1, 0],
        ];
        for row in rows {
            let mut packed = Vec::new();
            pack_bits(row, &mut packed);
            let mut bytes = (packed.len() as u16).to_be_bytes().to_vec();
            bytes.extend(&packed);
            let unpacked = unpack_rows(&mut Reader { bytes: &bytes, at: 0 }, row.len(), 1).unwrap();
            assert_eq!(unpacked, row);
        }
        let long: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 256) as u8).collect();
        let mut packed = Vec::new();
        pack_bits(&long, &mut packed);
        assert!(packed.len() <= long.len() + long.len() / 128 + 1);
    }

    #[test]
    fn documents_survive_a_trip_through_psd() {
        let (document, pixels) = sample();
        let path = temp_file("roundtrip.psd");
        let merged = [10u8, 20, 30, 255].repeat(16 * 16);
        export_psd(&path, &document, |id| pixels[&id].clone(), &merged).unwrap();
        let loaded = import_psd(&path, 4096).unwrap();
        assert_eq!((loaded.document.width(), loaded.document.height()), (16, 16));
        check_round_trip(&loaded, &document, &pixels, true);
        if let Some(dir) = std::env::var_os("DP_TEST_OUTPUT") {
            std::fs::copy(&path, std::path::Path::new(&dir).join("sample.psd")).unwrap();
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn broken_and_unsupported_psds_are_refused() {
        let (document, pixels) = sample();
        let path = temp_file("broken.psd");
        let merged = [10u8, 20, 30, 255].repeat(16 * 16);
        export_psd(&path, &document, |id| pixels[&id].clone(), &merged).unwrap();
        let good = std::fs::read(&path).unwrap();

        let try_with = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = good.clone();
            change(&mut bytes);
            std::fs::write(&path, bytes).unwrap();
            import_psd(&path, 4096)
        };
        assert!(try_with(&|bytes| bytes[0] = b'X').is_err(), "not a PSD");
        assert!(try_with(&|bytes| bytes[5] = 2).is_err(), "PSB");
        assert!(try_with(&|bytes| bytes[23] = 16).is_err(), "16 bits per channel");
        assert!(try_with(&|bytes| bytes[25] = 4).is_err(), "CMYK");
        assert!(try_with(&|_| {}).is_ok(), "untouched, it opens");
        assert!(matches!(import_psd(&path, 8), Err(IoError::TooLarge { .. })));
        // Cut off anywhere, it fails cleanly instead of panicking.
        for length in [0, 10, 26, 40, 100, good.len() / 2, good.len() - 300] {
            let _ = try_with(&|bytes| bytes.truncate(length));
        }
        // Garbage in the layer section does not panic either.
        for seed in 0..200usize {
            let _ = try_with(&|bytes| {
                let at = 34 + (seed * 7919) % (bytes.len() - 34);
                bytes[at] = bytes[at].wrapping_add(1 + (seed % 255) as u8);
            });
        }
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn a_psd_written_by_another_program_opens() {
        // Made with ImageMagick: a red rectangle and a half-transparent
        // blue disc, each on its own layer.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/imagemagick-layers.psd");
        let loaded = import_psd(&path, 4096).unwrap();
        let document = &loaded.document;
        assert_eq!((document.width(), document.height()), (20, 12));
        let described: Vec<(String, [u8; 4], [u8; 4])> = document
            .layers()
            .iter()
            .map(|layer| {
                let pixels = &loaded.layers.iter().find(|(id, _)| *id == layer.id).unwrap().1;
                let at = |x: usize, y: usize| pixels[(y * 20 + x) * 4..][..4].try_into().unwrap();
                (layer.props.name.clone(), at(4, 4), at(14, 6))
            })
            .collect();
        assert!(
            described.iter().any(|(_, red, blue)| *red == [255, 0, 0, 255] && blue[3] == 0),
            "{described:?}"
        );
        assert!(
            described.iter().any(|(_, red, blue)| red[3] == 0 && *blue == [0, 0, 128, 128]),
            "{described:?}"
        );
    }
}
