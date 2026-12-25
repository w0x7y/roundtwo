//! Smaller versions of stored media. PNG and WAV keep every pixel and sample. JPEG and video lose a
//! little, so they only count when a comparison with the original scores well.

use std::fs;
use std::io::BufReader;
use std::path::Path;
use std::process::{Command, Stdio};

/// VMAF scores run to 100. From about 93, people can't tell a copy from its original.
const LEAST_QUALITY: f64 = 93.0;

pub enum Kept {
    /// Already small, or a kind of file that would lose something, such as transparency.
    AsIs,
    Quality(f64),
}

pub fn has_ffmpeg() -> bool {
    run("ffmpeg", &["-version"]).is_some()
}

/// Whether `shrink` handles this file, and whether that takes ffmpeg.
pub fn needs_ffmpeg(extension: &str) -> Option<bool> {
    match extension {
        "png" => Some(false),
        "jpg" | "jpeg" | "wav" | "mp4" | "m4v" | "mov" | "webm" => Some(true),
        _ => None,
    }
}

/// Writes a smaller version to `part` and returns the extension it should get.
pub fn shrink(from: &Path, part: &Path) -> Result<&'static str, Kept> {
    let extension = from.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let (Some(input), Some(output)) = (from.to_str(), part.to_str()) else {
        return Err(Kept::AsIs);
    };
    let (new_extension, most_percent) = match extension {
        "png" => {
            let small = lossless_webp(from).ok_or(Kept::AsIs)?;
            fs::write(part, small).map_err(|_| Kept::AsIs)?;
            ("webp", 100)
        }
        "wav" => {
            encode(input, output, &["-map", "0:a:0", "-c:a", "flac", "-compression_level", "8", "-f", "flac"])?;
            // Comparing as 64-bit samples also catches 32-bit recordings, which FLAC would round.
            let samples = |path| run("ffmpeg", &["-v", "error", "-nostdin", "-i", path, "-map", "0:a:0", "-c:a", "pcm_f64le", "-f", "md5", "-"]);
            if samples(input).is_none_or(|sum| Some(sum) != samples(output)) {
                return Err(Kept::AsIs);
            }
            ("flac", 100)
        }
        "jpg" | "jpeg" => {
            let bytes = fs::read(from).map_err(|_| Kept::AsIs)?;
            let has = |text: &[u8]| bytes.windows(text.len()).any(|part| part == text);
            if has(b"ICC_PROFILE\0") && !has(b"sRGB") {
                return Err(Kept::AsIs); // Wide colors would come out wrong.
            }
            encode(input, output, &["-map", "0:v:0", "-c:v", "libwebp", "-quality", "90", "-f", "webp"])?;
            check_quality(input, output)?;
            ("webp", 90)
        }
        _ => {
            let about = run("ffprobe", &["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=pix_fmt:stream_tags=alpha_mode", "-of", "default", input])
                .ok_or(Kept::AsIs)?;
            if ["yuva", "rgba", "bgra", "argb", "abgr", "gbrap", "alpha_mode=1"].iter().any(|alpha| about.contains(alpha)) {
                return Err(Kept::AsIs);
            }
            encode(input, output, &[
                "-map", "0:v:0", "-map", "0:a?", "-c:a", "copy", "-c:v", "libsvtav1", "-crf", "26", "-preset", "6",
                "-pix_fmt", "yuv420p10le", "-fps_mode", "passthrough", "-movflags", "+faststart", "-f", "mp4",
            ])?;
            if percent(from, part) > 80 {
                return Err(Kept::AsIs); // Skips the slow comparison.
            }
            check_quality(input, output)?;
            ("small.mp4", 80)
        }
    };
    if percent(from, part) >= most_percent {
        return Err(Kept::AsIs);
    }
    Ok(new_extension)
}

fn percent(from: &Path, part: &Path) -> u64 {
    let size = |path| fs::metadata(path).map_or(0, |m| m.len());
    size(part) * 100 / size(from).max(1)
}

/// Runs at low priority, because this happens while someone is working. Returns everything it printed.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let mut command = if cfg!(unix) {
        let mut nice = Command::new("nice");
        nice.args(["-n", "19", program]);
        nice
    } else {
        Command::new(program)
    };
    let out = command.args(args).stdin(Stdio::null()).output().ok()?;
    let text = [out.stdout, out.stderr].concat();
    out.status.success().then(|| String::from_utf8_lossy(&text).into_owned())
}

fn encode(input: &str, output: &str, options: &[&str]) -> Result<(), Kept> {
    let args = [&["-v", "error", "-nostdin", "-y", "-i", input], options, &[output]].concat();
    run("ffmpeg", &args).map(drop).ok_or(Kept::AsIs)
}

fn check_quality(original: &str, copy: &str) -> Result<(), Kept> {
    let filter = "[0:v]format=yuv420p,setpts=PTS-STARTPTS[a];[1:v]format=yuv420p,setpts=PTS-STARTPTS[b];[a][b]libvmaf=n_threads=4";
    let score = run("ffmpeg", &["-hide_banner", "-nostdin", "-i", copy, "-i", original, "-lavfi", filter, "-f", "null", "-"])
        .and_then(|text| text.split("VMAF score: ").nth(1)?.split_whitespace().next()?.parse().ok())
        .ok_or(Kept::AsIs)?;
    if score < LEAST_QUALITY { Err(Kept::Quality(score)) } else { Ok(()) }
}

/// Smaller WebP bytes that decode to exactly the same pixels, or None to keep the PNG.
fn lossless_webp(path: &Path) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(BufReader::new(fs::File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    // WebP output here has 8 bits, one frame and no color profile. Anything richer stays a PNG.
    if info.bit_depth == png::BitDepth::Sixteen
        || info.icc_profile.is_some()
        || info.is_animated()
        || (info.gama_chunk.is_some() && info.srgb.is_none())
    {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    pixels.truncate(frame.buffer_size());
    if frame.color_type == png::ColorType::GrayscaleAlpha {
        pixels = pixels.as_chunks().0.iter().flat_map(|&[gray, alpha]| [gray, gray, gray, alpha]).collect();
    }

    let mut config = webp::WebPConfig::new().ok()?;
    config.lossless = 1;
    config.method = 6;
    config.quality = 75.0;
    config.exact = 1;
    let webp = webp::Encoder::from_rgba(&pixels, frame.width, frame.height)
        .encode_advanced(&config)
        .ok()?;
    let decoded = webp::Decoder::new(&webp).decode()?;
    let same = if decoded.is_alpha() {
        *decoded == *pixels
    } else {
        let opaque = pixels.as_chunks().0.iter().map(|&[r, g, b, a]| (a == 255).then_some([r, g, b]));
        opaque.eq(decoded.as_chunks().0.iter().copied().map(Some))
    };
    (same && webp.len() < fs::metadata(path).ok()?.len() as usize).then(|| webp.to_vec())
}
