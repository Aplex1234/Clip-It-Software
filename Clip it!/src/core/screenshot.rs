//! One-shot desktop capture using the video display and resolution with independent quality.
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use chrono::Local;
use image::{
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    imageops, ExtendedColorType, ImageEncoder, RgbImage,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use super::{
    config::{self, Settings},
    video_recorder::compute_output_size,
    winutil,
};

pub(super) struct SavedScreenshot {
    pub path: PathBuf,
    pub clipboard_failed: bool,
}

/// Copies a file so it can be pasted into a chat or folder.
pub(crate) fn copy_file(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    arboard::Clipboard::new()?.set().file_list(&[path])?;
    Ok(())
}

pub(crate) fn copy_image(image: &image::RgbaImage) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new()?;
    clipboard.set_image(arboard::ImageData {
        width: image.width() as usize,
        height: image.height() as usize,
        bytes: std::borrow::Cow::Borrowed(image.as_raw()),
    })?;
    Ok(())
}

/// Called on a dedicated worker so DPI settings and PNG compression stay off the UI thread.
pub(super) fn save(settings: &Settings) -> Result<SavedScreenshot> {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let displays = winutil::enumerate_monitors();
    let display = displays
        .iter()
        .find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
        .context("Selected monitor unavailable")?;
    let width = display.right - display.left;
    let height = display.bottom - display.top;
    let name = Local::now()
        .format("Screenshot %Y-%m-%d %H-%M-%S-%3f")
        .to_string();
    let pixels = capture(display.left, display.top, width, height)?;
    write_image(
        &config::screenshots_folder(settings),
        &name,
        width as u32,
        height as u32,
        pixels,
        settings,
    )
}

fn capture(left: i32, top: i32, width: i32, height: i32) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0, "Invalid display size");
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(None);
        ensure!(!screen.is_invalid(), "Cannot access desktop");
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let result = (|| -> Result<()> {
            ensure!(
                !memory.is_invalid() && !bitmap.is_invalid(),
                "Cannot allocate bitmap"
            );
            let previous = SelectObject(memory, bitmap.into());
            ensure!(!previous.is_invalid(), "Cannot select bitmap");
            let copied = BitBlt(
                memory,
                0,
                0,
                width,
                height,
                Some(screen),
                left,
                top,
                SRCCOPY | CAPTUREBLT,
            );
            // GetDIBits requires the bitmap to be deselected first.
            let _ = SelectObject(memory, previous);
            copied.context("Desktop capture failed")?;
            let rows = GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            ensure!(rows == height, "Incomplete desktop capture");
            Ok(())
        })();
        let _ = DeleteDC(memory);
        let _ = DeleteObject(bitmap.into());
        ReleaseDC(None, screen);
        result?;
    }
    Ok(pixels)
}

// Repack only our own Low JPEGs. The quantized image data stays unchanged.
fn compact_jpeg(bytes: Vec<u8>) -> Vec<u8> {
    use libjpeg_turbo_rs::{read_coefficients, write_coefficients_optimized};
    match read_coefficients(&bytes).and_then(|c| write_coefficients_optimized(&c)) {
        Ok(smaller) if smaller.len() < bytes.len() => smaller,
        _ => bytes,
    }
}

fn write_image(
    folder: &Path,
    name: &str,
    width: u32,
    height: u32,
    mut pixels: Vec<u8>,
    settings: &Settings,
) -> Result<SavedScreenshot> {
    // Compact GDI's BGRX into RGB in place before resizing or encoding.
    for index in 0..pixels.len() / 4 {
        let src = index * 4;
        let dst = index * 3;
        let (b, g, r) = (pixels[src], pixels[src + 1], pixels[src + 2]);
        pixels[dst..dst + 3].copy_from_slice(&[r, g, b]);
    }
    pixels.truncate(pixels.len() / 4 * 3);
    let source = RgbImage::from_raw(width, height, pixels).context("Invalid bitmap size")?;
    let size = compute_output_size(width, height, &settings.video_resolution);
    let image = if size.1 < height {
        imageops::resize(&source, size.0, size.1, imageops::FilterType::Triangle)
    } else {
        source
    };
    store(folder, name, image, settings)
}

/// Save one video frame beside the other screenshots, at the video's own size.
pub(crate) fn save_frame(settings: &Settings, png: &[u8]) -> Result<PathBuf> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.into_rgb8();
    let name = Local::now()
        .format("Screenshot %Y-%m-%d %H-%M-%S-%3f")
        .to_string();
    Ok(store(
        &config::screenshots_folder(settings),
        &name,
        image,
        settings,
    )?
    .path)
}

