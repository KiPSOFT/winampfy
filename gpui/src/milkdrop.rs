use crate::{
    ListTile, Skin,
    spotify_engine::{PlayerState, player_visualizer_frame},
};
use gpui::RenderImage;
use image::{Rgba, RgbaImage, imageops};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

// Kept in sync with the compact RGBA atlas consumed by the native renderer.
const ATLAS_W: u32 = 275;
const ATLAS_H: u32 = 83;

pub struct Session {
    running: Arc<AtomicBool>,
    frame_path: PathBuf,
    last_skin: Arc<RenderImage>,
    player_position: Arc<AtomicU64>,
    player_minimized: Arc<AtomicBool>,
    selection_path: PathBuf,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

pub fn start(
    engine: Arc<PlayerState>,
    preset: Option<PathBuf>,
    skin: &Skin,
    origin: (i32, i32),
) -> Result<Session, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file = if cfg!(windows) {
        "winampfy-milkdrop.exe"
    } else {
        "winampfy-milkdrop"
    };
    let binary = exe.with_file_name(file);
    if !binary.is_file() {
        return Err(
            "This build has no MilkDrop renderer. Build or install the projectM companion.".into(),
        );
    }
    let frame_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let frame_path = frame_dir.path().join("chrome");
    write_frame(&frame_path, skin).map_err(|e| e.to_string())?;
    let position_path = frame_dir.path().join("player-position");
    let select_path = frame_dir.path().join("selected-preset");
    let selection_path = select_path.clone();
    write_position(&position_path, origin, false).map_err(|e| e.to_string())?;
    let player_position = Arc::new(AtomicU64::new(encode_position(origin)));
    let observed_position = player_position.clone();
    let player_minimized = Arc::new(AtomicBool::new(false));
    let observed_minimized = player_minimized.clone();
    let mut command = Command::new(binary);
    command
        .arg("--skin-frame")
        .arg(&frame_path)
        .arg("--follow-player")
        .arg(&position_path)
        .arg("--select-preset")
        .arg(select_path);
    if let Some(dir) = user_preset_dir() {
        command.arg("--user-presets").arg(dir);
    }
    if let Some(path) = preset {
        command.arg(path);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut pipe = child
        .stdin
        .take()
        .ok_or("MilkDrop audio pipe is unavailable")?;
    let running = Arc::new(AtomicBool::new(true));
    let signal = running.clone();
    let capture = engine.capture_visualizer();
    thread::spawn(move || {
        let _capture = capture;
        let _frame_dir = frame_dir;
        let mut sequence = None;
        let mut last_position = (encode_position(origin), false);
        let mut frame = [0; 2048 * 4];
        while signal.load(Ordering::Relaxed)
            && child.try_wait().is_ok_and(|status| status.is_none())
        {
            let next = (
                observed_position.load(Ordering::Relaxed),
                observed_minimized.load(Ordering::Relaxed),
            );
            if next != last_position
                && write_position(&position_path, decode_position(next.0), next.1).is_ok()
            {
                last_position = next;
            }
            if let Ok(pcm) = player_visualizer_frame(&engine)
                && sequence != Some(pcm.sequence)
            {
                sequence = Some(pcm.sequence);
                frame.fill(0);
                for (bytes, sample) in frame.chunks_exact_mut(4).zip(pcm.samples) {
                    bytes.copy_from_slice(&sample.to_ne_bytes());
                }
                if pipe.write_all(&frame).is_err() {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        drop(pipe);
        let _ = child.wait();
        signal.store(false, Ordering::Relaxed);
    });
    Ok(Session {
        running,
        frame_path,
        last_skin: skin.panel.clone(),
        player_position,
        player_minimized,
        selection_path,
    })
}
impl Session {
    pub fn move_player(&self, origin: (i32, i32)) {
        self.player_position
            .store(encode_position(origin), Ordering::Relaxed);
    }

    pub fn set_player_minimized(&self, minimized: bool) {
        self.player_minimized.store(minimized, Ordering::Relaxed);
    }
    pub fn choose_preset(&self, path: &Path) -> Result<(), String> {
        let utf8 = path
            .to_str()
            .ok_or("MilkDrop cannot read this path encoding")?;
        write_atomic(&self.selection_path, utf8.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn update_skin(&mut self, skin: &Skin) {
        if !Arc::ptr_eq(&self.last_skin, &skin.panel) {
            self.last_skin = skin.panel.clone();
            if let Err(error) = write_frame(&self.frame_path, skin) {
                eprintln!("MilkDrop skin update failed: {error}");
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

// GPUI's macOS window bounds are display-relative. The SDL companion uses
// desktop-global, top-left display coordinates even across Retina displays.
pub fn player_origin(window: &gpui::Window, cx: &gpui::App, inset: f32) -> (i32, i32) {
    let origin = window.bounds().origin;
    let (x, y) = (origin.x.as_f32() + inset, origin.y.as_f32());
    #[cfg(target_os = "macos")]
    let (x, y) = if let Some(display) = window.display(cx) {
        #[repr(C)]
        struct DisplayRect {
            x: f64,
            y: f64,
            width: f64,
            height: f64,
        }
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGDisplayBounds(display: u32) -> DisplayRect;
        }
        // SAFETY: GPUI's Mac DisplayId is native CGDirectDisplayID.
        let global = unsafe { CGDisplayBounds(u64::from(display.id()) as u32) };
        (x + global.x as f32, y + global.y as f32)
    } else {
        (x, y)
    };
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
    (x.round() as i32, y.round() as i32)
}

fn encode_position((x, y): (i32, i32)) -> u64 {
    (u64::from(x as u32) << 32) | u64::from(y as u32)
}
fn decode_position(encoded: u64) -> (i32, i32) {
    ((encoded >> 32) as i32, encoded as i32)
}
fn write_position(path: &Path, (x, y): (i32, i32), minimized: bool) -> std::io::Result<()> {
    let mut bytes = [0; 13];
    bytes[..4].copy_from_slice(b"WMP1");
    bytes[4..8].copy_from_slice(&x.to_le_bytes());
    bytes[8..12].copy_from_slice(&y.to_le_bytes());
    bytes[12] = u8::from(minimized);
    write_atomic(path, &bytes)
}
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("MilkDrop temp folder"))?;
    file.write_all(data)?;
    file.persist(path)?;
    Ok(())
}

fn user_preset_dir() -> Option<PathBuf> {
    let mut path = dirs::data_local_dir()?;
    path.push("Winampfy GPUI Lab");
    path.push("MilkDrop");
    path.push("Presets");
    Some(path)
}

pub fn import_presets(paths: Vec<PathBuf>) -> Result<(Vec<PathBuf>, usize), String> {
    let dir = user_preset_dir().ok_or("MilkDrop preset directory unavailable")?;
    import_into(&dir, paths).map_err(|e| e.to_string())
}
fn import_into(dir: &Path, paths: Vec<PathBuf>) -> std::io::Result<(Vec<PathBuf>, usize)> {
    const MAX_PRESET: u64 = 1024 * 1024;
    std::fs::create_dir_all(dir)?;
    let total = paths.len();
    let mut saved = Vec::new();
    for path in paths {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("milk"))
        {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|p| p.to_str()) else {
            continue;
        };
        let stem: String = stem
            .chars()
            .filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c))
            .take(100)
            .collect();
        if stem.is_empty() {
            continue;
        }
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && (1..=MAX_PRESET).contains(&m.len()))
        {
            continue;
        }
        let mut body = Vec::new();
        if file.take(MAX_PRESET + 1).read_to_end(&mut body).is_err()
            || body.is_empty()
            || body.len() as u64 > MAX_PRESET
        {
            continue;
        }
        for suffix in 0..100 {
            let name = if suffix == 0 {
                format!("{stem}.milk")
            } else {
                format!("{stem} ({suffix}).milk")
            };
            let output = dir.join(name);
            if output.exists() {
                let matching = std::fs::File::open(&output).ok().is_some_and(|file| {
                    let mut current = Vec::new();
                    file.take(MAX_PRESET + 1).read_to_end(&mut current).is_ok() && current == body
                });
                if matching {
                    saved.push(output);
                    break;
                }
                continue;
            }
            let mut staged = tempfile::NamedTempFile::new_in(dir)?;
            staged.write_all(&body)?;
            match staged.persist_noclobber(&output) {
                Ok(_) => {
                    saved.push(output);
                    break;
                }
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.error),
            }
        }
    }
    let skipped = total - saved.len();
    Ok((saved, skipped))
}

// A player skin's sprites have already been decoded and checked. Convert the
// GPUI cache's BGRA ordering back to RGBA for the SDL/OpenGL helper.
fn skin_sprite(sprite: &RenderImage) -> RgbaImage {
    let size = sprite.size(0);
    let mut rgba = sprite.as_bytes(0).expect("skin sprite frame").to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    RgbaImage::from_raw(size.width.into(), size.height.into(), rgba)
        .expect("skin sprite dimensions")
}

fn cut(image: &RgbaImage, x: u32, y: u32, width: u32, height: u32) -> RgbaImage {
    imageops::crop_imm(image, x, y, width, height).to_image()
}

fn copy(dest: &mut RgbaImage, source: &RgbaImage, x: u32, y: u32) {
    imageops::replace(dest, source, x.into(), y.into());
}

fn tiled_strip(tile: &RgbaImage, width: u32) -> RgbaImage {
    RgbaImage::from_fn(width, tile.height(), |x, y| {
        *tile.get_pixel(x % tile.width(), y)
    })
}

fn generate_title(
    skin: &Skin,
    generic: Option<&RgbaImage>,
    active: bool,
    fill: &RgbaImage,
) -> RgbaImage {
    const LABEL: &str = "MILKDROP";
    let mut strip = tiled_strip(fill, 100);
    let gen_glyphs = generic.and_then(|sheet| {
        let y = if active { 88 } else { 96 };
        if sheet.height() < y + 7 {
            return None;
        }
        let sentinel = sheet.get_pixel(0, y);
        let mut x = 1;
        let mut glyphs = Vec::new();
        for ch in 'A'..='Z' {
            let start = x;
            while x < sheet.width() && sheet.get_pixel(x, y) != sentinel {
                x += 1;
            }
            if x == start || x == sheet.width() {
                return None;
            }
            if LABEL.contains(ch) {
                glyphs.push((ch, cut(sheet, start, y, x - start, 7), *sentinel));
            }
            x += 1;
        }
        Some(glyphs)
    });

    if let Some(glyphs) = gen_glyphs {
        let letters: Vec<_> = LABEL
            .chars()
            .filter_map(|ch| glyphs.iter().find(|(c, _, _)| *c == ch))
            .collect();
        let width: u32 = letters
            .iter()
            .map(|(_, img, _)| img.width() + 1)
            .sum::<u32>()
            .saturating_sub(1);
        if width <= strip.width() && letters.len() == LABEL.len() {
            let mut x = (strip.width() - width) / 2;
            for (_, letter, sentinel) in letters {
                for (px, py, color) in letter.enumerate_pixels() {
                    if color != sentinel {
                        strip.put_pixel(x + px, 3 + py, *color);
                    }
                }
                x += letter.width() + 1;
            }
            return strip;
        }
    }

    // Skins without GEN fonts still supply TEXT.BMP. Recolor the glyph masks
    // against the current title strip rather than putting its LCD background
    // onto the chrome or using a platform-dependent font.
    if let Some(space) = skin.marquee.get(&' ') {
        let background = *skin_sprite(space).get_pixel(0, 0);
        let bg = strip.get_pixel(50, 7).0;
        let luma = u32::from(bg[0]) * 3 + u32::from(bg[1]) * 6 + u32::from(bg[2]);
        let ink = if luma < 1280 {
            Rgba([245, 245, 245, 255])
        } else {
            Rgba([20, 20, 20, 255])
        };
        let width = LABEL.len() as u32 * 5;
        for (i, ch) in LABEL.chars().enumerate() {
            if let Some(letter) = skin.marquee.get(&ch) {
                for (px, py, color) in skin_sprite(letter).enumerate_pixels() {
                    if *color != background {
                        strip.put_pixel((100 - width) / 2 + i as u32 * 5 + px, 4 + py, ink);
                    }
                }
            }
        }
    }
    strip
}

fn frame_atlas(skin: &Skin) -> RgbaImage {
    let mut frame = RgbaImage::new(ATLAS_W, ATLAS_H);
    let generic = skin.gen_art.as_ref();
    let playlist = |tile, active| skin_sprite(skin.playlist.art(tile, active));
    for active in [true, false] {
        let atlas_y = if active { 0 } else { 20 };
        let gen_y = if active { 0 } else { 21 };
        let (left, fill, left_cap, right_cap, mut right, title_fill) = if let Some(sheet) = generic
        {
            (
                cut(sheet, 0, gen_y, 25, 20),
                cut(sheet, 104, gen_y, 25, 20),
                cut(sheet, 26, gen_y, 25, 20),
                cut(sheet, 78, gen_y, 25, 20),
                cut(sheet, 130, gen_y, 25, 20),
                cut(sheet, 52, gen_y, 25, 20),
            )
        } else {
            let fill = playlist(ListTile::TopFill, active);
            (
                playlist(ListTile::TopLeft, active),
                fill.clone(),
                fill.clone(),
                fill.clone(),
                playlist(ListTile::TopRight, active),
                fill,
            )
        };
        if generic.is_none() {
            // Playlist shades aren't supported by the visualizer, so remove
            // the extra shade icon and leave its single functional close X.
            let shade_bg = cut(&fill, 4, 3, 9, 9);
            copy(&mut right, &shade_bg, 4, 3);
        }
        for (i, tile) in [&left, &fill, &left_cap, &right_cap, &right]
            .into_iter()
            .enumerate()
        {
            copy(&mut frame, tile, i as u32 * 25, atlas_y);
        }
        copy(
            &mut frame,
            &generate_title(skin, generic, active, &title_fill),
            125,
            atlas_y,
        );
    }
    let (bottom_left, bottom_right, bottom_fill, left, right) = if let Some(sheet) = generic {
        let left = cut(sheet, 127, 42, 11, 29);
        let left = RgbaImage::from_fn(12, 29, |x, y| *left.get_pixel(x.min(10), y));
        (
            cut(sheet, 0, 42, 125, 14),
            cut(sheet, 0, 57, 125, 14),
            cut(sheet, 127, 72, 25, 14),
            left,
            cut(sheet, 139, 42, 8, 29),
        )
    } else {
        (
            cut(&playlist(ListTile::BottomLeft, true), 0, 24, 125, 14),
            cut(&playlist(ListTile::BottomRight, true), 25, 24, 125, 14),
            cut(&playlist(ListTile::BottomFill, true), 0, 24, 25, 14),
            playlist(ListTile::Left, true),
            cut(&playlist(ListTile::Right, true), 12, 0, 8, 29),
        )
    };
    copy(&mut frame, &bottom_left, 0, 40);
    copy(&mut frame, &bottom_right, 125, 40);
    copy(&mut frame, &bottom_fill, 250, 40);
    copy(&mut frame, &left, 0, 54);
    copy(&mut frame, &right, 12, 54);
    frame
}

fn write_frame(path: &Path, skin: &Skin) -> std::io::Result<()> {
    let dir = path.parent().expect("MilkDrop chrome directory");
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(b"WFS1")?;
    file.write_all(frame_atlas(skin).as_raw())?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_global_positions_round_trip_through_the_native_wire_format() {
        let pos = (-427, 319);
        assert_eq!(decode_position(encode_position(pos)), pos);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("position");
        write_position(&path, pos, true).unwrap();
        let mut expected = b"WMP1".to_vec();
        expected.extend(pos.0.to_le_bytes());
        expected.extend(pos.1.to_le_bytes());
        expected.push(1);
        assert_eq!(std::fs::read(path).unwrap(), expected);
    }

    #[test]
    fn imports_persist_without_overwriting_name_collisions_or_duplicating_matches() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("library");
        let a = root.path().join("a");
        let b = root.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let first = a.join("Test.MILK");
        let second = b.join("Test.milk");
        std::fs::write(&first, "first preset").unwrap();
        std::fs::write(&second, "different preset").unwrap();
        let (saved, skipped) =
            import_into(&dir, vec![first.clone(), second, a.join("ignore.txt")]).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(saved, [dir.join("Test.milk"), dir.join("Test (1).milk")]);
        assert_eq!(std::fs::read(&saved[0]).unwrap(), b"first preset");
        assert_eq!(std::fs::read(&saved[1]).unwrap(), b"different preset");
        assert_eq!(
            import_into(&dir, vec![first]).unwrap(),
            (vec![saved[0].clone()], 0)
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[test]
    fn milkdrop_atlas_tracks_gen_and_non_gen_skin_sprites() {
        let helper = std::env::var_os("WINAMPFY_MILKDROP_NATIVE_TEST");
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("without-gen.wsz");
        let with_gen = dir.path().join("with-gen.wsz");
        crate::tests::write_test_base(&base);
        crate::tests::write_test_skin(
            &with_gen,
            &[
                ("MAIN.BMP", 275, 116, 0x102030),
                ("GEN.BMP", 178, 86, 0x5294ab),
            ],
            &[],
        );
        for (i, path) in [&with_gen, &base].into_iter().enumerate() {
            let skin = crate::load_skin(path, Some(&base)).unwrap();
            let frame = frame_atlas(&skin);
            assert_eq!(frame.dimensions(), (ATLAS_W, ATLAS_H));
            assert_eq!(skin.gen_art.is_some(), i == 0);
            for active in [true, false] {
                let expected = skin
                    .gen_art
                    .as_ref()
                    .map(|art| *art.get_pixel(5, if active { 7 } else { 28 }))
                    .unwrap_or_else(|| {
                        *skin_sprite(skin.playlist.art(ListTile::TopLeft, active)).get_pixel(5, 7)
                    });
                assert_eq!(*frame.get_pixel(5, if active { 7 } else { 27 }), expected);
            }
            let frame_path = dir.path().join("current-skin");
            write_frame(&frame_path, &skin).unwrap();
            if let Some(ref helper) = helper {
                let out = Command::new(helper)
                    .arg("--self-test")
                    .arg("--skin-frame")
                    .arg(&frame_path)
                    .arg("visualizer/presets/Amber Orbit.milk")
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(
                    stdout.contains("chrome=skin") && stdout.contains("pixel_check=ok"),
                    "{stdout}"
                );
            }
        }
    }
}
