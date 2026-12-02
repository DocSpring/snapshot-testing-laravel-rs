//! Comparing a screenshot with its baseline in `tests/__screenshots__`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use blazediff::{DiffOptions, DiffResult, Image};

use crate::settings::Settings;
use crate::snapshot::relative;

/// The side of the square [`blazediff`] reports as the most changed area.
const WINDOW: u32 = 64;

/// The baseline for a screenshot: `tests/__screenshots__/<name>.<platform>.png`. Browsers draw text differently on
/// each operating system, so each platform keeps its own set.
pub(crate) fn baseline_path(settings: &Settings, name: &str, platform: &str) -> PathBuf {
    settings.screenshots_dir().join(format!("{name}.{platform}.png"))
}

/// Where a failed comparison leaves the new screenshot and the diff image.
fn artifact_paths(settings: &Settings, name: &str, platform: &str) -> (PathBuf, PathBuf) {
    let dir = settings.artifacts.join("screenshots");
    (dir.join(format!("{name}.{platform}.actual.png")), dir.join(format!("{name}.{platform}.diff.png")))
}

/// Compare a PNG with its baseline, writing the baseline when it's missing (outside CI) or when updating. `Err` is
/// the failure message. `threshold` is 0 for an exact match, otherwise pixelmatch's colour threshold (0..1), which
/// also leaves anti-aliased pixels out.
pub(crate) fn compare_with_baseline(
    settings: &Settings,
    name: &str,
    platform: &str,
    png: &[u8],
    threshold: f64,
) -> Result<(), String> {
    let path = baseline_path(settings, name, platform);
    let (actual_path, diff_path) = artifact_paths(settings, name, platform);
    let label = format!("screenshot `{name}` ({platform})");

    let stored = match std::fs::read(&path) {
        Ok(stored) => stored,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if settings.ci && !settings.update {
                write(&actual_path, png)?;
                return Err(format!(
                    "{label} has no baseline at {}.\n\nCI doesn't create baselines, so a missing file can't pass by \
                     accident. Run the test locally (or with UPDATE_SNAPSHOTS=1) and commit the file. This run's \
                     screenshot is at {}.",
                    relative(settings, &path),
                    relative(settings, &actual_path),
                ));
            }
            write(&path, png)?;
            eprintln!("{label}: wrote a new baseline to {}", relative(settings, &path));
            return Ok(());
        }
        Err(error) => return Err(format!("reading {}: {error}", path.display())),
    };

    let accept = |settings: &Settings| -> Result<(), String> {
        let _ = std::fs::remove_file(&actual_path);
        let _ = std::fs::remove_file(&diff_path);
        if settings.update && stored != png {
            write(&path, png)?;
            eprintln!("{label}: updated {}", relative(settings, &path));
        }
        Ok(())
    };
    if stored == png {
        return accept(settings);
    }

    let base = decode(&stored).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let head = decode(png).map_err(|e| format!("{label}: the screenshot isn't a PNG: {e}"))?;
    let mut overlay = Image::new(base.width, base.height);
    let options = DiffOptions {
        threshold,
        antialiasing: threshold > 0.0,
        window: Some(WINDOW),
        ..DiffOptions::default()
    };
    let result = blazediff::diff(&base, &head, Some(&mut overlay), &options).map_err(|e| format!("{label}: {e}"))?;

    let summary = match result {
        DiffResult::Compared { identical: true, .. } => return accept(settings),
        _ if settings.update => return accept(settings),
        DiffResult::DimensionMismatch { a, b } => {
            format!("its size changed from {}×{} to {}×{}", a.width, a.height, b.width, b.height)
        }
        DiffResult::Compared { count, percentage, window, .. } => {
            let mut summary = format!("{count} pixels ({percentage:.3}%) differ");
            if let Some(hit) = window {
                let _ = write!(summary, ", most of them in the {WINDOW}×{WINDOW} area at ({}, {})", hit.x, hit.y);
            }
            let encoded = encode(&overlay).map_err(|e| format!("{label}: {e}"))?;
            write(&diff_path, &encoded)?;
            summary
        }
    };
    write(&actual_path, png)?;

    let mut message = format!(
        "{label} changed: {summary}.\n  baseline: {}\n  actual:   {}",
        relative(settings, &path),
        relative(settings, &actual_path)
    );
    if diff_path.exists() {
        let _ = write!(message, "\n  diff:     {}", relative(settings, &diff_path));
    }
    message.push_str("\nRun the tests with UPDATE_SNAPSHOTS=1 to accept the change.");
    Err(message)
}

