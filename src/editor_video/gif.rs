//! Encoder GIF89a bawaan RC9 (tanpa FFmpeg, tanpa crate baru).
//!
//! Palet tetap kubus warna 6x6x6 (216 warna) + 40 abu-abu:
//! cukup untuk rekaman layar/teks, deterministik, dan hemat RAM
//! karena frame ditulis streaming satu per satu (tidak pernah
//! menahan seluruh animasi). Kompresi LZW standar GIF dengan
//! code size tumbuh 8->12 bit dan clear code saat kamus penuh.

use crate::config::tr;
use std::io::Write;

/// Satu frame RGBA rapat untuk encoder GIF.
pub struct GifFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
    /// Jeda frame ini dalam centisecond (1/100 detik).
    pub delay_cs: u16,
}

const PALETTE_SIZE: usize = 256;

/// Palet global: indeks 0..216 kubus 6x6x6, 216..256 abu-abu.
fn palette_entry(index: usize) -> [u8; 3] {
    if index < 216 {
        let r = index / 36;
        let g = (index % 36) / 6;
        let b = index % 6;
        [(r * 51) as u8, (g * 51) as u8, (b * 51) as u8]
    } else {
        let gray = ((index - 216) * 255 / 39) as u8;
        [gray, gray, gray]
    }
}

/// Kuantisasi satu piksel ke indeks palet terdekat (kubus atau
/// abu-abu, mana yang galatnya lebih kecil).
fn quantize(r: u8, g: u8, b: u8) -> u8 {
    let level = |value: u8| ((value as u16 * 5 + 127) / 255) as usize;
    let (lr, lg, lb) = (level(r), level(g), level(b));
    let cube = lr * 36 + lg * 6 + lb;
    let cube_rgb = palette_entry(cube);
    let cube_error = color_error([r, g, b], cube_rgb);
    // Abu-abu terdekat dari luminansi.
    let luma = ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000) as usize;
    let gray_index = 216 + (luma * 39 + 127) / 255;
    let gray_rgb = palette_entry(gray_index.min(255));
    if color_error([r, g, b], gray_rgb) < cube_error {
        gray_index.min(255) as u8
    } else {
        cube as u8
    }
}

fn color_error(a: [u8; 3], b: [u8; 3]) -> u32 {
    (0..3)
        .map(|channel| {
            let diff = a[channel] as i32 - b[channel] as i32;
            (diff * diff) as u32
        })
        .sum()
}

/// Penulis GIF streaming. Buat sekali, `write_frame` per frame,
/// lalu `finish`.
pub struct GifWriter<W: Write> {
    writer: W,
    width: u16,
    height: u16,
    frames_written: u32,
}

impl<W: Write> GifWriter<W> {
    pub fn new(mut writer: W, width: u32, height: u32) -> std::io::Result<Self> {
        if width == 0 || height == 0 || width > u16::MAX as u32 || height > u16::MAX as u32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                tr("dimensi GIF tidak valid", "invalid GIF dimensions"),
            ));
        }
        writer.write_all(b"GIF89a")?;
        writer.write_all(&(width as u16).to_le_bytes())?;
        writer.write_all(&(height as u16).to_le_bytes())?;
        // Global color table 256 warna (flag 0xF7), background 0.
        writer.write_all(&[0xF7, 0, 0])?;
        for index in 0..PALETTE_SIZE {
            writer.write_all(&palette_entry(index))?;
        }
        // NETSCAPE2.0 loop tak terbatas.
        writer.write_all(&[
            0x21, 0xFF, 11, b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.', b'0', 3, 1,
            0, 0, 0,
        ])?;
        Ok(Self {
            writer,
            width: width as u16,
            height: height as u16,
            frames_written: 0,
        })
    }

    pub fn frames_written(&self) -> u32 {
        self.frames_written
    }

    pub fn write_frame(&mut self, frame: GifFrame<'_>) -> std::io::Result<()> {
        if frame.width != self.width as u32 || frame.height != self.height as u32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                tr(
                    "ukuran frame GIF tidak cocok dengan kanvas",
                    "GIF frame size does not match the canvas",
                ),
            ));
        }
        let pixels = frame.width as usize * frame.height as usize;
        if frame.rgba.len() < pixels * 4 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                tr("buffer frame GIF kurang", "GIF frame buffer is too small"),
            ));
        }
        // Graphic Control Extension: delay, tanpa transparansi.
        self.writer.write_all(&[0x21, 0xF9, 4, 0])?;
        self.writer
            .write_all(&frame.delay_cs.max(2).to_le_bytes())?;
        self.writer.write_all(&[0, 0])?;
        // Image descriptor.
        self.writer.write_all(&[0x2C])?;
        self.writer.write_all(&0u16.to_le_bytes())?;
        self.writer.write_all(&0u16.to_le_bytes())?;
        self.writer.write_all(&self.width.to_le_bytes())?;
        self.writer.write_all(&self.height.to_le_bytes())?;
        self.writer.write_all(&[0])?;
        let indices: Vec<u8> = frame.rgba[..pixels * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| quantize(pixel[0], pixel[1], pixel[2]))
            .collect();
        lzw_encode(&mut self.writer, &indices)?;
        self.frames_written += 1;
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<W> {
        if self.frames_written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                tr("GIF tanpa frame", "GIF has no frames"),
            ));
        }
        self.writer.write_all(&[0x3B])?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

