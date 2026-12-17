//! Derived, disposable RGBA thumbnails. The original image remains authoritative.
use anyhow::{Context, Result, ensure};
use cpui::Bitmap;
use sha2::{Digest, Sha256};
use std::{fs, io::{Cursor, Read}, path::Path, sync::atomic::{AtomicUsize, Ordering}};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 460;
const MAX_PIXELS: u64 = 12_000_000;
const DISK_LIMIT: u64 = 256 * 1024 * 1024;
const HEADER: usize = 40;

fn check(w: u32, h: u32) -> Result<()> {
    ensure!(w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS, "Invalid poster dimensions");
    Ok(())
}

fn pixels(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    if bytes.starts_with(b"\x89PNG") {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        check(reader.info().width, reader.info().height)?;
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf)?;
        buf.truncate(info.buffer_size());
        let rgba = match info.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::Rgb => rgb(&buf),
            png::ColorType::Grayscale => buf.iter().flat_map(|&v| [v, v, v, 255]).collect(),
            png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            png::ColorType::Indexed => anyhow::bail!("Unexpanded palette"),
        };
        return Ok((info.width, info.height, rgba));
    }
    if bytes.starts_with(b"\xff\xd8") {
        use zune_jpeg::{JpegDecoder, zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions}};
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        decoder.decode_headers()?;
        let info = decoder.info().context("Missing JPEG dimensions")?;
        let (w, h) = (info.width as u32, info.height as u32);
        check(w, h)?;
        return Ok((w, h, decoder.decode()?));
    }
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes))?;
    let (w, h) = decoder.dimensions();
    check(w, h)?;
    decoder.set_memory_limit(64 * 1024 * 1024);
    let mut buf = vec![0; decoder.output_buffer_size().context("Invalid WebP dimensions")?];
    decoder.read_image(&mut buf)?;
    Ok((w, h, if decoder.has_alpha() { buf } else { rgb(&buf) }))
}

fn rgb(buf: &[u8]) -> Vec<u8> {
    buf.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect()
}

// Average the source area for each output pixel, preserving aspect ratio and alpha.
fn shrink(w: u32, h: u32, src: Vec<u8>) -> (u32, u32, Vec<u8>) {
    if w <= WIDTH && h <= HEIGHT { return (w, h, src); }
    let scale = (WIDTH as f64 / w as f64).min(HEIGHT as f64 / h as f64);
    let tw = ((w as f64 * scale).round() as u32).max(1);
    let th = ((h as f64 * scale).round() as u32).max(1);
    let mut dst = Vec::with_capacity((tw * th * 4) as usize);
    for y in 0..th {
        let y0 = (y as u64 * h as u64 / th as u64) as u32;
        let y1 = ((y + 1) as u64 * h as u64 / th as u64) as u32;
        for x in 0..tw {
            let x0 = (x as u64 * w as u64 / tw as u64) as u32;
            let x1 = ((x + 1) as u64 * w as u64 / tw as u64) as u32;
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                let row = (sy * w) as usize;
                for p in src[(row + x0 as usize)*4..(row + x1 as usize)*4].chunks_exact(4) {
                    for i in 0..4 { sum[i] += u32::from(p[i]); }
                }
            }
            let n = (x1 - x0) * (y1 - y0);
            dst.extend(sum.map(|v| ((v + n / 2) / n) as u8));
        }
    }
    (tw, th, dst)
}

fn read(path: &Path, fingerprint: &[u8]) -> Option<Bitmap> {
    let mut file = fs::File::open(path).ok()?;
    let mut header = [0u8; HEADER];
    file.read_exact(&mut header).ok()?;
    if header[..16] != fingerprint[..16] { return None; }
    let w = u32::from_le_bytes(header[16..20].try_into().ok()?);
    let h = u32::from_le_bytes(header[20..24].try_into().ok()?);
    if w == 0 || h == 0 || w > WIDTH || h > HEIGHT { return None; }
    let mut rgba = vec![0; (w * h * 4) as usize];
    file.read_exact(&mut rgba).ok()?;
    if Sha256::digest(&rgba)[..16] != header[24..] { return None; }
    Bitmap::from_rgba(w, h, rgba)
}

// Sweep only our own derived files, never the provider cache. Amortize directory scans.
fn prune(dir: &Path) -> std::io::Result<()> {
    static WRITES: AtomicUsize = AtomicUsize::new(0);
    if WRITES.fetch_add(1, Ordering::Relaxed) % 32 != 0 { return Ok(()); }
    let mut files = Vec::new();
    let mut total = 0;
    for entry in fs::read_dir(dir)?.flatten() {
        if entry.path().extension().is_none_or(|s| s != "rgba") { continue; }
        if let Ok(meta) = entry.metadata() {
            total += meta.len();
            files.push((meta.modified().ok(), meta.len(), entry.path()));
        }
    }
    if total > DISK_LIMIT {
        files.sort_unstable();
        for (_, size, path) in files {
            if total <= DISK_LIMIT * 7 / 8 { break; }
            if fs::remove_file(path).is_ok() { total -= size; }
        }
    }
    Ok(())
}

pub(super) fn decode(original: &Path, bytes: &[u8]) -> Result<Bitmap> {
    let dir = original.parent().unwrap().join("thumb-v1");
    let path = dir.join(original.file_stem().unwrap()).with_extension("rgba");
    let fingerprint = Sha256::digest(bytes);
    if let Some(bitmap) = read(&path, &fingerprint) { return Ok(bitmap); }
    let (w, h, src) = pixels(bytes)?;
    ensure!(src.len() == (w * h * 4) as usize, "Invalid cover size");
    let (w, h, rgba) = shrink(w, h, src);
    if w * h >= 4096 && fs::create_dir_all(&dir).is_ok() {
        let mut data = Vec::with_capacity(HEADER + rgba.len());
        data.extend_from_slice(&fingerprint[..16]);
        data.extend_from_slice(&w.to_le_bytes());
        data.extend_from_slice(&h.to_le_bytes());
        data.extend_from_slice(&Sha256::digest(&rgba)[..16]);
        data.extend_from_slice(&rgba);
        let tmp = path.with_extension(uuid::Uuid::new_v4().to_string());
        if fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, &path)).is_err() {
            let _ = fs::remove_file(tmp);
        } else {
            let _ = prune(&dir);
        }
    }
    Bitmap::from_rgba(w, h, rgba).context("Invalid thumbnail size")
}