fn store(
    folder: &Path,
    name: &str,
    image: RgbImage,
    settings: &Settings,
) -> Result<SavedScreenshot> {
    // JPEG quality follows the screenshot preset. Max preserves every pixel.
    let jpeg_quality = match config::quality_preset(settings.screenshot_quality) {
        2 => Some(75),
        8 => Some(88),
        15 => Some(95),
        _ => None,
    };
    std::fs::create_dir_all(folder)?;
    let path = folder
        .join(name)
        .with_extension(if jpeg_quality.is_some() { "jpg" } else { "png" });
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    {
        use std::io::{BufWriter, Write};
        let mut writer = BufWriter::new(&mut temp);
        let (w, h) = image.dimensions();
        match jpeg_quality {
            Some(75) => {
                let mut bytes = Vec::new();
                JpegEncoder::new_with_quality(&mut bytes, 75).write_image(
                    &image,
                    w,
                    h,
                    ExtendedColorType::Rgb8,
                )?;
                writer.write_all(&compact_jpeg(bytes))?;
            }
            Some(q) => JpegEncoder::new_with_quality(&mut writer, q).write_image(
                &image,
                w,
                h,
                ExtendedColorType::Rgb8,
            )?,
            None => {
                PngEncoder::new(&mut writer).write_image(&image, w, h, ExtendedColorType::Rgb8)?
            }
        }
        writer.flush()?;
    }
    temp.persist_noclobber(&path)?;
    // Clipboard contention must never turn a successful disk save into a failure.
    let clipboard_failed = settings.screenshot_clipboard
        && copy_image(&image::DynamicImage::ImageRgb8(image).into_rgba8()).is_err();
    Ok(SavedScreenshot {
        path,
        clipboard_failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_repacking_preserves_decoded_pixels() {
        for (w, h, noise) in [(1, 1, false), (641, 359, false), (641, 359, true)] {
            let mut seed = 42u32;
            let img = RgbImage::from_fn(w, h, |x, y| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if noise {
                    image::Rgb([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8])
                } else {
                    image::Rgb([
                        (x / 5) as u8,
                        (y / 3) as u8,
                        if x % 120 < 5 { 230 } else { 20 },
                    ])
                }
            });
            let mut old = Vec::new();
            JpegEncoder::new_with_quality(&mut old, 75)
                .write_image(&img, w, h, ExtendedColorType::Rgb8)
                .unwrap();
            let packed = compact_jpeg(old.clone());
            eprintln!("{w}x{h} noise={noise}: {} -> {}", old.len(), packed.len());
            assert!(packed.len() <= old.len());
            if w > 1 && !noise {
                assert!(packed.len() < old.len());
            }
            assert!(
                image::load_from_memory(&old).unwrap().as_bytes()
                    == image::load_from_memory(&packed).unwrap().as_bytes()
            );
        }
    }

    #[test]
    fn saved_frame_keeps_the_video_size() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            screenshot_quality: 25,
            video_resolution: "720p".into(),
            audio_clips_folder: dir.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let mut png = std::io::Cursor::new(Vec::new());
        let frame = RgbImage::from_pixel(64, 1440, image::Rgb([9, 80, 200]));
        frame.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let path = save_frame(&settings, png.get_ref()).unwrap();
        assert!(path.starts_with(dir.path().join("Screenshots")));
        assert!(image::open(path).unwrap().into_rgb8() == frame);
        assert!(save_frame(&settings, b"not a picture").is_err());
    }

    #[test]
    fn screenshot_max_preserves_pixels_and_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Screenshots");
        let settings = Settings {
            screenshot_quality: 25,
            ..Settings::default()
        };
        let save = || {
            write_image(
                &folder,
                "test",
                1,
                2,
                vec![0, 0, 255, 0, 255, 0, 0, 20],
                &settings,
            )
        };
        let saved = save().unwrap();
        assert!(!saved.clipboard_failed);
        let path = saved.path;
        assert!(save().is_err());
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
        assert_eq!(path.extension().unwrap(), "png");
        let png = image::open(&path).unwrap().to_rgba8();
        assert_eq!(png.dimensions(), (1, 2));
        assert_eq!(png.as_raw(), &[255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn screenshot_uses_shared_resolution_and_independent_quality() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = Vec::new();
        for (preset, resolution, expected) in [
            (2, "720p", (72, 720)),
            (8, "720p", (72, 720)),
            (15, "720p", (72, 720)),
            (8, "1080p", (108, 1080)),
            (8, "native", (120, 1200)),
        ] {
            let settings = Settings {
                screenshot_quality: preset,
                video_resolution: resolution.into(),
                ..Settings::default()
            };
            let pixels: Vec<u8> = (0..120 * 1200 * 4).map(|i| (i * 53) as u8).collect();
            let path = write_image(
                dir.path(),
                &format!("{preset}-{resolution}"),
                120,
                1200,
                pixels,
                &settings,
            )
            .unwrap();
            let path = path.path;
            assert_eq!(path.extension().unwrap(), "jpg");
            assert_eq!(image::image_dimensions(&path).unwrap(), expected);
            bytes.push(path.metadata().unwrap().len());
        }
        assert!(bytes[0] < bytes[1] && bytes[1] < bytes[2]);
    }

    #[test]
    fn screenshot_respects_all_resolution_presets_without_upscaling() {
        let dir = tempfile::tempdir().unwrap();
        let tall_pixels = vec![64u8; 120 * 2400 * 4];
        for (resolution, expected) in [
            ("360p", (18, 360)),
            ("480p", (24, 480)),
            ("720p", (36, 720)),
            ("1080p", (54, 1080)),
            ("1440p", (72, 1440)),
            ("2160p", (108, 2160)),
            ("native", (120, 2400)),
        ] {
            let settings = Settings {
                screenshot_quality: 8,
                video_resolution: resolution.into(),
                ..Settings::default()
            };
            let saved = write_image(
                dir.path(),
                &format!("tall-{resolution}"),
                120,
                2400,
                tall_pixels.clone(),
                &settings,
            )
            .unwrap();
            assert_eq!(image::image_dimensions(&saved.path).unwrap(), expected);
        }

        let small_pixels = vec![64u8; 120 * 1080 * 4];
        for resolution in ["1440p", "2160p", "native"] {
            let settings = Settings {
                screenshot_quality: 8,
                video_resolution: resolution.into(),
                ..Settings::default()
            };
            let saved = write_image(
                dir.path(),
                &format!("small-{resolution}"),
                120,
                1080,
                small_pixels.clone(),
                &settings,
            )
            .unwrap();
            assert_eq!(image::image_dimensions(&saved.path).unwrap(), (120, 1080));
        }
    }
}