/// LZW GIF: minimum code size 8, clear=256, EOI=257, kamus
/// sampai 4096 entri lalu clear ulang. Keluaran dibungkus
/// sub-blok maksimal 255 byte.
fn lzw_encode<W: Write>(writer: &mut W, indices: &[u8]) -> std::io::Result<()> {
    const MIN_CODE_SIZE: u8 = 8;
    const CLEAR: u16 = 256;
    const EOI: u16 = 257;
    writer.write_all(&[MIN_CODE_SIZE])?;

    let mut bit_buffer: u32 = 0;
    let mut bit_count: u32 = 0;
    let mut block: Vec<u8> = Vec::with_capacity(255);
    let mut emit = |code: u16, code_size: u32, block: &mut Vec<u8>| -> std::io::Result<()> {
        bit_buffer |= (code as u32) << bit_count;
        bit_count += code_size;
        while bit_count >= 8 {
            block.push((bit_buffer & 0xFF) as u8);
            bit_buffer >>= 8;
            bit_count -= 8;
            if block.len() == 255 {
                writer.write_all(&[255])?;
                writer.write_all(block)?;
                block.clear();
            }
        }
        Ok(())
    };

    // Kamus: (prefix code, byte berikutnya) -> code. Array
    // datar 4096x256 terlalu besar; HashMap hanya entri terpakai.
    let mut dictionary: std::collections::HashMap<(u16, u8), u16> =
        std::collections::HashMap::new();
    let mut next_code: u16 = EOI + 1;
    let mut code_size: u32 = MIN_CODE_SIZE as u32 + 1;

    emit(CLEAR, code_size, &mut block)?;
    let mut prefix: Option<u16> = None;
    for &index in indices {
        match prefix {
            None => prefix = Some(index as u16),
            Some(current) => {
                if let Some(&code) = dictionary.get(&(current, index)) {
                    prefix = Some(code);
                } else {
                    emit(current, code_size, &mut block)?;
                    if next_code < 4096 {
                        dictionary.insert((current, index), next_code);
                        next_code += 1;
                        if next_code > (1u16 << code_size) && code_size < 12 {
                            code_size += 1;
                        }
                    } else {
                        emit(CLEAR, code_size, &mut block)?;
                        dictionary.clear();
                        next_code = EOI + 1;
                        code_size = MIN_CODE_SIZE as u32 + 1;
                    }
                    prefix = Some(index as u16);
                }
            }
        }
    }
    if let Some(current) = prefix {
        emit(current, code_size, &mut block)?;
    }
    emit(EOI, code_size, &mut block)?;
    if bit_count > 0 {
        block.push((bit_buffer & 0xFF) as u8);
    }
    if !block.is_empty() {
        writer.write_all(&[block.len() as u8])?;
        writer.write_all(&block)?;
    }
    writer.write_all(&[0])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decoder LZW GIF minimal khusus test: membuktikan keluaran
    /// encoder dapat dibaca kembali persis (round-trip indeks).
    fn lzw_decode(data: &[u8], expected_len: usize) -> Vec<u8> {
        let mut bit_buffer: u32 = 0;
        let mut bit_count: u32 = 0;
        let mut byte_index = 0usize;
        let read_code = |code_size: u32,
                         bit_buffer: &mut u32,
                         bit_count: &mut u32,
                         byte_index: &mut usize|
         -> Option<u16> {
            while *bit_count < code_size {
                let byte = *data.get(*byte_index)?;
                *byte_index += 1;
                *bit_buffer |= (byte as u32) << *bit_count;
                *bit_count += 8;
            }
            let code = (*bit_buffer & ((1u32 << code_size) - 1)) as u16;
            *bit_buffer >>= code_size;
            *bit_count -= code_size;
            Some(code)
        };
        let mut table: Vec<Vec<u8>> = (0..256).map(|value| vec![value as u8]).collect();
        table.push(Vec::new()); // clear
        table.push(Vec::new()); // eoi
        let mut code_size = 9u32;
        let mut previous: Option<Vec<u8>> = None;
        let mut output = Vec::new();
        while output.len() < expected_len {
            let Some(code) = read_code(code_size, &mut bit_buffer, &mut bit_count, &mut byte_index)
            else {
                break;
            };
            if code == 256 {
                table.truncate(258);
                code_size = 9;
                previous = None;
                continue;
            }
            if code == 257 {
                break;
            }
            let entry = if (code as usize) < table.len() {
                table[code as usize].clone()
            } else if let Some(prev) = &previous {
                let mut entry = prev.clone();
                entry.push(prev[0]);
                entry
            } else {
                break;
            };
            output.extend_from_slice(&entry);
            if let Some(prev) = &previous {
                let mut new_entry = prev.clone();
                new_entry.push(entry[0]);
                table.push(new_entry);
                if table.len() >= (1usize << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
            previous = Some(entry);
        }
        output.truncate(expected_len);
        output
    }

    #[test]
    fn gif_round_trip_header_dan_lzw() {
        // Frame 64x64 gradien + pola berulang (menguji kamus LZW
        // melewati batas code size 9->10 bit).
        let mut rgba = Vec::new();
        for y in 0..64u32 {
            for x in 0..64u32 {
                rgba.extend_from_slice(&[(x * 4) as u8, (y * 4) as u8, ((x + y) * 2) as u8, 255]);
            }
        }
        let mut bytes: Vec<u8> = Vec::new();
        {
            let mut gif = GifWriter::new(&mut bytes, 64, 64).unwrap();
            gif.write_frame(GifFrame {
                width: 64,
                height: 64,
                rgba: &rgba,
                delay_cs: 10,
            })
            .unwrap();
            gif.write_frame(GifFrame {
                width: 64,
                height: 64,
                rgba: &rgba,
                delay_cs: 10,
            })
            .unwrap();
            gif.finish().unwrap();
        }
        assert_eq!(&bytes[..6], b"GIF89a");
        assert_eq!(bytes[bytes.len() - 1], 0x3B);
        // Temukan image descriptor pertama, decode LZW-nya.
        let header_len = 6 + 7 + 256 * 3 + 19 + 8 + 10;
        assert_eq!(bytes[header_len - 10], 0x2C);
        let mut data = Vec::new();
        let mut cursor = header_len + 1; // lewati min code size
        loop {
            let block_len = bytes[cursor] as usize;
            cursor += 1;
            if block_len == 0 {
                break;
            }
            data.extend_from_slice(&bytes[cursor..cursor + block_len]);
            cursor += block_len;
        }
        let decoded = lzw_decode(&data, 64 * 64);
        let expected: Vec<u8> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| quantize(pixel[0], pixel[1], pixel[2]))
            .collect();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn gif_tolak_dimensi_dan_frame_salah() {
        assert!(GifWriter::new(Vec::new(), 0, 10).is_err());
        let mut gif = GifWriter::new(Vec::new(), 4, 4).unwrap();
        assert!(
            gif.write_frame(GifFrame {
                width: 2,
                height: 2,
                rgba: &[0; 16],
                delay_cs: 10,
            })
            .is_err()
        );
        assert!(gif.finish().is_err(), "tanpa frame harus gagal");
    }
}