/// Decode a PNG of any colour type and bit depth into 8-bit RGBA.
pub(crate) fn decode(bytes: &[u8]) -> Result<Image, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or("the PNG is too large")?];
    let frame = reader.next_frame(&mut buffer).map_err(|e| e.to_string())?;
    let pixels = &buffer[..frame.buffer_size()];
    let data = match frame.color_type {
        png::ColorType::Rgba => pixels.to_vec(),
        png::ColorType::Rgb => pixels.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect(),
        png::ColorType::GrayscaleAlpha => pixels.as_chunks::<2>().0.iter().flat_map(|[g, a]| [*g, *g, *g, *a]).collect(),
        png::ColorType::Grayscale => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("the PNG's palette wasn't expanded".into()),
    };
    Ok(Image { data, width: frame.width, height: frame.height })
}

/// Encode 8-bit RGBA as a PNG.
pub(crate) fn encode(image: &Image) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&image.data).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("writing {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn settings(dir: &Path, vars: &[(&str, &str)]) -> Settings {
        let mut vars: HashMap<String, String> =
            vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        vars.insert("CARGO_MANIFEST_DIR".into(), dir.display().to_string());
        Settings::from_env(|name| vars.get(name).cloned())
    }

    /// A white PNG with a black square at (x, y).
    fn png(width: u32, height: u32, square_at: Option<(u32, u32)>) -> Vec<u8> {
        let mut image = Image::new(width, height);
        for (i, px) in image.data.chunks_mut(4).enumerate() {
            let i = u32::try_from(i).unwrap();
            let (x, y) = (i % width, i / width);
            let black = square_at.is_some_and(|(sx, sy)| (sx..sx + 10).contains(&x) && (sy..sy + 10).contains(&y));
            px.copy_from_slice(if black { &[0, 0, 0, 255] } else { &[255, 255, 255, 255] });
        }
        encode(&image).unwrap()
    }

    #[test]
    fn png_round_trips_through_rgba() {
        let image = decode(&png(4, 3, None)).unwrap();
        assert_eq!((image.width, image.height, image.data.len()), (4, 3, 48));
        assert_eq!(decode(&encode(&image).unwrap()).unwrap().data, image.data);
        assert!(decode(b"not a png").is_err());
    }

    #[test]
    fn a_missing_baseline_is_written_then_matched() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        let shot = png(100, 80, Some((5, 5)));
        compare_with_baseline(&s, "pricing/desktop", "chromium-linux", &shot, 0.0).unwrap();
        assert!(dir.path().join("tests/__screenshots__/pricing/desktop.chromium-linux.png").exists());
        compare_with_baseline(&s, "pricing/desktop", "chromium-linux", &shot, 0.0).unwrap();
    }

    #[test]
    fn a_changed_screenshot_fails_with_the_actual_and_diff_images() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        compare_with_baseline(&s, "home", "chromium-linux", &png(100, 80, Some((5, 5))), 0.0).unwrap();

        let error = compare_with_baseline(&s, "home", "chromium-linux", &png(100, 80, Some((60, 40))), 0.0)
            .unwrap_err();
        assert!(error.starts_with("screenshot `home` (chromium-linux) changed: 200 pixels"), "{error}");
        assert!(error.contains("target/snapshot-testing/screenshots/home.chromium-linux.actual.png"), "{error}");
        assert!(error.contains("target/snapshot-testing/screenshots/home.chromium-linux.diff.png"), "{error}");
        assert!(dir.path().join("target/snapshot-testing/screenshots/home.chromium-linux.diff.png").exists());

        // Accepting the change clears the failure's files.
        let update = settings(dir.path(), &[("UPDATE_SNAPSHOTS", "1")]);
        compare_with_baseline(&update, "home", "chromium-linux", &png(100, 80, Some((60, 40))), 0.0).unwrap();
        assert!(!dir.path().join("target/snapshot-testing/screenshots/home.chromium-linux.diff.png").exists());
        compare_with_baseline(&s, "home", "chromium-linux", &png(100, 80, Some((60, 40))), 0.0).unwrap();
    }

    #[test]
    fn a_resized_page_fails_with_both_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        compare_with_baseline(&s, "home", "chromium-linux", &png(100, 80, None), 0.0).unwrap();
        let error = compare_with_baseline(&s, "home", "chromium-linux", &png(100, 90, None), 0.0).unwrap_err();
        assert!(error.contains("its size changed from 100×80 to 100×90"), "{error}");
    }

    #[test]
    fn platforms_keep_separate_baselines() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        compare_with_baseline(&s, "home", "chromium-linux", &png(10, 10, None), 0.0).unwrap();
        compare_with_baseline(&s, "home", "chromium-mac", &png(12, 12, None), 0.0).unwrap();
        compare_with_baseline(&s, "home", "chromium-linux", &png(10, 10, None), 0.0).unwrap();
    }

    #[test]
    fn ci_refuses_to_create_baselines_but_keeps_the_screenshot() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[("CI", "1")]);
        let error = compare_with_baseline(&s, "home", "chromium-linux", &png(10, 10, None), 0.0).unwrap_err();
        assert!(error.contains("has no baseline"), "{error}");
        assert!(dir.path().join("target/snapshot-testing/screenshots/home.chromium-linux.actual.png").exists());
    }
}
