mod about;
mod milkdrop;
mod mini_spectrum;
mod museum;
mod spotify_engine;
mod spotify_ui;
mod tray;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Bounds, Context, Corners, CursorStyle, DispatchPhase, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, PathPromptOptions, PromptLevel, QuitMode, Render, RenderImage,
    Role, ScrollStrategy, StatefulInteractiveElement, Styled, TaskExt, UniformListScrollHandle,
    Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle,
    WindowOptions, canvas, div, img, point, px, rgb, size, uniform_list,
};
use gpui_platform::application;
use image::{Frame, ImageFormat, ImageReader, Rgba, RgbaImage, imageops};
use std::{
    collections::HashMap,
    error::Error,
    fs::File,
    io::{self, Cursor, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use zip::ZipArchive;

const ROWS: usize = 10_000;
const MAIN_H: u32 = 116;
const BODY_H: u32 = 29 * 2;
const EQ_H: u32 = 116;
const LIST_H: u32 = 20 + BODY_H + 38;
const WIDTH: u32 = 275;
const MENU_X: f32 = 2.0;
const MENU_Y: f32 = 14.0;
const MENU_W: f32 = 144.0;
const SUBMENU_W: f32 = 125.0;
const MENU_MIN_H: f32 = 300.0;
const MENU_ROW: f32 = 18.0;
const MENU_GAP: f32 = 6.0;
const SCROLL_Y: f32 = 20.0;
const SCROLL_THUMB: f32 = 18.0;
const ART_LIMIT: u64 = 8 * 1024 * 1024;
const TRANSPORT_WIDTHS: [u32; 5] = [23, 23, 23, 23, 22];

struct Skin {
    mini_spectrum: mini_spectrum::Theme,
    gen_art: Option<RgbaImage>,
    name: String,
    panel: Arc<RenderImage>,
    controls: Vec<[Arc<RenderImage>; 2]>,
    title: Arc<RenderImage>,
    title_inactive: Arc<RenderImage>,
    clutter: Option<Arc<RenderImage>>,
    menu_pressed: Option<Arc<RenderImage>>,
    minimize: Arc<RenderImage>,
    close: Arc<RenderImage>,
    playlist: PlaylistTiles,
    digits: Vec<Arc<RenderImage>>,
    marquee: BitmapFont,
    playlist_font: String,
    fallback_parts: Vec<&'static str>,
    position: Arc<RenderImage>,
    position_thumb: Arc<RenderImage>,
    volume: Vec<Arc<RenderImage>>,
    volume_thumb: Arc<RenderImage>,
    balance: Vec<Arc<RenderImage>>,
    balance_thumb: Arc<RenderImage>,
    toggles: Vec<[Arc<RenderImage>; 2]>,
    eject: [Arc<RenderImage>; 2],
    indicator: Vec<Arc<RenderImage>>,
    eq_panel: Arc<RenderImage>,
    eq_panel_inactive: Arc<RenderImage>,
    eq_on: [Arc<RenderImage>; 2],
    eq_auto: [Arc<RenderImage>; 2],
    eq_presets: Arc<RenderImage>,
    eq_bands: Vec<Arc<RenderImage>>,
    eq_thumb: Arc<RenderImage>,
    eq_line_color: u32,
    list_scroll: [Arc<RenderImage>; 2],
    colors: PlaylistColors,
}

#[derive(Clone, Copy)]
struct PlaylistColors {
    normal: u32,
    current: u32,
    background: u32,
    selected: u32,
}

impl Default for PlaylistColors {
    fn default() -> Self {
        Self {
            normal: 0x55db6f,
            current: 0xffffff,
            background: 0x151715,
            selected: 0x2a3e2d,
        }
    }
}

fn skin_file(archive: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let index = archive
        .file_names()
        .position(|entry| {
            entry
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|base| base.eq_ignore_ascii_case(name))
        })
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("Skin is missing {name}"))
        })?;
    let file = archive.by_index(index)?;
    if file.size() > ART_LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Skin entry too large").into());
    }
    let mut data = Vec::new();
    file.take(ART_LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > ART_LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Skin entry too large").into());
    }
    Ok(data)
}

fn bitmap(bytes: Vec<u8>) -> Result<RgbaImage, Box<dyn Error>> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Bmp | ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif)
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported skin bitmap encoding",
        )
        .into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode()?.to_rgba8())
}

fn sprite(mut bitmap: RgbaImage) -> Arc<RenderImage> {
    // The GPUI atlas consumes BGRA pixels, as in its own raster decoder.
    for pixel in bitmap.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(bitmap)]))
}

type BitmapFont = HashMap<char, Arc<RenderImage>>;

fn subimage(sheet: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> Result<RgbaImage, io::Error> {
    if x.checked_add(w).is_none_or(|r| r > sheet.width())
        || y.checked_add(h).is_none_or(|r| r > sheet.height())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Incomplete Winamp bitmap sheet",
        ));
    }
    Ok(imageops::crop_imm(sheet, x, y, w, h).to_image())
}

// Use BALANCE's own insets when available. The VOLUME fallback starts
// with a full 68px rail; preserve both bevels instead of slicing off the right end.
fn balance_frame(sheet: &RgbaImage, frame: u32, dedicated: bool) -> Result<RgbaImage, io::Error> {
    let y = frame * 15;
    if dedicated {
        return subimage(sheet, 9, y, 38, 13);
    }
    let mut rail = RgbaImage::new(38, 13);
    for (source, width, dest) in [(0, 5, 0), (20, 28, 5), (63, 5, 33)] {
        imageops::replace(&mut rail, &subimage(sheet, source, y, width, 13)?, dest, 0);
    }
    Ok(rail)
}

fn scroll_thumb_offset(rail_h: f32, fraction: f32) -> f32 {
    ((rail_h - SCROLL_THUMB) * fraction.clamp(0.0, 1.0)).round()
}
fn scroll_pointer_fraction(rail_h: f32, track_y: f32, grab: f32) -> f32 {
    ((track_y - grab) / (rail_h - SCROLL_THUMB)).clamp(0.0, 1.0)
}
fn scroll_fraction(scroll: &UniformListScrollHandle) -> f32 {
    let state = scroll.0.borrow();
    let max = state.base_handle.max_offset().y.as_f32().abs();
    if max <= 0.0 {
        0.0
    } else {
        (state.base_handle.offset().y.as_f32().abs() / max).clamp(0.0, 1.0)
    }
}

const LIST_STEP_W: u32 = 25;
const LIST_STEP_H: u32 = 29;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ListSize {
    cols: u32,
    rows: u32,
}
impl ListSize {
    fn width(self) -> u32 {
        WIDTH + self.cols * LIST_STEP_W
    }
    fn height(self) -> u32 {
        LIST_H + self.rows * LIST_STEP_H
    }
    fn body(self) -> u32 {
        BODY_H + self.rows * LIST_STEP_H
    }
    fn visible_rows(self) -> usize {
        ((self.body() - 6) / 13) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gripper {
    Left,
    Right,
    Bottom,
    BottomLeft,
    BottomRight,
}
impl Gripper {
    fn is_left(self) -> bool {
        matches!(self, Self::Left | Self::BottomLeft)
    }
    fn changes_width(self) -> bool {
        self != Self::Bottom
    }
    fn changes_height(self) -> bool {
        matches!(self, Self::Bottom | Self::BottomLeft | Self::BottomRight)
    }
    fn cursor(self) -> CursorStyle {
        match self {
            Self::Left | Self::Right => CursorStyle::ResizeLeftRight,
            Self::Bottom => CursorStyle::ResizeUpDown,
            Self::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            Self::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        }
    }
}
#[derive(Clone, Copy)]
struct ResizeGesture {
    edge: Gripper,
    x: f32,
    y: f32,
    start: ListSize,
    upper_x: u32,
}

fn resized_list(drag: ResizeGesture, x: f32, y: f32) -> (ListSize, u32) {
    let snap = |start: u32, delta: f32, step: u32, max: i32| {
        (start as i32 + (delta / step as f32).round() as i32).clamp(0, max) as u32
    };
    let dx = if drag.edge.is_left() {
        drag.x - x
    } else {
        x - drag.x
    };
    let new = ListSize {
        cols: if drag.edge.changes_width() {
            snap(drag.start.cols, dx, LIST_STEP_W, 32)
        } else {
            drag.start.cols
        },
        rows: if drag.edge.changes_height() {
            snap(drag.start.rows, y - drag.y, LIST_STEP_H, 22)
        } else {
            drag.start.rows
        },
    };
    let shift = if drag.edge.is_left() {
        new.width() as i32 - drag.start.width() as i32
    } else {
        0
    };
    let inset = (drag.upper_x as i32 + shift).clamp(0, (new.width() - WIDTH) as i32) as u32;
    (new, inset)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListTile {
    TopFill,
    TopLeft,
    TopTitle,
    TopRight,
    Left,
    Right,
    BottomLeft,
    BottomFill,
    BottomRight,
}
impl ListTile {
    fn source(self, active: bool) -> (u32, u32, u32, u32) {
        let y = if active { 0 } else { 21 };
        match self {
            Self::TopFill => (127, y, 25, 20),
            Self::TopLeft => (0, y, 25, 20),
            Self::TopTitle => (26, y, 100, 20),
            Self::TopRight => (153, y, 25, 20),
            Self::Left => (0, 42, 12, 29),
            Self::Right => (31, 42, 20, 29),
            Self::BottomLeft => (0, 72, 125, 38),
            Self::BottomFill => (179, 0, 25, 38),
            Self::BottomRight => (126, 72, 150, 38),
        }
    }
}
fn list_tiles(size: ListSize) -> Vec<(ListTile, u32, u32)> {
    use ListTile::*;
    let w = size.width();
    let bottom = 20 + size.body();
    let mut out = Vec::with_capacity((12 + size.cols * 2 + size.rows * 2) as usize);
    for x in (25..w - 25).step_by(25) {
        out.push((TopFill, x, 0));
    }
    out.extend([
        (TopLeft, 0, 0),
        (TopTitle, (w - 100) / 2, 0),
        (TopRight, w - 25, 0),
    ]);
    for y in (20..bottom).step_by(29) {
        out.extend([(Left, 0, y), (Right, w - 20, y)]);
    }
    out.push((BottomLeft, 0, bottom));
    for x in (125..w - 150).step_by(25) {
        out.push((BottomFill, x, bottom));
    }
    out.push((BottomRight, w - 150, bottom));
    out
}

struct PlaylistTiles {
    active: Vec<Arc<RenderImage>>,
    inactive: Vec<Arc<RenderImage>>,
}
impl PlaylistTiles {
    fn load(sheet: &RgbaImage) -> Result<Self, io::Error> {
        use ListTile::*;
        let unique = [
            TopFill,
            TopLeft,
            TopTitle,
            TopRight,
            Left,
            Right,
            BottomLeft,
            BottomFill,
            BottomRight,
        ];
        let read = |active| {
            unique
                .into_iter()
                .map(|piece| {
                    let (x, y, w, h) = piece.source(active);
                    subimage(sheet, x, y, w, h).map(sprite)
                })
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Self {
            active: read(true)?,
            inactive: read(false)?,
        })
    }
    fn art(&self, tile: ListTile, active: bool) -> &Arc<RenderImage> {
        let all = if active { &self.active } else { &self.inactive };
        &all[tile as usize]
    }
}

#[cfg(test)]
fn assemble_playlist(
    sheet: &RgbaImage,
    background: u32,
    active: bool,
) -> Result<RgbaImage, io::Error> {
    let dim = ListSize::default();
    let mut frame = RgbaImage::from_pixel(dim.width(), dim.height(), rgba(background));
    for (tile, x, y) in list_tiles(dim) {
        let (sx, sy, w, h) = tile.source(active);
        imageops::replace(
            &mut frame,
            &subimage(sheet, sx, sy, w, h)?,
            x.into(),
            y.into(),
        );
    }
    Ok(frame)
}

fn rgba(value: u32) -> Rgba<u8> {
    Rgba([(value >> 16) as u8, (value >> 8) as u8, value as u8, 255])
}

fn font_from_sheet(sheet: &RgbaImage, recolor: Option<u32>) -> Result<BitmapFont, io::Error> {
    let mut font = HashMap::new();
    let space = subimage(sheet, 0, 0, 1, 1)?.get_pixel(0, 0).to_owned();
    // TEXT.BMP uses 5×6 cells. Determine the display background from the most
    // frequent color in the letters/numbers, not from a particular theme.
    let mut counts: HashMap<[u8; 4], usize> = HashMap::new();
    for (x, y, pixel) in sheet.enumerate_pixels() {
        if x < 130 && y < 12 {
            *counts.entry(pixel.0).or_default() += 1;
        }
    }
    let bg = counts
        .into_iter()
        .max_by_key(|(color, count)| (*count, *color))
        .map(|(color, _)| Rgba(color))
        .unwrap_or(space);
    for (row, chars) in [
        (0, "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        (1, "0123456789 .:()-'!_+\\/[]^&%,=$"),
        (2, "ÅÖÄ?*"),
    ] {
        for (index, ch) in chars.chars().enumerate() {
            let (mut x, mut y) = ((index as u32) * 5, row * 6);
            if ch == ' ' {
                x = 0;
                y = 0;
            }
            let Ok(mut glyph) = subimage(sheet, x, y, 5, 6) else {
                continue;
            };
            for pixel in glyph.pixels_mut() {
                if ch == ' ' {
                    *pixel = if recolor.is_some() {
                        Rgba([0, 0, 0, 0])
                    } else {
                        bg
                    };
                } else if let Some(fg) = recolor {
                    *pixel = if *pixel == bg {
                        Rgba([0, 0, 0, 0])
                    } else {
                        rgba(fg)
                    };
                }
            }
            font.insert(ch, sprite(glyph));
        }
    }
    Ok(font)
}

fn bitmap_label(font: &BitmapFont, value: &str) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .h(px(6.0))
        .children(value.chars().filter_map(|ch| {
            font.get(&ch.to_ascii_uppercase())
                .or_else(|| font.get(&'?'))
                .map(|glyph| img(glyph.clone()).flex_none().w(px(5.0)).h(px(6.0)))
        }))
}

fn clock_label(skin: &Skin, value: &str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .children(value.chars().map(|ch| {
            if let Some(n) = ch.to_digit(10) {
                div()
                    .w(px(9.0))
                    .h(px(13.0))
                    .child(img(skin.digits[n as usize].clone()).size_full())
            } else {
                div()
                    .w(px(5.0))
                    .h(px(6.0))
                    .child(bitmap_label(&skin.marquee, ":"))
            }
        }))
}

fn playlist_colors(data: &[u8]) -> PlaylistColors {
    playlist_colors_over(data, PlaylistColors::default())
}

fn playlist_colors_over(data: &[u8], mut colors: PlaylistColors) -> PlaylistColors {
    for line in String::from_utf8_lossy(data).lines() {
        let Some((key, value)) = line.trim_start_matches('\u{feff}').split_once('=') else {
            continue;
        };
        let value = value.trim().trim_start_matches('#');
        if value.len() != 6 {
            continue;
        }
        let Ok(value) = u32::from_str_radix(value, 16) else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "normal" => colors.normal = value,
            "current" => colors.current = value,
            "normalbg" => colors.background = value,
            "selectedbg" => colors.selected = value,
            _ => {}
        }
    }
    colors
}

fn zip_skin(path: &Path) -> Result<ZipArchive<File>, Box<dyn Error>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > 32 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Skin archive is too large").into());
    }
    Ok(ZipArchive::new(file)?)
}

// Each entry is tried independently, including alternate raster encodings.
fn pick_sheet(
    archive: &mut ZipArchive<File>,
    names: &[&str],
    min: (u32, u32),
) -> Option<RgbaImage> {
    names.iter().find_map(|name| {
        let stem = name.trim_end_matches(".bmp");
        ["bmp", "png", "jpg", "jpeg", "gif"]
            .into_iter()
            .find_map(|ext| {
                let art = bitmap(skin_file(archive, &format!("{stem}.{ext}")).ok()?).ok()?;
                (art.width() >= min.0 && art.height() >= min.1).then_some(art)
            })
    })
}
struct SkinSheets {
    primary: ZipArchive<File>,
    base: Option<ZipArchive<File>>,
    fallback_parts: Vec<&'static str>,
}

impl SkinSheets {
    fn bitmap(
        &mut self,
        names: &[&'static str],
        min: (u32, u32),
    ) -> Result<RgbaImage, Box<dyn Error>> {
        if let Some(art) = pick_sheet(&mut self.primary, names, min) {
            return Ok(art);
        }
        if let Some(art) = self
            .base
            .as_mut()
            .and_then(|base| pick_sheet(base, names, min))
        {
            self.fallback_parts.push(names[0]);
            return Ok(art);
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("No usable {} in selected or base skin", names[0]),
        )
        .into())
    }
}

fn ini_value(data: &[u8], key: &str) -> Option<String> {
    String::from_utf8_lossy(data)
        .lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(raw, value)| {
            raw.trim()
                .trim_start_matches('\u{feff}')
                .eq_ignore_ascii_case(key)
                .then(|| value.trim().trim_matches('"').trim().to_owned())
                .filter(|s| !s.is_empty())
        })
}

fn playlist_font(data: &[u8]) -> String {
    match ini_value(data, "font") {
        Some(font)
            if [
                "ms sans serif",
                "microsoft sans serif",
                "system",
                "sans serif",
                "sans-serif",
            ]
            .iter()
            .any(|alias| font.eq_ignore_ascii_case(alias)) =>
        {
            "Arial".into()
        }
        Some(font) if font.len() <= 100 => font,
        _ => "Arial".into(),
    }
}

fn control_art(
    sheet: &RgbaImage,
    x: u32,
    width: u32,
    height: u32,
) -> io::Result<[Arc<RenderImage>; 2]> {
    let up = subimage(sheet, x, 0, width, height)?;
    let down = subimage(sheet, x, 18, width, height)
        .ok()
        .filter(|image| *image != up && image.pixels().any(|p| *p != *image.get_pixel(0, 0)))
        .unwrap_or_else(|| {
            RgbaImage::from_fn(width, height, |x, y| {
                let mut p = *up.get_pixel(x.saturating_sub(1), y.saturating_sub(1));
                let tint = if x == 0 || y == 0 {
                    54
                } else if x + 1 == width || y + 1 == height {
                    10
                } else {
                    20
                };
                for c in &mut p.0[..3] {
                    *c = c.saturating_sub(tint);
                }
                p
            })
        });
    Ok([sprite(up), sprite(down)])
}

fn load_skin(path: &Path, base: Option<&Path>) -> Result<Skin, Box<dyn Error>> {
    let primary = zip_skin(path)?;
    let mut sheets = SkinSheets {
        primary,
        base: base
            .filter(|base| *base != path)
            .and_then(|p| zip_skin(p).ok()),
        fallback_parts: vec![],
    };
    // A modern skin or unrelated archive must not silently turn into Classic.
    let main = pick_sheet(&mut sheets.primary, &["main.bmp"], (275, 116)).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Missing 275×116 classic MAIN.BMP",
        )
    })?;
    let buttons = sheets.bitmap(&["cbuttons.bmp"], (136, 18))?;
    let controls = TRANSPORT_WIDTHS
        .iter()
        .scan(0, |x, &width| {
            let pair = control_art(&buttons, *x, width, 18);
            *x += width;
            Some(pair)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let eject = control_art(&buttons, 114, 22, 16)?;
    let primary_style = skin_file(&mut sheets.primary, "pledit.txt").ok();
    let base_style = sheets
        .base
        .as_mut()
        .and_then(|s| skin_file(s, "pledit.txt").ok())
        .unwrap_or_default();
    if primary_style.is_none() && !base_style.is_empty() {
        sheets.fallback_parts.push("pledit.txt");
    }
    let style = primary_style.as_deref().unwrap_or(&base_style);
    let mut colors = playlist_colors(&base_style);
    colors = playlist_colors_over(style, colors);
    let title = sheets.bitmap(&["titlebar.bmp"], (302, 14))?;
    let text = sheets.bitmap(&["text.bmp"], (135, 18))?;
    let playlist = sheets.bitmap(&["pledit.bmp"], (276, 110))?;
    let numbers = sheets.bitmap(&["nums_ex.bmp", "numbers.bmp"], (90, 13))?;
    let digits = (0..10)
        .map(|n| subimage(&numbers, n * 9, 0, 9, 13).map(sprite))
        .collect::<Result<Vec<_>, _>>()?;

    let position = sheets.bitmap(&["posbar.bmp"], (277, 10))?;
    let volume = sheets.bitmap(&["volume.bmp"], (68, 433))?;
    // Classic Winamp reuses the active skin's VOLUME sheet when BALANCE is absent.
    let balance_override = pick_sheet(&mut sheets.primary, &["balance.bmp"], (47, 433));
    let balance = balance_override.as_ref().unwrap_or(&volume);
    let shuffle = sheets.bitmap(&["shufrep.bmp"], (75, 85))?;
    let indicator = sheets.bitmap(&["playpaus.bmp"], (27, 9))?;
    let eq = sheets.bitmap(&["eqmain.bmp", "eqmain2.bmp"], (275, 148))?;
    // Some skins split the lower sprite bank into EQMAIN2.BMP.
    let eq_bank = sheets.bitmap(&["eqmain.bmp", "eqmain2.bmp"], (275, 314))?;
    let mut eq_panel = subimage(&eq, 0, 0, 275, 116)?;
    imageops::replace(&mut eq_panel, &subimage(&eq, 0, 134, 275, 14)?, 0, 0);
    imageops::replace(&mut eq_panel, &subimage(&eq_bank, 0, 294, 113, 19)?, 86, 17);
    let mut eq_panel_inactive = eq_panel.clone();
    if let Ok(off) = subimage(&eq, 0, 149, 275, 14) {
        imageops::replace(&mut eq_panel_inactive, &off, 0, 0);
    }
    let line = eq_bank.get_pixel(115, 303).0;
    let eq_line_color = u32::from(line[0]) << 16 | u32::from(line[1]) << 8 | u32::from(line[2]);
    let frame_series = |image: &RgbaImage, x, w| {
        (0..28)
            .map(|n| subimage(image, x, n * 15, w, 13).map(sprite))
            .collect::<Result<Vec<_>, _>>()
    };
    let toggles = [
        (28, 0, 47, 15, 30),
        (0, 0, 28, 15, 30),
        (0, 61, 23, 12, 73),
        (23, 61, 23, 12, 73),
    ]
    .into_iter()
    .map(|(x, y, w, h, on)| {
        Ok([
            sprite(subimage(&shuffle, x, y, w, h)?),
            sprite(subimage(&shuffle, x, on, w, h)?),
        ])
    })
    .collect::<Result<Vec<_>, io::Error>>()?;
    let eq_bands = (0..28)
        .map(|i| subimage(&eq_bank, 13 + i % 14 * 15, 164 + i / 14 * 65, 14, 63).map(sprite))
        .collect::<Result<Vec<_>, _>>()?;

    let own_vis = skin_file(&mut sheets.primary, "viscolor.txt").ok();
    let base_vis = sheets
        .base
        .as_mut()
        .and_then(|base| skin_file(base, "viscolor.txt").ok());
    Ok(Skin {
        mini_spectrum: mini_spectrum::Theme::from_skin(base_vis.as_deref(), own_vis.as_deref()),
        gen_art: pick_sheet(&mut sheets.primary, &["gen.bmp"], (178, 86)),
        title: sprite(subimage(&title, 27, 0, 275, 14)?),
        title_inactive: sprite(
            subimage(&title, 27, 15, 275, 14).or_else(|_| subimage(&title, 27, 0, 275, 14))?,
        ),
        clutter: subimage(&title, 304, 0, 8, 43).ok().map(sprite),
        menu_pressed: subimage(&title, 0, 9, 9, 9).ok().map(sprite),
        minimize: sprite(subimage(&title, 9, 0, 9, 9)?),
        close: sprite(subimage(&title, 18, 0, 9, 9)?),
        playlist: PlaylistTiles::load(&playlist)?,
        digits,
        marquee: font_from_sheet(&text, None)?,
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        panel: sprite(subimage(&main, 0, 0, 275, 116)?),
        controls,
        eject,
        playlist_font: playlist_font(style),
        position: sprite(subimage(&position, 0, 0, 248, 10)?),
        position_thumb: sprite(subimage(&position, 248, 0, 29, 10)?),
        volume: frame_series(&volume, 0, 68)?,
        volume_thumb: sprite(subimage(&volume, 15, 422, 14, 11)?),
        balance: (0..28)
            .map(|n| balance_frame(balance, n, balance_override.is_some()).map(sprite))
            .collect::<Result<Vec<_>, _>>()?,
        balance_thumb: sprite(subimage(balance, 15, 422, 14, 11)?),
        toggles,
        indicator: (0..3)
            .map(|i| subimage(&indicator, i * 9, 0, 9, 9).map(sprite))
            .collect::<Result<Vec<_>, _>>()?,
        eq_panel: sprite(eq_panel),
        eq_panel_inactive: sprite(eq_panel_inactive),
        eq_on: [
            sprite(subimage(&eq, 10, 119, 26, 12)?),
            sprite(subimage(&eq, 69, 119, 26, 12)?),
        ],
        eq_auto: [
            sprite(subimage(&eq, 36, 119, 32, 12)?),
            sprite(subimage(&eq, 95, 119, 32, 12)?),
        ],
        eq_presets: sprite(subimage(&eq_bank, 224, 164, 44, 12)?),
        eq_bands,
        eq_thumb: sprite(subimage(&eq_bank, 0, 164, 11, 11)?),
        eq_line_color,
        list_scroll: [
            sprite(subimage(&playlist, 52, 53, 8, 18)?),
            sprite(subimage(&playlist, 61, 53, 8, 18)?),
        ],
        colors,
        fallback_parts: sheets.fallback_parts,
    })
}

fn base_skin_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WINAMPFY_SKIN_BASE")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    let resource = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources")));
    resource
        .into_iter()
        .flat_map(|dir| [dir.join("base-2.91.wsz"), dir.join("Starter.wsz")])
        .chain([
            PathBuf::from("fixtures/base-2.91.wsz"),
            PathBuf::from("assets/Starter.wsz"),
        ])
        .find(|path| path.is_file())
}

#[derive(Clone, Copy)]
enum Transport {
    Previous,
    Play,
    Pause,
    Stop,
    Next,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct PlayerPreferences {
    eq_visible: bool,
    mini_mode: mini_spectrum::Mode,
    list_visible: bool,
    eq_on: bool,
    eq_auto: bool,
    shuffle: bool,
    repeat: bool,
    volume: f32,
    balance: f32,
    bands: [f32; 11],
    list_cols: u32,
    list_rows: u32,
    upper_x: u32,
}
impl Default for PlayerPreferences {
    fn default() -> Self {
        Self {
            eq_visible: true,
            mini_mode: mini_spectrum::Mode::Spectrum,
            list_visible: true,
            eq_on: true,
            eq_auto: false,
            shuffle: false,
            repeat: false,
            volume: 0.76,
            balance: 0.0,
            bands: [0.5; 11],
            list_cols: 0,
            list_rows: 0,
            upper_x: 0,
        }
    }
}
impl PlayerPreferences {
    fn path() -> Option<PathBuf> {
        Some(
            dirs::data_local_dir()?
                .join("Winampfy GPUI Lab")
                .join("player.json"),
        )
    }
    fn load() -> Self {
        let data = Self::path()
            .and_then(|p| File::open(p).ok())
            .and_then(|f| serde_json::from_reader(f.take(16 * 1024)).ok())
            .unwrap_or_else(Self::default);
        data.sanitized()
    }
    fn sanitized(mut self) -> Self {
        self.list_cols = self.list_cols.min(32);
        self.list_rows = self.list_rows.min(22);
        self.upper_x = self.upper_x.min(self.list_cols * LIST_STEP_W);
        self.volume = self.volume.clamp(0., 1.);
        self.balance = self.balance.clamp(-1., 1.);
        self.bands = self.bands.map(|band| band.clamp(0., 1.));
        self
    }
    fn save(&self) -> Result<(), Box<dyn Error>> {
        use std::io::Write;
        let path = Self::path().ok_or("No local data directory")?;
        let parent = path.parent().ok_or("Invalid preference path")?;
        std::fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&serde_json::to_vec(self)?)?;
        temp.persist(path)?;
        Ok(())
    }
    fn list_size(&self) -> ListSize {
        ListSize {
            cols: self.list_cols,
            rows: self.list_rows,
        }
    }
    fn size(&self) -> gpui::Size<gpui::Pixels> {
        let list = self.list_size();
        size(
            px(if self.list_visible {
                list.width()
            } else {
                WIDTH
            } as f32),
            px((MAIN_H
                + (if self.eq_visible { EQ_H } else { 0 })
                + (if self.list_visible { list.height() } else { 0 })) as f32),
        )
    }
}

#[derive(Default)]
struct Deck {
    track: usize,
    playing: bool,
    elapsed: Duration,
    started: Option<Instant>,
}

impl Deck {
    fn toggle(&mut self, command: Transport) {
        match command {
            Transport::Previous => {
                self.track = self.track.saturating_sub(1);
                self.reset();
            }
            Transport::Next => {
                self.track = (self.track + 1).min(ROWS - 1);
                self.reset();
            }
            Transport::Play if !self.playing => {
                self.playing = true;
                self.started = Some(Instant::now());
            }
            Transport::Pause if self.playing => {
                self.elapsed += self
                    .started
                    .take()
                    .map(|start| start.elapsed())
                    .unwrap_or_default();
                self.playing = false;
            }
            Transport::Stop => {
                self.playing = false;
                self.reset();
            }
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.elapsed = Duration::ZERO;
        self.started = self.playing.then(Instant::now);
    }

    fn select(&mut self, track: usize) {
        self.track = track.min(ROWS - 1);
        self.reset();
    }

    fn elapsed_seconds(&self) -> f32 {
        (self.elapsed
            + self
                .started
                .map(|start| start.elapsed())
                .unwrap_or_default())
        .as_secs_f32()
    }

    fn clock(&self) -> String {
        let seconds = (self.elapsed
            + self
                .started
                .map(|start| start.elapsed())
                .unwrap_or_default())
        .as_secs();
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}

struct Player {
    deck: Deck,
    spotify: Arc<spotify_engine::PlayerState>,
    spotify_status: spotify_engine::PlayerStatus,
    spotify_polling: bool,
    spotify_connecting: bool,
    spotify_message: Option<String>,
    tracks: Vec<spotify_ui::Track>,
    selected_track: Option<usize>,
    playlist_all_selected: bool,
    playlist_selection_open: bool,
    playlist_focus: FocusHandle,
    pending_track_scroll: Option<usize>,
    spotify_library: Option<WindowHandle<spotify_ui::Library>>,
    spotify_library_opening: bool,
    spotify_connection: Option<WindowHandle<spotify_ui::Connection>>,
    spotify_connection_opening: bool,
    about_window: Option<WindowHandle<about::Dialog>>,
    about_opening: bool,
    milkdrop: Option<milkdrop::Session>,
    skin: Skin,
    boot: Instant,
    first_render: bool,
    mini_mode: mini_spectrum::Mode,
    mini_display: mini_spectrum::Display,
    mini_task: Option<gpui::Task<()>>,
    smoke: bool,
    ticking: bool,
    eq_visible: bool,
    eq_window: Option<WindowHandle<PanelWindow>>,
    list_window: Option<WindowHandle<PanelWindow>>,
    eq_undocked: bool,
    list_undocked: bool,
    panel_opening: bool,
    list_visible: bool,
    eq_on: bool,
    eq_auto: bool,
    shuffle: bool,
    repeat: bool,
    volume: f32,
    balance: f32,
    bands: [f32; 11],
    scroll: UniformListScrollHandle,
    scroll_grab: Option<f32>,
    mouse_scroll_target: Option<f32>,
    skin_base: Option<PathBuf>,
    skin_error: bool,
    focused_pane: Pane,
    list_size: ListSize,
    upper_x: u32,
    resize_gesture: Option<ResizeGesture>,
    menu: CornerMenu,
    menu_focus: FocusHandle,
    museum: Option<WindowHandle<museum::Explorer>>,
    museum_opening: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Main,
    Eq,
    Playlist,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuPage {
    Main,
    Skins,
    Options,
    Playback,
}
#[derive(Clone, Copy)]
enum MenuAction {
    Sub(MenuPage),
    About,
    Equalizer,
    Playlist,
    OpenSkin,
    ExploreSkins,
    DefaultSkin,
    ResetLayout,
    Minimize,
    Play(Transport),
    DockEq,
    DockPlaylist,
    Milkdrop,
    MilkdropPreset,
    SpotifySongs,
    SpotifyPlaylists,
    RemoveTrack,
    ClearQueue,
    Exit,
}
#[derive(Clone, Copy)]
struct MenuItem {
    name: &'static str,
    action: Option<MenuAction>,
}
const fn menu_item(name: &'static str, action: MenuAction) -> MenuItem {
    MenuItem {
        name,
        action: Some(action),
    }
}
const MENU_DIVIDER: MenuItem = MenuItem {
    name: "",
    action: None,
};

use MenuAction as A;
const MENU_MAIN: &[MenuItem] = &[
    menu_item("About Winampfy…", A::About),
    MENU_DIVIDER,
    menu_item("Equalizer", A::Equalizer),
    menu_item("Playlist Editor", A::Playlist),
    MENU_DIVIDER,
    menu_item("Skins", A::Sub(MenuPage::Skins)),
    menu_item("Options", A::Sub(MenuPage::Options)),
    menu_item("Playback", A::Sub(MenuPage::Playback)),
    MENU_DIVIDER,
    menu_item("Exit", A::Exit),
];
const MENU_SKINS: &[MenuItem] = &[
    menu_item("Explore skins…", A::ExploreSkins),
    menu_item("Open skin…", A::OpenSkin),
    menu_item("Use default skin", A::DefaultSkin),
];
const MENU_OPTIONS: &[MenuItem] = &[
    menu_item("Minimize", A::Minimize),
    menu_item("Reset playlist size", A::ResetLayout),
    menu_item("Dock / undock equalizer", A::DockEq),
    menu_item("Dock / undock playlist", A::DockPlaylist),
    menu_item("MilkDrop", A::Milkdrop),
    menu_item("Import MilkDrop presets…", A::MilkdropPreset),
];
const MENU_PLAYBACK: &[MenuItem] = &[
    menu_item("Play", A::Play(Transport::Play)),
    menu_item("Pause", A::Play(Transport::Pause)),
    menu_item("Stop", A::Play(Transport::Stop)),
    MENU_DIVIDER,
    menu_item("Previous track", A::Play(Transport::Previous)),
    menu_item("Next track", A::Play(Transport::Next)),
    MENU_DIVIDER,
    menu_item("Spotify songs…", A::SpotifySongs),
    menu_item("Spotify playlists…", A::SpotifyPlaylists),
    menu_item("Remove selected track", A::RemoveTrack),
    menu_item("Clear queue", A::ClearQueue),
];
impl MenuPage {
    fn items(self) -> &'static [MenuItem] {
        match self {
            Self::Main => MENU_MAIN,
            Self::Skins => MENU_SKINS,
            Self::Options => MENU_OPTIONS,
            Self::Playback => MENU_PLAYBACK,
        }
    }
}
#[derive(Default)]
struct CornerMenu {
    open: bool,
    submenu: Option<MenuPage>,
    selected: Option<(MenuPage, usize)>,
}
fn menu_step(page: MenuPage, from: Option<usize>, down: bool) -> usize {
    let entries = page.items();
    let count = entries.len();
    let mut i = from.unwrap_or(if down { count - 1 } else { 0 });
    for _ in 0..count {
        i = if down {
            (i + 1) % count
        } else {
            (i + count - 1) % count
        };
        if entries[i].action.is_some() {
            return i;
        }
    }
    0
}
fn submenu_position(page: MenuPage) -> f32 {
    let mut y = MENU_Y + 2.0;
    for item in MenuPage::Main.items() {
        if matches!(item.action,Some(MenuAction::Sub(p)) if p==page) {
            return y;
        }
        y += if item.action.is_some() {
            MENU_ROW
        } else {
            MENU_GAP
        };
    }
    MENU_Y
}
fn menu_host_height(content: f32, open: bool) -> f32 {
    if open {
        content.max(MENU_MIN_H)
    } else {
        content
    }
}

impl Player {
    fn set_menu(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.open == open {
            return;
        }
        self.menu = CornerMenu {
            open,
            ..Default::default()
        };
        if open {
            self.scroll_grab = None;
            self.mouse_scroll_target = None;
            self.resize_gesture = None;
            self.menu_focus.focus(window, cx);
        }
        self.resize_panes(window, cx);
        if self.smoke {
            println!("gpui_menu_open={open}");
        }
    }

    fn menu_action(
        &mut self,
        action: MenuAction,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let MenuAction::Sub(page) = action {
            self.menu.submenu = Some(page);
            self.menu.selected = keyboard.then(|| (page, menu_step(page, None, true)));
            cx.notify();
            return;
        }
        self.set_menu(false, window, cx);
        match action {
            MenuAction::About => self.open_about(window, cx),
            MenuAction::Equalizer => self.toggle_panel(Pane::Eq, window, cx),
            MenuAction::Playlist => self.toggle_panel(Pane::Playlist, window, cx),
            MenuAction::DockEq => self.toggle_dock(Pane::Eq, window, cx),
            MenuAction::DockPlaylist => self.toggle_dock(Pane::Playlist, window, cx),
            MenuAction::OpenSkin => self.choose_skin(cx),
            MenuAction::ExploreSkins => self.explore_skins(window, cx),
            MenuAction::DefaultSkin => self.default_skin(cx),
            MenuAction::ResetLayout => {
                self.list_size = ListSize::default();
                self.upper_x = 0;
                self.resize_panes(window, cx);
            }
            MenuAction::Minimize => self.minimize_player(window),
            MenuAction::Milkdrop => {
                if self
                    .milkdrop
                    .as_ref()
                    .is_some_and(milkdrop::Session::is_running)
                {
                    self.milkdrop.take();
                } else {
                    self.open_milkdrop(
                        None,
                        milkdrop::player_origin(window, cx, self.main_inset()),
                    );
                }
                cx.notify();
            }
            MenuAction::MilkdropPreset => {
                let launch_origin = milkdrop::player_origin(window, cx, self.main_inset());
                let selection = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Import MilkDrop presets (.milk)".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = selection.await {
                        let job = cx
                            .background_executor()
                            .spawn(async move { milkdrop::import_presets(paths) });
                        let imported = job.await;
                        let _ = this.update(cx, |view, cx| {
                            match imported {
                                Ok((presets, skipped)) => {
                                    if let Some(selected) = presets.first() {
                                        if let Some(session) =
                                            view.milkdrop.as_ref().filter(|s| s.is_running())
                                        {
                                            if let Err(error) = session.choose_preset(selected) {
                                                view.spotify_message = Some(error);
                                            } else {
                                                view.spotify_message = Some(format!(
                                                    "{} MILKDROP PRESETS ADDED",
                                                    presets.len()
                                                ));
                                            }
                                        } else {
                                            view.open_milkdrop(
                                                Some(selected.clone()),
                                                launch_origin,
                                            );
                                        }
                                    } else {
                                        view.spotify_message = Some(format!(
                                            "NO VALID .MILK FILES ({skipped} SKIPPED)"
                                        ));
                                    }
                                }
                                Err(error) => view.spotify_message = Some(error),
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            MenuAction::Play(transport) => self.transport(transport, window, cx),
            MenuAction::SpotifySongs => self.open_spotify(spotify_ui::Mode::Songs, window, cx),
            MenuAction::SpotifyPlaylists => {
                self.open_spotify(spotify_ui::Mode::Playlists, window, cx)
            }
            MenuAction::RemoveTrack => self.remove_spotify_track(cx),
            MenuAction::ClearQueue => {
                if !self.smoke && !self.tracks.is_empty() {
                    let answer = window.prompt(
                        PromptLevel::Warning,
                        "Clear the playlist?",
                        Some("This removes tracks from Winampfy, not from your Spotify account."),
                        &["Cancel", "Clear"],
                        cx,
                    );
                    cx.spawn(async move |this, cx| {
                        if answer.await.ok() == Some(1) {
                            let _ = this.update(cx, |view, cx| {
                                view.tracks.clear();
                                view.playlist_all_selected = false;
                                view.selected_track = None;
                                view.persist_playlist(cx);
                            });
                        }
                    })
                    .detach();
                }
            }
            MenuAction::Exit => self.quit(cx),
            MenuAction::Sub(_) => unreachable!(),
        }
    }

    fn menu_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.menu.open {
            return;
        }
        let page = self
            .menu
            .selected
            .map(|(p, _)| p)
            .unwrap_or_else(|| self.menu.submenu.unwrap_or(MenuPage::Main));
        let index = self
            .menu
            .selected
            .filter(|(p, _)| *p == page)
            .map(|(_, i)| i);
        match event.keystroke.key.as_str() {
            "escape" => self.set_menu(false, window, cx),
            "up" | "down" => {
                let i = menu_step(page, index, event.keystroke.key == "down");
                self.menu.selected = Some((page, i));
                cx.notify();
            }
            "left" => {
                if let Some(sub) = self.menu.submenu.take() {
                    let i = MenuPage::Main
                        .items()
                        .iter()
                        .position(|item| matches!(item.action,Some(MenuAction::Sub(p)) if p==sub))
                        .unwrap_or(0);
                    self.menu.selected = Some((MenuPage::Main, i));
                    cx.notify();
                }
            }
            "right" | "enter" | "space" => {
                let i = index.unwrap_or_else(|| menu_step(page, None, true));
                if let Some(action) = page.items()[i].action {
                    if event.keystroke.key != "right" || matches!(action, MenuAction::Sub(_)) {
                        self.menu_action(action, true, window, cx);
                    }
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn menu_panel(
        &self,
        page: MenuPage,
        left: f32,
        top: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let width = if page == MenuPage::Main {
            MENU_W
        } else {
            SUBMENU_W
        };
        div()
            .id(match page {
                MenuPage::Main => "corner-menu",
                MenuPage::Skins => "skins-menu",
                MenuPage::Options => "options-menu",
                MenuPage::Playback => "playback-menu",
            })
            .role(Role::Menu)
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .bg(rgb(0xc0c0c0))
            .border_1()
            .border_color(rgb(0x151515))
            .px(px(2.0))
            .py(px(1.0))
            .font_family("Arial")
            .text_size(px(11.0))
            .line_height(px(MENU_ROW))
            .children(page.items().iter().enumerate().map(|(index, item)| {
                let Some(action) = item.action else {
                    return div()
                        .h(px(MENU_GAP))
                        .px(px(2.0))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .h(px(2.0))
                                .w_full()
                                .bg(rgb(0xffffff))
                                .border_t_1()
                                .border_color(rgb(0x808080)),
                        )
                        .into_any_element();
                };
                let selected = self.menu.selected == Some((page, index))
                    || matches!(action,MenuAction::Sub(sub) if self.menu.submenu==Some(sub));
                let check = match action {
                    MenuAction::Equalizer if self.eq_visible => "✓",
                    MenuAction::Playlist if self.list_visible => "✓",
                    _ => "",
                };
                let arrow = if matches!(action, MenuAction::Sub(_)) {
                    "▸"
                } else {
                    ""
                };
                div()
                    .id(index)
                    .role(Role::MenuItem)
                    .aria_label(item.name)
                    .cursor_pointer()
                    .h(px(MENU_ROW))
                    .w_full()
                    .flex()
                    .items_center()
                    .bg(rgb(if selected { 0x000080 } else { 0xc0c0c0 }))
                    .text_color(rgb(if selected { 0xffffff } else { 0x101010 }))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        if !*over || !view.menu.open {
                            return;
                        }
                        let selected = Some((page, index));
                        let submenu = if page == MenuPage::Main {
                            if let MenuAction::Sub(sub) = action {
                                Some(sub)
                            } else {
                                None
                            }
                        } else {
                            view.menu.submenu
                        };
                        if view.menu.selected != selected || view.menu.submenu != submenu {
                            view.menu.selected = selected;
                            view.menu.submenu = submenu;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.menu_action(action, false, window, cx);
                    }))
                    .child(div().w(px(18.0)).text_center().child(check))
                    .child(div().flex_1().whitespace_nowrap().child(item.name))
                    .child(div().w(px(12.0)).text_center().child(arrow))
                    .into_any_element()
            }))
    }

    fn mark_resize(&mut self, edge: Gripper, event: &MouseDownEvent, window: &mut Window) {
        let mouse = window.bounds().origin + event.position;
        self.resize_gesture = Some(ResizeGesture {
            edge,
            x: mouse.x.as_f32(),
            y: mouse.y.as_f32(),
            start: self.list_size,
            upper_x: if self.detached_pane(window) == Some(Pane::Playlist) {
                0
            } else {
                self.upper_x
            },
        });
    }
    fn resizing(
        &mut self,
        pointer: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(gesture) = self.resize_gesture else {
            return false;
        };
        let mouse = window.bounds().origin + pointer;
        let (target, inset) = resized_list(gesture, mouse.x.as_f32(), mouse.y.as_f32());
        let detached = self.detached_pane(window) == Some(Pane::Playlist);
        if target != self.list_size || (!detached && inset != self.upper_x) {
            self.list_size = target;
            self.upper_x = if detached {
                self.upper_x.min(target.width() - WIDTH)
            } else {
                inset
            };
            let h = self.playlist_origin(window) + target.height() as f32;
            window.resize_keep_edge(
                size(px(target.width() as f32), px(h)),
                gesture.edge.is_left(),
            );
            if self.smoke {
                println!(
                    "gpui_playlist_size={}x{} visible={} top_offset={}",
                    target.width(),
                    target.height(),
                    target.visible_rows(),
                    inset
                );
            }
            cx.notify();
        }
        true
    }
    fn grip(
        &self,
        id: &'static str,
        edge: Gripper,
        (x, y, w, h): (f32, f32, f32, f32),
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .cursor(edge.cursor())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, _| {
                    view.mark_resize(edge, event, window);
                }),
            )
    }

    fn playlist_y(&self) -> f32 {
        (MAIN_H
            + if self.eq_visible && !self.eq_undocked {
                EQ_H
            } else {
                0
            }) as f32
    }

    fn playlist_origin(&self, window: &Window) -> f32 {
        if self.detached_pane(window) == Some(Pane::Playlist) {
            0.
        } else {
            self.playlist_y()
        }
    }

    fn scroll_playlist_to(&mut self, row_y: f32, window: &Window, cx: &mut Context<Self>) {
        let Some(grab) = self.scroll_grab else { return };
        let fraction = scroll_pointer_fraction(
            self.list_size.body() as f32,
            row_y - self.playlist_origin(window) - SCROLL_Y,
            grab,
        );
        let count = self.track_count();
        if count == 0 {
            return;
        }
        let max = count.saturating_sub(self.list_size.visible_rows());
        let idx = (fraction * max as f32).round() as usize;
        self.mouse_scroll_target = Some(fraction);
        self.scroll.scroll_to_item_strict(idx, ScrollStrategy::Top);
        if self.smoke {
            println!("gpui_scroll_target={} ratio={:.3}", idx + 1, fraction);
        }
        cx.notify();
    }

    fn reveal_playing_row(&mut self, row: usize) {
        if row < self.track_count() {
            self.pending_track_scroll = Some(row);
            self.apply_playback_scroll();
            if self.smoke {
                println!("gpui_reveal_playing_row={}", row + 1);
            }
        }
    }

    fn apply_playback_scroll(&mut self) {
        if self.scroll_grab.is_none()
            && let Some(row) = self.pending_track_scroll.take()
            && row < self.track_count()
        {
            // Do not jump to the center if the playing track is already visible.
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn end_scroll_drag(&mut self, cx: &mut Context<Self>) {
        if self.scroll_grab.take().is_some() {
            self.mouse_scroll_target = None;
            self.apply_playback_scroll();
            cx.notify();
        }
    }

    fn resize_panes(&self, window: &mut Window, cx: &mut Context<Self>) {
        let base = self.playlist_y();
        let (w, h) = if self.list_visible && !self.list_undocked {
            (
                self.list_size.width() as f32,
                base + self.list_size.height() as f32,
            )
        } else {
            (WIDTH as f32, base)
        };
        let h = menu_host_height(h, self.menu.open);
        let target = size(px(w), px(h));
        if window.bounds().size != target {
            window.resize_keep_edge(target, false);
        }
        cx.notify();
    }

    fn explore_skins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.museum {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return;
            }
            self.museum = None;
        }
        if self.museum_opening {
            return;
        }
        self.museum_opening = true;
        let opening = museum::open(
            cx.weak_entity(),
            window.window_handle(),
            self.skin_base.clone(),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = opening.await;
            let _ = this.update(cx, |view, cx| {
                view.museum_opening = false;
                match result {
                    Ok(handle) => view.museum = Some(handle),
                    Err(error) => {
                        view.skin_error = true;
                        eprintln!("Could not open Skin Museum: {error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn default_skin(&mut self, cx: &mut Context<Self>) {
        let Some(base) = self.skin_base.clone() else {
            self.skin_error = true;
            cx.notify();
            return;
        };
        match load_skin(&base, None) {
            Ok(skin) => {
                if let Err(error) = museum::clear_preference() {
                    eprintln!("Default skin preference could not be reset: {error}");
                }
                self.skin = skin;
                self.skin_error = false;
                if self.smoke {
                    println!("gpui_skin_default=base-2.91.wsz");
                }
            }
            Err(error) => {
                self.skin_error = true;
                eprintln!("Could not load default Winamp skin: {error}");
            }
        }
        cx.notify();
    }

    fn choose_skin(&mut self, cx: &mut Context<Self>) {
        let base = self.skin_base.clone();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open Winamp Skin".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = selection.await {
                if let Some(path) = paths.into_iter().next() {
                    let result = load_skin(&path, base.as_deref()).map_err(|e| e.to_string());
                    let _ = this.update(cx, |view, cx| {
                        match result {
                            Ok(skin) => {
                                println!(
                                    "gpui_skin_loaded={} fallback={:?}",
                                    skin.name, skin.fallback_parts
                                );
                                view.skin = skin;
                                view.skin_error = false;
                            }
                            Err(error) => {
                                eprintln!("GPUI skin not loaded: {error}");
                                view.skin_error = true;
                            }
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn slider_hitbox(
        &self,
        id: &'static str,
        rect: (f32, f32, f32, f32),
        change: impl Fn(&mut Self, f32, f32) + Clone + 'static,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let (x, y, w, h) = rect;
        let drag_change = change.clone();
        div()
            .id(id)
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    change(view, event.position.x.as_f32(), event.position.y.as_f32());
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                if event.dragging() {
                    drag_change(view, event.position.x.as_f32(), event.position.y.as_f32());
                    cx.notify();
                }
            }))
    }

    fn eq_panel(&self, active: bool, y_origin: f32, cx: &Context<Self>) -> impl IntoElement {
        let bands = self.bands;
        let curve = (0..113).map(move |x| {
            let pos = (x as f32 / 112.0) * 9.0;
            let i = pos.floor() as usize;
            let frac = pos - i as f32;
            let value = bands[i + 1] * (1.0 - frac) + bands[(i + 2).min(10)] * frac;
            div()
                .absolute()
                .left(px(86.0 + x as f32))
                .top(px((17.0 + 18.0 * (1.0 - value)).round()))
                .w(px(1.0))
                .h(px(1.0))
                .bg(rgb(self.skin.eq_line_color))
        });
        let slots = (0..11_usize).map(move |i| {
            let x = if i == 0 {
                21.0
            } else {
                78.0 + (i as f32 - 1.0) * 18.0
            };
            let sprite_index = (self.bands[i] * 27.0).round() as usize;
            div()
                .id(i)
                .absolute()
                .left(px(x))
                .top(px(38.0))
                .w(px(14.0))
                .h(px(63.0))
                .child(img(self.skin.eq_bands[sprite_index].clone()).size_full())
                .child(place(
                    &self.skin.eq_thumb,
                    1.0,
                    ((1.0 - self.bands[i]) * 51.0).round(),
                    11.0,
                    11.0,
                ))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        view.bands[i] = (1.0
                            - (event.position.y.as_f32() - y_origin - 43.0) / 51.0)
                            .clamp(0.0, 1.0);
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                    if event.dragging() {
                        view.bands[i] = (1.0
                            - (event.position.y.as_f32() - y_origin - 43.0) / 51.0)
                            .clamp(0.0, 1.0);
                        cx.notify();
                    }
                }))
        });
        div()
            .relative()
            .w(px(275.0))
            .h(px(116.0))
            .child(
                img(if active {
                    self.skin.eq_panel.clone()
                } else {
                    self.skin.eq_panel_inactive.clone()
                })
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(250.0))
                    .h(px(14.0))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .child(
                skin_button("eq-close", (264.0, 3.0, 9.0, 9.0), None, None).on_click(cx.listener(
                    |view, _, window, cx| {
                        view.toggle_panel(Pane::Eq, window, cx);
                    },
                )),
            )
            .child(
                skin_button(
                    "eq-on",
                    (14.0, 18.0, 26.0, 12.0),
                    Some(&self.skin.eq_on[usize::from(self.eq_on)]),
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.eq_on = !view.eq_on;
                    cx.notify();
                })),
            )
            .child(
                skin_button(
                    "eq-auto",
                    (40.0, 18.0, 32.0, 12.0),
                    Some(&self.skin.eq_auto[usize::from(self.eq_auto)]),
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.eq_auto = !view.eq_auto;
                    cx.notify();
                })),
            )
            .child(
                skin_button(
                    "eq-flat",
                    (217.0, 18.0, 44.0, 12.0),
                    Some(&self.skin.eq_presets),
                    None,
                )
                .aria_label("Reset to flat")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.bands = [0.5; 11];
                    cx.notify();
                })),
            )
            .children(curve)
            .children(slots)
    }

    fn mini_is_playing(&self) -> bool {
        if self.smoke {
            self.deck.playing
        } else {
            self.spotify_status.state == "playing"
        }
    }

    fn update_mini_visualizer(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.detached_pane(window).is_some() {
            return;
        }
        let running = self.mini_mode != mini_spectrum::Mode::Off
            && self.mini_is_playing()
            && window.visibility().is_visible();
        if !running {
            if self.mini_task.take().is_some() {
                self.mini_display = mini_spectrum::Display::default();
            }
            return;
        }
        if self.mini_task.is_some() {
            return;
        }
        let target = window.window_handle();
        let smoke = self.smoke;
        let engine = self.spotify.clone();
        let capture = (!smoke).then(|| engine.capture_visualizer());
        let start = Instant::now();
        self.mini_task = Some(cx.spawn(async move |weak, cx| {
            let _capture = capture;
            let mut analyzer = Box::new(mini_spectrum::Analyzer::new());
            let mut seq = spotify_engine::player_visualizer_frame(&engine)
                .ok()
                .map(|p| p.sequence);
            let mut last_mode = mini_spectrum::Mode::Off;
            let mut logged = false;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                if weak
                    .update(cx, |view, _| {
                        let mode = view.mini_mode;
                        if mode != last_mode {
                            analyzer.display = mini_spectrum::Display::default();
                            last_mode = mode;
                        }
                        if smoke {
                            analyzer.push(
                                &mini_spectrum::test_signal(start.elapsed().as_secs_f32()),
                                mode,
                            );
                            if !logged {
                                println!("gpui_mini_spectrum=synthetic_pcm");
                                logged = true;
                            }
                        } else if let Ok(frame) = spotify_engine::player_visualizer_frame(&engine)
                            && seq != Some(frame.sequence)
                        {
                            seq = Some(frame.sequence);
                            analyzer.push(&frame.samples, mode);
                        } else {
                            analyzer.expire();
                        }
                        view.mini_display = analyzer.display;
                    })
                    .is_err()
                    || target.update(cx, |_, window, _| window.refresh()).is_err()
                {
                    break;
                }
            }
        }));
    }

    fn ensure_clock(&mut self, cx: &mut Context<Self>) {
        if !self.deck.playing || self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let ticking = this
                    .update(cx, |view, cx| {
                        if view.deck.playing {
                            cx.notify();
                            true
                        } else {
                            view.ticking = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !ticking {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Player {
    fn detached_pane(&self, window: &Window) -> Option<Pane> {
        let id = window.window_handle().window_id();
        if self.eq_window.is_some_and(|h| h.window_id() == id) {
            Some(Pane::Eq)
        } else if self.list_window.is_some_and(|h| h.window_id() == id) {
            Some(Pane::Playlist)
        } else {
            None
        }
    }

    fn toggle_panel(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let (visible, undocked, handle) = match pane {
            Pane::Eq => (&mut self.eq_visible, self.eq_undocked, self.eq_window),
            Pane::Playlist => (&mut self.list_visible, self.list_undocked, self.list_window),
            Pane::Main => return,
        };
        *visible = !*visible;
        if undocked {
            let show = *visible;
            if self.detached_pane(window) == Some(pane) && !show {
                window.dismiss_reusable();
            } else if let Some(handle) = handle {
                let _ = handle.update(cx, |_, panel, _| {
                    if show {
                        panel.activate_window();
                    } else {
                        panel.dismiss_reusable();
                    }
                });
            }
            cx.notify();
        } else {
            self.resize_panes(window, cx);
        }
    }

    fn toggle_dock(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel_opening {
            return;
        }
        let (handle, undocked, visible) = match pane {
            Pane::Eq => (self.eq_window, &mut self.eq_undocked, &mut self.eq_visible),
            Pane::Playlist => (
                self.list_window,
                &mut self.list_undocked,
                &mut self.list_visible,
            ),
            Pane::Main => return,
        };
        let detach = !*undocked;
        *undocked = detach;
        *visible = true;
        if let Some(handle) = handle {
            let panel_size = if pane == Pane::Eq {
                size(px(WIDTH as f32), px(EQ_H as f32))
            } else {
                size(
                    px(self.list_size.width() as f32),
                    px(self.list_size.height() as f32),
                )
            };
            let _ = handle.update(cx, |_, panel, _| {
                if detach {
                    if panel.bounds().size != panel_size {
                        panel.resize_keep_edge(panel_size, false);
                    }
                    panel.activate_window();
                } else {
                    panel.dismiss_reusable();
                }
            });
        } else if detach {
            self.panel_opening = true;
            let parent = window.window_handle();
            let dim = self.list_size;
            let size = if pane == Pane::Eq {
                size(px(WIDTH as f32), px(EQ_H as f32))
            } else {
                size(px(dim.width() as f32), px(dim.height() as f32))
            };
            let mut bounds = Bounds::centered(None, size, cx);
            bounds.origin = window.window_bounds().get_bounds().origin + point(px(25.), px(45.));
            let player = cx.weak_entity();
            let opening = cx.open_window(
                WindowOptions {
                    titlebar: None,
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_decorations: Some(WindowDecorations::Client),
                    app_owns_titlebar_drag: true,
                    is_resizable: false,
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                move |window, cx| {
                    let close_player = player.clone();
                    window.on_window_should_close(cx, move |window, cx| {
                        let _ = close_player.update(cx, |view, cx| {
                            if pane == Pane::Eq {
                                view.eq_visible = false;
                            } else {
                                view.list_visible = false;
                            }
                            cx.notify();
                        });
                        window.dismiss_reusable();
                        false
                    });
                    cx.new(|_| PanelWindow { player })
                },
            );
            cx.spawn(async move |this, cx| {
                let result = opening.await;
                let _ = this.update(cx, |view, cx| {
                    view.panel_opening = false;
                    match result {
                        Ok(handle) => {
                            if pane == Pane::Eq {
                                view.eq_window = Some(handle);
                            } else {
                                view.list_window = Some(handle);
                            }
                        }
                        Err(error) => {
                            if pane == Pane::Eq {
                                view.eq_undocked = false;
                            } else {
                                view.list_undocked = false;
                            }
                            view.spotify_message = Some(error.to_string());
                        }
                    }
                    cx.notify();
                });
                let _ = parent.update(cx, |_, _, cx| cx.refresh_windows());
            })
            .detach();
        }
        self.resize_panes(window, cx);
    }

    fn minimize_player(&self, window: &Window) {
        if let Some(session) = self
            .milkdrop
            .as_ref()
            .filter(|session| session.is_running())
        {
            session.set_player_minimized(true);
        }
        window.minimize_window();
    }

    fn open_milkdrop(&mut self, preset: Option<PathBuf>, origin: (i32, i32)) {
        match milkdrop::start(self.spotify.clone(), preset, &self.skin, origin) {
            Ok(session) => {
                self.milkdrop = Some(session);
                self.spotify_message = None;
            }
            Err(message) => self.spotify_message = Some(message),
        }
    }
    fn save_preferences(&self) {
        if self.smoke {
            return;
        }
        let prefs = PlayerPreferences {
            eq_visible: self.eq_visible,
            mini_mode: self.mini_mode,
            list_visible: self.list_visible,
            eq_on: self.eq_on,
            eq_auto: self.eq_auto,
            shuffle: self.shuffle,
            repeat: self.repeat,
            volume: self.volume,
            balance: self.balance,
            bands: self.bands,
            list_cols: self.list_size.cols,
            list_rows: self.list_size.rows,
            upper_x: self.upper_x,
        };
        if let Err(e) = prefs.save() {
            eprintln!("Winampfy preferences not saved: {e}");
        }
    }
    fn quit(&self, cx: &mut Context<Self>) {
        self.save_preferences();
        cx.quit();
    }
    fn main_inset(&self) -> f32 {
        if self.list_visible && !self.list_undocked {
            self.upper_x as f32
        } else {
            0.
        }
    }
    fn track_count(&self) -> usize {
        if self.smoke { ROWS } else { self.tracks.len() }
    }
    fn is_spotify_ready(&self) -> bool {
        self.spotify.is_connected()
    }

    fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let font = self.skin.playlist_font.clone().into();
        if let Some(about) = self.about_window {
            if about
                .update(cx, |view, window, cx| view.show(font, window, cx))
                .is_ok()
            {
                return;
            }
            self.about_window = None;
        }
        if self.about_opening {
            return;
        }
        self.about_opening = true;
        let pending = about::open(
            window.window_handle(),
            self.skin.playlist_font.clone().into(),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = pending.await;
            let _ = this.update(cx, |player, cx| {
                player.about_opening = false;
                match result {
                    Ok(handle) => player.about_window = Some(handle),
                    Err(error) => {
                        player.spotify_message = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn open_spotify(
        &mut self,
        mode: spotify_ui::Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_spotify_ready() {
            self.open_spotify_connection(Some(mode), window, cx);
            return;
        }
        if let Some(handle) = self.spotify_library {
            if handle
                .update(cx, |view, window, cx| {
                    window.activate_window();
                    view.set_mode(mode, window, cx);
                })
                .is_ok()
            {
                return;
            }
            self.spotify_library = None;
        }
        if self.spotify_library_opening {
            return;
        }
        self.spotify_library_opening = true;
        let opening = spotify_ui::open(
            cx.weak_entity(),
            window.window_handle(),
            self.spotify.clone(),
            mode,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = opening.await;
            let _ = this.update(cx, |view, cx| {
                view.spotify_library_opening = false;
                match result {
                    Ok(handle) => view.spotify_library = Some(handle),
                    Err(e) => view.spotify_message = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_spotify_connection(
        &mut self,
        next: Option<spotify_ui::Mode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent = window.window_handle();
        if let Some(handle) = self.spotify_connection {
            if handle
                .update(cx, |view, window, cx| view.show(parent, next, window, cx))
                .is_ok()
            {
                return;
            }
            self.spotify_connection = None;
        }
        if self.spotify_connection_opening {
            return;
        }
        self.spotify_connection_opening = true;
        let opening = spotify_ui::open_connection(cx.weak_entity(), parent, next, cx);
        cx.spawn(async move |this, cx| {
            let result = opening.await;
            let _ = this.update(cx, |view, cx| {
                view.spotify_connection_opening = false;
                match result {
                    Ok(handle) => view.spotify_connection = Some(handle),
                    Err(error) => view.spotify_message = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn connect_spotify(&mut self, cx: &mut Context<Self>) {
        if self.spotify_connecting || self.is_spotify_ready() {
            return;
        }
        let runtime = match spotify_ui::runtime() {
            Ok(runtime) => runtime,
            Err(error) => {
                self.spotify_message = Some(error);
                cx.notify();
                return;
            }
        };
        self.spotify_connecting = true;
        self.spotify_message = Some("CONNECTING TO SPOTIFY".into());
        let engine = self.spotify.clone();
        if !self.spotify_polling {
            self.spotify_polling = true;
            {
                let _entered = runtime.enter();
                engine.spawn_guardian();
            }
            cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let alive = weak
                        .update(cx, |view, cx| {
                            if let Some(snapshot) = view.spotify.snapshot()
                                && snapshot != view.spotify_status
                            {
                                let uri_changed =
                                    snapshot.track_uri != view.spotify_status.track_uri;
                                if (uri_changed
                                    || snapshot.track_sequence
                                        != view.spotify_status.track_sequence)
                                    && let Some(uri) = snapshot.track_uri.as_deref()
                                    && let Some(row) = playback_queue_row(
                                        &view.tracks,
                                        uri,
                                        view.spotify.queue_index(),
                                    )
                                    && (uri_changed || view.selected_track != Some(row))
                                {
                                    view.selected_track = Some(row);
                                    view.reveal_playing_row(row);
                                }
                                let status_changed = snapshot.state != view.spotify_status.state;
                                view.spotify_status = snapshot;
                                if status_changed && let Some(handle) = view.spotify_library {
                                    let _ = handle.update(cx, |_, _, cx| cx.notify());
                                }
                                cx.notify();
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
            })
            .detach();
        }
        let job = runtime.spawn(async move { spotify_engine::spotify_login(&engine).await });
        cx.spawn(async move |this, cx| {
            let result: Result<_, String> = job.await.map_err(|e| e.to_string()).and_then(|x| x);
            let _ = this.update(cx, |view, cx| {
                view.spotify_connecting = false;
                match result {
                    Ok(status) => {
                        if let Some(uri) = status.track_uri.as_deref()
                            && let Some(row) =
                                playback_queue_row(&view.tracks, uri, view.spotify.queue_index())
                        {
                            view.selected_track = Some(row);
                            view.reveal_playing_row(row);
                        }
                        view.spotify_status = status;
                        view.spotify_message = None;
                        view.sync_queue();
                    }
                    Err(message) => view.spotify_message = Some(message),
                }
                if let Some(handle) = view.spotify_library {
                    let _ = handle.update(cx, |_, _, cx| cx.notify());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sync_queue(&self) {
        let _ = spotify_engine::player_set_queue(
            self.tracks.iter().map(|t| t.uri.clone()).collect(),
            &self.spotify,
        );
        if let Some(uri) = &self.spotify_status.track_uri {
            let _ = spotify_engine::player_set_current(uri.clone(), &self.spotify);
        }
    }

    fn persist_playlist(&mut self, cx: &mut Context<Self>) {
        self.sync_queue();
        let result = spotify_ui::save_queue(&self.tracks);
        self.report_spotify(result);
        cx.notify();
    }

    fn add_spotify_tracks(
        &mut self,
        tracks: Vec<spotify_ui::Track>,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        if replace {
            self.tracks.clear();
            self.playlist_all_selected = false;
            self.selected_track = None;
        }
        self.tracks.extend(
            tracks
                .into_iter()
                .take(ROWS.saturating_sub(self.tracks.len())),
        );
        if self.selected_track.is_none() && !self.tracks.is_empty() {
            self.selected_track = Some(0);
        }
        self.persist_playlist(cx);
    }

    fn select_all_playlist(&mut self, cx: &mut Context<Self>) {
        let count = self.track_count();
        self.playlist_all_selected = count != 0;
        if self.selected_track.is_none() && !self.smoke && count != 0 {
            self.selected_track = Some(0);
        }
        self.playlist_selection_open = false;
        if self.smoke {
            println!("gpui_select_all={count}");
        }
        cx.notify();
    }

    fn clear_playlist_selection(&mut self, cx: &mut Context<Self>) {
        self.playlist_all_selected = false;
        self.playlist_selection_open = false;
        self.selected_track = None;
        cx.notify();
    }

    fn playlist_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if is_playlist_select_all(&event.keystroke.key, event.keystroke.modifiers) {
            self.select_all_playlist(cx);
        } else if event.keystroke.key == "escape" && self.playlist_selection_open {
            self.playlist_selection_open = false;
            cx.notify();
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn remove_spotify_track(&mut self, cx: &mut Context<Self>) {
        if self.playlist_all_selected {
            self.tracks.clear();
            self.selected_track = None;
            self.playlist_all_selected = false;
            self.persist_playlist(cx);
            return;
        }
        if let Some(index) = self
            .selected_track
            .filter(|index| *index < self.tracks.len())
        {
            self.tracks.remove(index);
            self.selected_track = if self.tracks.is_empty() {
                None
            } else {
                Some(index.min(self.tracks.len() - 1))
            };
            self.persist_playlist(cx);
        }
    }

    fn play_index(&mut self, index: usize) -> Result<(), String> {
        let uri = self
            .tracks
            .get(index)
            .ok_or("No track selected")?
            .uri
            .clone();
        spotify_engine::player_load_uri(uri.clone(), Some(true), &self.spotify)?;
        self.spotify.set_current_index(index);
        self.selected_track = Some(index);
        self.reveal_playing_row(index);
        Ok(())
    }

    fn report_spotify(&mut self, result: Result<(), String>) {
        self.spotify_message = result.err();
    }

    fn transport(&mut self, action: Transport, window: &mut Window, cx: &mut Context<Self>) {
        use spotify_engine as engine;
        if self.smoke {
            let previous = self.deck.track;
            self.deck.toggle(action);
            if previous != self.deck.track || matches!(action, Transport::Play) {
                self.reveal_playing_row(self.deck.track);
            }
            self.ensure_clock(cx);
            cx.notify();
            return;
        }
        if !self.is_spotify_ready() {
            if matches!(action, Transport::Play) {
                self.open_spotify_connection(None, window, cx);
            } else if matches!(action, Transport::Pause | Transport::Stop) {
                // Keep explicit user intent even while the session is reconnecting.
                let _ = match action {
                    Transport::Pause => engine::player_pause(&self.spotify),
                    _ => engine::player_stop(&self.spotify),
                };
            }
            return;
        }
        let state = self
            .spotify
            .snapshot()
            .unwrap_or_else(|| self.spotify_status.clone());
        let current = state
            .track_uri
            .as_deref()
            .and_then(|uri| playback_queue_row(&self.tracks, uri, self.spotify.queue_index()));
        let selected = self.selected_track.or(current);
        let result = match action {
            Transport::Play => {
                if let Some(index) = selected.filter(|i| {
                    Some(*i) != current
                        || !matches!(
                            state.state.as_str(),
                            "playing" | "paused" | "stopped" | "loading"
                        )
                }) {
                    self.play_index(index)
                } else if current.is_some()
                    || matches!(state.state.as_str(), "playing" | "paused" | "loading")
                {
                    engine::player_play(&self.spotify)
                } else if !self.tracks.is_empty() {
                    self.play_index(0)
                } else {
                    self.open_spotify(spotify_ui::Mode::Songs, window, cx);
                    Ok(())
                }
            }
            Transport::Pause => engine::player_pause(&self.spotify),
            Transport::Stop => engine::player_stop(&self.spotify),
            Transport::Next | Transport::Previous => {
                if self.tracks.is_empty() {
                    if matches!(action, Transport::Next) {
                        engine::player_next(&self.spotify)
                    } else {
                        engine::player_previous(&self.spotify)
                    }
                } else {
                    let origin = current.or(selected).unwrap_or(0);
                    let index = if matches!(action, Transport::Next) {
                        engine::next_queue_index(
                            self.tracks.len(),
                            origin,
                            self.shuffle,
                            self.repeat,
                        )
                    } else {
                        origin
                            .checked_sub(1)
                            .or_else(|| self.repeat.then_some(self.tracks.len() - 1))
                    };
                    match index {
                        Some(index) => self.play_index(index),
                        None => Ok(()),
                    }
                }
            }
        };
        self.report_spotify(result);
        cx.notify();
    }
}

fn playback_queue_row(
    tracks: &[spotify_ui::Track],
    uri: &str,
    known_index: Option<usize>,
) -> Option<usize> {
    known_index
        .filter(|&row| tracks.get(row).is_some_and(|track| track.uri == uri))
        .or_else(|| tracks.iter().position(|track| track.uri == uri))
}

fn place(bitmap: &Arc<RenderImage>, x: f32, y: f32, w: f32, h: f32) -> impl IntoElement {
    img(bitmap.clone())
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
}
fn action_slot(id: &'static str, x: f32, y: f32, w: f32, h: f32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .role(Role::Button)
        .aria_label(id)
        .cursor_pointer()
}
fn is_playlist_select_all(key: &str, modifiers: gpui::Modifiers) -> bool {
    key.eq_ignore_ascii_case("a")
        && (modifiers.platform || modifiers.control)
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.function
}

// Paint the pressed layer last, over the skin, rather than coloring the
// invisible hitbox behind it. GPUI clears grouped active state on mouse-up.
fn skin_button(
    id: &'static str,
    bounds: (f32, f32, f32, f32),
    up: Option<&Arc<RenderImage>>,
    down: Option<&Arc<RenderImage>>,
) -> gpui::Stateful<gpui::Div> {
    let (x, y, w, h) = bounds;
    action_slot(id, x, y, w, h)
        .group(id)
        .when_some(up, |d, image| d.child(img(image.clone()).size_full()))
        .child(
            div()
                .id("pressed-art")
                // The cursor makes GPUI register a hitbox even at opacity 0.
                .cursor_pointer()
                .absolute()
                .left_0()
                .top_0()
                .size_full()
                .opacity(0.)
                .group_active(id, |d| d.opacity(1.))
                .when_some(down, |d, image| d.child(img(image.clone()).size_full()))
                .when(down.is_none(), |d| {
                    d.bg(gpui::rgba(0x00000048))
                        .border_1()
                        .border_color(gpui::rgba(0x00000072))
                }),
        )
}
fn sample_track(index: usize) -> (String, &'static str) {
    let examples = [
        ("DJ Mike Llama - Llama Whippin' Intro", "0:05"),
        ("Diablo Swing Orchestra - Heroines", "5:22"),
        ("Eclectek - We Are Going To Eclecfunk Your Mind", "3:10"),
        ("Auto-Pilot - Seventeen", "3:34"),
    ];
    if let Some(&(title, time)) = examples.get(index) {
        (title.to_owned(), time)
    } else {
        (format!("Demo Track {:05}", index + 1), "3:42")
    }
}
struct PanelWindow {
    player: gpui::WeakEntity<Player>,
}
impl Render for PanelWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.player
            .update(cx, |player, cx| {
                player.render(window, cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(session) = self
            .milkdrop
            .as_mut()
            .filter(|session| session.is_running())
        {
            session.update_skin(&self.skin);
        }
        if !self.first_render {
            self.first_render = true;
            println!(
                "gpui_first_render_ms={:.1}",
                self.boot.elapsed().as_secs_f64() * 1_000.0
            );
        }

        let detached = self.detached_pane(window);
        if detached.is_none() {
            self.update_mini_visualizer(window, cx);
        }
        if detached == Some(Pane::Eq) {
            return self
                .eq_panel(window.is_window_active(), 0., cx)
                .into_any_element();
        }
        let transport_buttons = [
            ("previous", Transport::Previous),
            ("play", Transport::Play),
            ("pause", Transport::Pause),
            ("stop", Transport::Stop),
            ("next", Transport::Next),
        ];

        let status = if self.deck.playing {
            0
        } else if self.deck.elapsed.is_zero() {
            2
        } else {
            1
        };
        let status = if self.smoke {
            status
        } else {
            match self.spotify_status.state.as_str() {
                "playing" => 0,
                "paused" => 2,
                _ => 1,
            }
        };
        let title = if self.skin_error {
            "INVALID CLASSIC SKIN".into()
        } else if self.smoke {
            format!(
                "{}. {}  ",
                self.deck.track + 1,
                sample_track(self.deck.track).0
            )
        } else if let Some(message) = &self.spotify_message {
            message.clone()
        } else if let Some(track) = &self.spotify_status.track_title {
            let artist = self.spotify_status.artist.as_deref().unwrap_or("");
            format!("{artist} - {track}")
        } else {
            self.selected_track
                .and_then(|i| self.tracks.get(i))
                .map(|t| format!("{} - {}", t.artist, t.title))
                .unwrap_or_else(|| "WINAMPFY - SPOTIFY".into())
        };
        let play_position = if self.smoke {
            self.deck.elapsed_seconds() / 222.0
        } else {
            self.spotify_status.position_ms.unwrap_or(0) as f32
                / self.spotify_status.duration_ms.unwrap_or(1).max(1) as f32
        };
        let clock = if self.smoke {
            self.deck.clock()
        } else {
            let t = self.spotify_status.position_ms.unwrap_or(0) / 1000;
            format!("{:02}:{:02}", (t / 60).min(99), t % 60)
        };
        let palette = self.skin.colors;
        let playlist = uniform_list(
            "playlist",
            self.track_count(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                if this.smoke {
                    println!("gpui_rows_requested={}..{}", range.start, range.end);
                }
                range
                    .map(|index| {
                        let (selected, name, time) = if this.smoke {
                            let (name, time) = sample_track(index);
                            (
                                this.playlist_all_selected || this.deck.track == index,
                                name,
                                time.to_string(),
                            )
                        } else {
                            let track = &this.tracks[index];
                            (
                                this.playlist_all_selected || this.selected_track == Some(index),
                                format!("{} - {}", track.artist, track.title),
                                spotify_ui::duration(track.duration_ms),
                            )
                        };
                        let label = format!("{}. {name}", index + 1);
                        div()
                            .id(index)
                            .role(Role::ListItem)
                            .aria_label(label.clone())
                            .flex()
                            .items_center()
                            .h(px(13.0))
                            .w_full()
                            .px(px(2.0))
                            .gap(px(3.0))
                            .bg(rgb(if selected {
                                palette.selected
                            } else {
                                palette.background
                            }))
                            .text_color(rgb(if selected {
                                palette.current
                            } else {
                                palette.normal
                            }))
                            .hover(|row| row.bg(rgb(palette.selected)))
                            .cursor_pointer()
                            .on_click(cx.listener(
                                move |view, event: &gpui::ClickEvent, window, cx| {
                                    view.playlist_focus.focus(window, cx);
                                    view.playlist_all_selected = false;
                                    view.playlist_selection_open = false;
                                    if view.smoke {
                                        view.deck.select(index);
                                        println!("gpui_selected_track={}", index + 1);
                                    } else {
                                        view.selected_track = Some(index);
                                        if event.click_count() >= 2 {
                                            if view.is_spotify_ready() {
                                                let result = view.play_index(index);
                                                view.report_spotify(result);
                                            } else {
                                                view.open_spotify(
                                                    spotify_ui::Mode::Songs,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        }
                                    }
                                    cx.notify();
                                },
                            ))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(div().flex_none().child(time))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();

        let focused = window.is_window_active();
        let front = div()
            .relative()
            .w(px(275.0))
            .h(px(116.0))
            .child(img(self.skin.panel.clone()).size_full())
            .child(
                img(if focused && self.focused_pane == Pane::Main {
                    self.skin.title.clone()
                } else {
                    self.skin.title_inactive.clone()
                })
                .absolute()
                .left_0()
                .top_0()
                .w(px(275.0))
                .h(px(14.0)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .left(px(15.0))
                    .w(px(225.0))
                    .h(px(14.0))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .child(
                action_slot("winamp-corner-menu", 0.0, 0.0, 15.0, 14.0)
                    .aria_label("Winamp menu")
                    .when(self.menu.open, |d| {
                        d.when_some(self.skin.menu_pressed.as_ref(), |d, art| {
                            d.child(place(art, 3.0, 3.0, 9.0, 9.0))
                        })
                    })
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.set_menu(!view.menu.open, window, cx)
                    })),
            )
            .child(
                skin_button(
                    "minimize-window",
                    (244.0, 3.0, 9.0, 9.0),
                    Some(&self.skin.minimize),
                    None,
                )
                .aria_label("Minimize")
                .on_click(cx.listener(|view, _, window, _| view.minimize_player(window))),
            )
            .child(
                skin_button(
                    "close-window",
                    (264.0, 3.0, 9.0, 9.0),
                    Some(&self.skin.close),
                    None,
                )
                .aria_label("Close")
                .on_click(cx.listener(|view, _, _, cx| view.quit(cx))),
            )
            .child(
                div()
                    .absolute()
                    .left(px(38.0))
                    .top(px(26.0))
                    .child(clock_label(&self.skin, &clock)),
            )
            .child(mini_spectrum::panel(
                &self.skin.mini_spectrum,
                self.mini_display,
                self.mini_mode,
                self.mini_is_playing(),
                cx,
            ))
            .child(
                div()
                    .absolute()
                    .left(px(112.0))
                    .top(px(27.0))
                    .overflow_hidden()
                    .w(px(154.0))
                    .child(bitmap_label(
                        &self.skin.marquee,
                        &title.chars().take(30).collect::<String>(),
                    )),
            )
            .when_some(self.skin.clutter.as_ref(), |d, art| {
                d.child(place(art, 10.0, 22.0, 8.0, 43.0))
            })
            .child(place(&self.skin.indicator[status], 23.0, 26.0, 9.0, 9.0))
            .child(place(&self.skin.position, 16.0, 72.0, 248.0, 10.0))
            .when(
                self.deck.playing
                    || !self.deck.elapsed.is_zero()
                    || (!self.smoke && self.spotify_status.duration_ms.is_some()),
                |d| {
                    d.child(place(
                        &self.skin.position_thumb,
                        16.0 + play_position.clamp(0.0, 1.0) * 219.0,
                        72.0,
                        29.0,
                        10.0,
                    ))
                },
            )
            .child(self.slider_hitbox(
                "seek",
                (16.0, 72.0, 248.0, 10.0),
                |view, x, _| {
                    let fraction = ((x - view.main_inset() - 30.0) / 219.0).clamp(0.0, 1.0);
                    if view.smoke {
                        view.deck.elapsed = Duration::from_secs_f32(fraction * 222.0);
                        view.deck.started = view.deck.playing.then(Instant::now);
                    } else if let Some(ms) = view.spotify_status.duration_ms {
                        let result = spotify_engine::player_seek(
                            (fraction * ms as f32) as u32,
                            &view.spotify,
                        );
                        view.report_spotify(result);
                    }
                },
                cx,
            ))
            .child(place(
                &self.skin.volume[(self.volume * 27.0).round() as usize],
                107.0,
                57.0,
                68.0,
                13.0,
            ))
            .child(place(
                &self.skin.volume_thumb,
                107.0 + (self.volume * 54.0).round(),
                58.0,
                14.0,
                11.0,
            ))
            .child(self.slider_hitbox(
                "volume",
                (107.0, 57.0, 68.0, 13.0),
                |view, x, _| {
                    view.volume = ((x - view.main_inset() - 114.0) / 54.0).clamp(0.0, 1.0);
                    if !view.smoke {
                        let result = spotify_engine::player_set_volume(
                            (view.volume * 100.0).round() as u8,
                            &view.spotify,
                        );
                        view.report_spotify(result);
                    }
                },
                cx,
            ))
            .child(place(
                &self.skin.balance[(self.balance.abs() * 27.0).round() as usize],
                177.0,
                57.0,
                38.0,
                13.0,
            ))
            .child(place(
                &self.skin.balance_thumb,
                177.0 + ((self.balance + 1.0) * 12.0).round(),
                58.0,
                14.0,
                11.0,
            ))
            .child(self.slider_hitbox(
                "balance",
                (177.0, 57.0, 38.0, 13.0),
                |view, x, _| view.balance = ((x - 196.0) / 12.0).clamp(-1.0, 1.0),
                cx,
            ))
            .child(
                skin_button(
                    "toggle-eq",
                    (219.0, 58.0, 23.0, 12.0),
                    Some(&self.skin.toggles[2][usize::from(self.eq_visible)]),
                    None,
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    view.toggle_panel(Pane::Eq, window, cx);
                })),
            )
            .child(
                skin_button(
                    "toggle-playlist",
                    (242.0, 58.0, 23.0, 12.0),
                    Some(&self.skin.toggles[3][usize::from(self.list_visible)]),
                    None,
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    view.toggle_panel(Pane::Playlist, window, cx);
                })),
            )
            .child(
                skin_button(
                    "open-classic-skin",
                    (136.0, 88.0, 22.0, 16.0),
                    Some(&self.skin.eject[0]),
                    Some(&self.skin.eject[1]),
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    if view.smoke {
                        view.choose_skin(cx);
                    } else {
                        view.open_spotify(spotify_ui::Mode::Songs, window, cx);
                    }
                })),
            )
            .child(
                skin_button(
                    "shuffle",
                    (164.0, 89.0, 47.0, 15.0),
                    Some(&self.skin.toggles[0][usize::from(self.shuffle)]),
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.shuffle = !view.shuffle;
                    view.spotify.set_queue_mode(view.shuffle, view.repeat);
                    cx.notify();
                })),
            )
            .child(
                skin_button(
                    "repeat",
                    (211.0, 89.0, 28.0, 15.0),
                    Some(&self.skin.toggles[1][usize::from(self.repeat)]),
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.repeat = !view.repeat;
                    view.spotify.set_queue_mode(view.shuffle, view.repeat);
                    cx.notify();
                })),
            )
            .children(transport_buttons.into_iter().enumerate().scan(
                16.0,
                |x, (i, (id, action))| {
                    let width = TRANSPORT_WIDTHS[i] as f32;
                    let art = &self.skin.controls[i];
                    let button =
                        skin_button(id, (*x, 88.0, width, 18.0), Some(&art[0]), Some(&art[1]))
                            .tab_stop(true)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.transport(action, window, cx);
                            }));
                    *x += width;
                    Some(button)
                },
            ));

        let dim = self.list_size;
        let list_w = dim.width() as f32;
        let list_h = dim.height() as f32;
        let rail_h = dim.body() as f32;
        let upper_offset = if self.list_visible && !self.list_undocked {
            self.upper_x as f32
        } else {
            0.0
        };
        let active =
            focused && (detached == Some(Pane::Playlist) || self.focused_pane == Pane::Playlist);
        // Listen to moves outside the old window bounds during expansion.
        let weak = cx.weak_entity();
        let resize_events = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let move_view = weak.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !event.dragging() {
                        return;
                    }
                    let _ = move_view.update(cx, |view, cx| {
                        view.resizing(event.position, window, cx);
                    });
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                    if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                        return;
                    }
                    let _ = weak.update(cx, |view, _| {
                        view.resize_gesture = None;
                    });
                });
            },
        )
        .absolute()
        .w(px(0.0))
        .h(px(0.0));
        // Paint after the virtual list updates its ScrollHandle. This avoids
        // a frame lag or a stale thumb when the user scrolls with the trackpad.
        let thumb_scroll = self.scroll.clone();
        let thumb_requested = self.mouse_scroll_target;
        let thumb = self.skin.list_scroll[usize::from(self.scroll_grab.is_some())].clone();
        let scrollbar = canvas(
            |_, _, _| (),
            move |rail, _, window, _| {
                let fraction = thumb_requested.unwrap_or_else(|| scroll_fraction(&thumb_scroll));
                let bounds = Bounds::new(
                    rail.origin + point(px(0.0), px(scroll_thumb_offset(rail_h, fraction))),
                    size(px(8.0), px(SCROLL_THUMB)),
                );
                let _ = window.paint_image(rail, bounds, Corners::default(), thumb, 0, false);
            },
        )
        .absolute()
        .left(px(list_w - 15.0))
        .top(px(SCROLL_Y))
        .w(px(8.0))
        .h(px(rail_h));
        let frame = div()
            .id("playlist-frame")
            .track_focus(&self.playlist_focus)
            .on_key_down(cx.listener(|view, event, _, cx| view.playlist_key(event, cx)))
            .capture_any_mouse_down(cx.listener(|view, event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left && !view.menu.open {
                    view.playlist_focus.focus(window, cx);
                }
            }))
            .relative()
            .w(px(list_w))
            .h(px(list_h))
            .bg(rgb(palette.background))
            .children(list_tiles(dim).into_iter().map(|(tile, x, y)| {
                let (_, _, w, h) = tile.source(active);
                place(
                    self.skin.playlist.art(tile, active),
                    x as f32,
                    y as f32,
                    w as f32,
                    h as f32,
                )
            }))
            .child(
                div()
                    .absolute()
                    .left(px(13.0))
                    .top(px(23.0))
                    .w(px(list_w - 33.0))
                    .h(px(dim.visible_rows() as f32 * 13.0))
                    .font_family(self.skin.playlist_font.clone())
                    .text_size(px(9.0))
                    .line_height(px(13.0))
                    .overflow_hidden()
                    .bg(rgb(palette.background))
                    .child(playlist),
            )
            .child(scrollbar)
            .when(detached == Some(Pane::Playlist), |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(list_w - 20.))
                        .h(px(18.))
                        .on_mouse_down(MouseButton::Left, |_, window, _| {
                            window.start_window_move()
                        }),
                )
            })
            .child(
                action_slot("playlist-scroll", list_w - 17.0, SCROLL_Y, 12.0, rail_h)
                    .role(Role::ScrollBar)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseDownEvent, window, cx| {
                            let local_y =
                                event.position.y.as_f32() - view.playlist_origin(window) - SCROLL_Y;
                            let start = scroll_thumb_offset(
                                view.list_size.body() as f32,
                                scroll_fraction(&view.scroll),
                            );
                            if local_y >= start && local_y < start + SCROLL_THUMB {
                                view.scroll_grab = Some(local_y - start);
                                cx.notify();
                            } else {
                                view.scroll_grab = Some(SCROLL_THUMB / 2.0);
                                view.scroll_playlist_to(event.position.y.as_f32(), window, cx);
                            }
                        }),
                    ),
            )
            .child(
                skin_button("playlist-close", (list_w - 11.0, 3.0, 9.0, 9.0), None, None).on_click(
                    cx.listener(|view, _, window, cx| {
                        view.toggle_panel(Pane::Playlist, window, cx);
                    }),
                ),
            )
            .child(
                div()
                    .absolute()
                    .left(px(list_w - 146.0))
                    .top(px(list_h - 28.0))
                    .child(bitmap_label(
                        &self.skin.marquee,
                        &if self.smoke {
                            "0:00/43:40".to_owned()
                        } else {
                            format!(
                                "{}/{}",
                                self.selected_track.map_or(0, |i| i + 1),
                                self.tracks.len()
                            )
                        },
                    )),
            )
            .when(!self.smoke, |d| {
                d.child(
                    skin_button(
                        "playlist-add-spotify",
                        (11., list_h - 28., 23., 18.),
                        None,
                        None,
                    )
                    .aria_label("Add from Spotify")
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.open_spotify(spotify_ui::Mode::Songs, window, cx);
                    })),
                )
                .child(
                    skin_button(
                        "playlist-remove-track",
                        (40., list_h - 28., 23., 18.),
                        None,
                        None,
                    )
                    .aria_label("Remove selection")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.remove_spotify_track(cx);
                    })),
                )
            })
            .child(
                skin_button(
                    "playlist-selection",
                    (67., list_h - 28., 23., 18.),
                    None,
                    None,
                )
                .aria_label("Playlist selection")
                .on_click(cx.listener(|view, _, window, cx| {
                    view.playlist_focus.focus(window, cx);
                    view.playlist_selection_open = !view.playlist_selection_open;
                    cx.notify();
                })),
            )
            .when(self.playlist_selection_open, |frame| {
                frame.child(
                    div()
                        .id("playlist-selection-menu")
                        .absolute()
                        .left(px(63.))
                        .top(px(list_h - 69.))
                        .w(px(113.))
                        .flex()
                        .flex_col()
                        .occlude()
                        .border_1()
                        .border_color(rgb(palette.normal))
                        .bg(rgb(palette.background))
                        .text_color(rgb(palette.normal))
                        .font_family(self.skin.playlist_font.clone())
                        .text_size(px(10.))
                        .children(
                            [("Select all", true), ("Select none", false)]
                                .into_iter()
                                .map(|(label, select)| {
                                    div()
                                        .id(label)
                                        .role(Role::Button)
                                        .aria_label(label)
                                        .px(px(5.))
                                        .h(px(18.))
                                        .flex()
                                        .items_center()
                                        .hover(|d| {
                                            d.bg(rgb(palette.selected))
                                                .text_color(rgb(palette.current))
                                        })
                                        .active(|d| {
                                            d.bg(rgb(palette.normal))
                                                .text_color(rgb(palette.background))
                                        })
                                        .cursor_pointer()
                                        .child(label)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            if select {
                                                view.select_all_playlist(cx);
                                            } else {
                                                view.clear_playlist_selection(cx);
                                            }
                                        }))
                                }),
                        ),
                )
            })
            .child(self.grip(
                "playlist-left-edge",
                Gripper::Left,
                (0.0, 20.0, 5.0, list_h - 32.0),
                cx,
            ))
            .child(self.grip(
                "playlist-right-edge",
                Gripper::Right,
                (list_w - 4.0, 20.0, 4.0, list_h - 32.0),
                cx,
            ))
            .child(self.grip(
                "playlist-bottom-edge",
                Gripper::Bottom,
                (12.0, list_h - 5.0, list_w - 24.0, 5.0),
                cx,
            ))
            .child(self.grip(
                "playlist-bottom-left",
                Gripper::BottomLeft,
                (0.0, list_h - 12.0, 12.0, 12.0),
                cx,
            ))
            .child(self.grip(
                "playlist-bottom-right",
                Gripper::BottomRight,
                (list_w - 12.0, list_h - 12.0, 12.0, 12.0),
                cx,
            ));
        let shell = div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if event.dragging() {
                    view.scroll_playlist_to(event.position.y.as_f32(), window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| view.end_scroll_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| view.end_scroll_drag(cx)),
            )
            .child(resize_events);
        if detached == Some(Pane::Playlist) {
            return shell.child(frame).into_any_element();
        }
        shell
            .capture_any_mouse_down(cx.listener(|view, event: &MouseDownEvent, _, cx| {
                let y = event.position.y.as_f32();
                let pane = if y < MAIN_H as f32 {
                    Pane::Main
                } else if view.eq_visible && y < view.playlist_y() {
                    Pane::Eq
                } else {
                    Pane::Playlist
                };
                if pane != view.focused_pane {
                    view.focused_pane = pane;
                    cx.notify();
                }
            }))
            .child(div().flex_none().ml(px(upper_offset)).child(front))
            .when(self.eq_visible && !self.eq_undocked, |d| {
                d.child(div().flex_none().ml(px(upper_offset)).child(self.eq_panel(
                    focused && self.focused_pane == Pane::Eq,
                    MAIN_H as f32,
                    cx,
                )))
            })
            .when(self.list_visible && !self.list_undocked, |d| {
                d.child(div().flex_none().child(frame))
            })
            .when(self.menu.open, |d| {
                d.child(
                    div()
                        .id("winamp-menu-layer")
                        .absolute()
                        .left_0()
                        .top_0()
                        .size_full()
                        .track_focus(&self.menu_focus)
                        .on_key_down(
                            cx.listener(|view, event, window, cx| view.menu_key(event, window, cx)),
                        )
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .size_full()
                                .occlude()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.set_menu(false, window, cx);
                                    }),
                                ),
                        )
                        .child(self.menu_panel(MenuPage::Main, upper_offset + MENU_X, MENU_Y, cx))
                        .when_some(self.menu.submenu, |d, page| {
                            d.child(self.menu_panel(
                                page,
                                upper_offset + MENU_X + MENU_W - 2.0,
                                submenu_position(page),
                                cx,
                            ))
                        }),
                )
            })
            .into_any_element()
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let boot = Instant::now();
    let mut skin_path: Option<PathBuf> = None;
    let mut check = false;
    let mut smoke = false;
    let mut museum_check = false;
    let mut tray_check = false;
    for argument in std::env::args_os().skip(1) {
        match argument.to_str() {
            Some("--skin-check") => check = true,
            Some("--museum-check") => museum_check = true,
            Some("--smoke") => smoke = true,
            Some("--tray-check") if cfg!(target_os = "macos") => {
                smoke = true;
                tray_check = true;
            }
            _ if skin_path.is_none() => skin_path = Some(argument.into()),
            _ => {
                return Err(io::Error::other(
                    "Usage: winampfy-gpui [--skin-check|--smoke] [skin.wsz]",
                )
                .into());
            }
        }
    }

    let base = base_skin_path();
    if museum_check {
        museum::smoke(base.as_deref()).map_err(io::Error::other)?;
        return Ok(());
    }
    let skin = if let Some(path) = skin_path.as_deref() {
        load_skin(path, base.as_deref())?
    } else if !check && let Some(preferred) = museum::preferred_skin(base.as_deref()) {
        preferred
    } else {
        let classic = base.as_deref().ok_or_else(|| {
            io::Error::other("No default skin found (set WINAMPFY_SKIN_BASE or open a local .wsz)")
        })?;
        load_skin(classic, None)?
    };
    if check {
        println!(
            "skin={} main=275x116 eq=275x116 playlist=275x116 font={} rows={ROWS} fallback={:?}",
            skin.name, skin.playlist_font, skin.fallback_parts
        );
        return Ok(());
    }

    if smoke {
        println!("gpui_startup_skin={}", skin.name);
    }
    let prefs = if smoke {
        PlayerPreferences::default()
    } else {
        PlayerPreferences::load()
    };
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            if !smoke || tray_check {
                tray::install();
            }
            let bounds = Bounds::centered(None, prefs.size(), cx);
            cx.open_window(
                WindowOptions {
                    titlebar: None,
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_decorations: Some(WindowDecorations::Client),
                    app_owns_titlebar_drag: true,
                    is_resizable: false,
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title(tray::MAIN_WINDOW_TITLE);
                    cx.new(|cx: &mut Context<Player>| {
                        cx.observe_window_bounds(window, |player, window, cx| {
                            if let Some(session) =
                                player.milkdrop.as_ref().filter(|s| s.is_running())
                            {
                                if !window.is_fullscreen() {
                                    session.move_player(milkdrop::player_origin(
                                        window,
                                        cx,
                                        player.main_inset(),
                                    ));
                                }
                            }
                        })
                        .detach();
                        cx.observe_window_visibility(window, |player, _, window, cx| {
                            player.update_mini_visualizer(window, cx);
                            cx.notify();
                        })
                        .detach();
                        cx.observe_window_activation(window, |player, window, _| {
                            if window.is_window_active()
                                && let Some(session) =
                                    player.milkdrop.as_ref().filter(|s| s.is_running())
                            {
                                session.set_player_minimized(false);
                            }
                        })
                        .detach();
                        cx.on_app_quit(|player, _| {
                            player.save_preferences();
                            async {}
                        })
                        .detach();
                        Player {
                            deck: Deck::default(),
                            spotify: {
                                let engine = Arc::new(spotify_engine::PlayerState::new());
                                engine.set_queue_mode(prefs.shuffle, prefs.repeat);
                                let _ = spotify_engine::player_set_volume(
                                    (prefs.volume * 100.0).round() as u8,
                                    &engine,
                                );
                                engine
                            },
                            spotify_status: spotify_engine::PlayerStatus::default(),
                            spotify_polling: false,
                            spotify_connecting: false,
                            spotify_message: None,
                            tracks: if smoke {
                                vec![]
                            } else {
                                spotify_ui::load_queue()
                            },
                            selected_track: None,
                            playlist_all_selected: false,
                            playlist_selection_open: false,
                            playlist_focus: cx.focus_handle(),
                            pending_track_scroll: None,
                            spotify_library: None,
                            spotify_library_opening: false,
                            spotify_connection: None,
                            spotify_connection_opening: false,
                            about_window: None,
                            about_opening: false,
                            milkdrop: None,
                            skin,
                            boot,
                            first_render: false,
                            mini_mode: prefs.mini_mode,
                            mini_display: mini_spectrum::Display::default(),
                            mini_task: None,
                            smoke,
                            ticking: false,
                            eq_visible: prefs.eq_visible,
                            eq_window: None,
                            list_window: None,
                            eq_undocked: false,
                            list_undocked: false,
                            panel_opening: false,
                            list_visible: prefs.list_visible,
                            eq_on: prefs.eq_on,
                            eq_auto: prefs.eq_auto,
                            shuffle: prefs.shuffle,
                            repeat: prefs.repeat,
                            volume: prefs.volume,
                            balance: prefs.balance,
                            bands: prefs.bands,
                            scroll: UniformListScrollHandle::new(),
                            scroll_grab: None,
                            mouse_scroll_target: None,
                            skin_base: base,
                            skin_error: false,
                            focused_pane: Pane::Main,
                            list_size: prefs.list_size(),
                            upper_x: prefs.upper_x,
                            resize_gesture: None,
                            menu: CornerMenu::default(),
                            menu_focus: cx.focus_handle(),
                            museum: None,
                            museum_opening: false,
                        }
                    })
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
            #[cfg(target_os = "macos")]
            if tray_check {
                tray::smoke(cx);
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn write_test_skin(
        path: &Path,
        sprites: &[(&str, u32, u32, u32)],
        files: &[(&str, &[u8])],
    ) {
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for &(name, w, h, color) in sprites {
            let mut bytes = Cursor::new(Vec::new());
            RgbaImage::from_pixel(w, h, rgba(color))
                .write_to(&mut bytes, ImageFormat::Bmp)
                .unwrap();
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes.get_ref()).unwrap();
        }
        for &(name, bytes) in files {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    pub(super) fn write_test_base(base: &Path) {
        write_test_skin(
            base,
            &[
                ("MAIN.BMP", 275, 116, 0x102030),
                ("CBUTTONS.BMP", 136, 18, 0x112233),
                ("TITLEBAR.BMP", 302, 14, 0x112233),
                ("TEXT.BMP", 135, 18, 0x112233),
                ("PLEDIT.BMP", 276, 110, 0x112233),
                ("NUMBERS.BMP", 90, 13, 0x112233),
                ("POSBAR.BMP", 277, 10, 0x112233),
                ("VOLUME.BMP", 68, 433, 0x112233),
                ("SHUFREP.BMP", 75, 85, 0x112233),
                ("PLAYPAUS.BMP", 27, 9, 0x112233),
                ("EQMAIN.BMP", 275, 148, 0x112233),
                ("EQMAIN2.BMP", 275, 314, 0x123456),
            ],
            &[("PLEDIT.TXT", b"Normal=#0a0b0c\nNormalBG=#213243")],
        );
    }

    #[test]
    fn classic_control_uses_pressed_row_or_synthesizes_feedback() {
        let mut sheet = RgbaImage::from_pixel(24, 36, Rgba([210, 180, 160, 255]));
        sheet.put_pixel(0, 18, Rgba([1, 2, 3, 255]));
        let [up, down] = control_art(&sheet, 0, 23, 18).unwrap();
        assert_eq!(&up.as_bytes(0).unwrap()[..4], &[160, 180, 210, 255]);
        assert_eq!(&down.as_bytes(0).unwrap()[..4], &[3, 2, 1, 255]);
        let mini = subimage(&sheet, 0, 0, 24, 18).unwrap();
        let [up, down] = control_art(&mini, 0, 23, 18).unwrap();
        assert_ne!(up.as_bytes(0), down.as_bytes(0));
    }

    #[test]
    fn playlist_select_all_accepts_command_or_control_without_other_modifiers() {
        assert!(is_playlist_select_all(
            "a",
            gpui::Modifiers {
                platform: true,
                ..Default::default()
            }
        ));
        assert!(is_playlist_select_all(
            "A",
            gpui::Modifiers {
                control: true,
                ..Default::default()
            }
        ));
        assert!(!is_playlist_select_all("a", gpui::Modifiers::default()));
        assert!(!is_playlist_select_all(
            "a",
            gpui::Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            }
        ));
    }

    #[test]
    fn sparse_classic_skin_uses_base_without_losing_its_own_art_or_style() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.wsz");
        let theme = dir.path().join("theme.wsz");
        write_test_base(&base);
        write_test_skin(
            &theme,
            &[
                ("assets/mAiN.BmP", 275, 116, 0xabcdef),
                ("assets/titleBAR.bmp", 302, 14, 0x004488),
            ],
            &[
                ("assets/CBUTTONS.BMP", b"not a bitmap"),
                ("assets/Pledit.Txt", b"Font=MS Sans Serif\nNormalBG=#994422"),
            ],
        );
        let skin = load_skin(&theme, Some(&base)).unwrap();
        assert_eq!(
            &skin.panel.as_bytes(0).unwrap()[..4],
            &[0xef, 0xcd, 0xab, 255]
        );
        assert_eq!(
            &skin.title_inactive.as_bytes(0).unwrap()[..4],
            &[0x88, 0x44, 0, 255]
        );
        assert_eq!(
            (skin.colors.normal, skin.colors.background),
            (0x0a0b0c, 0x994422)
        );
        assert_eq!(skin.playlist_font, "Arial");
        assert_eq!(skin.eq_line_color, 0x123456);
        assert_eq!(
            (skin.digits.len(), skin.volume.len(), skin.balance.len()),
            (10, 28, 28)
        );
        assert!(skin.fallback_parts.contains(&"cbuttons.bmp"));
        assert!(skin.fallback_parts.contains(&"eqmain.bmp"));
        assert!(!skin.fallback_parts.contains(&"titlebar.bmp"));
        assert!(
            load_skin(&theme, None)
                .err()
                .unwrap()
                .to_string()
                .contains("cbuttons.bmp")
        );
    }

    #[test]
    fn unrelated_and_undersized_archives_do_not_become_classic_skins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.wsz");
        write_test_skin(
            &path,
            &[("main.bmp", 274, 116, 0)],
            &[("skin.xml", b"modern")],
        );
        assert!(
            load_skin(&path, None)
                .err()
                .unwrap()
                .to_string()
                .contains("MAIN.BMP")
        );
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(load_skin(&path, None).is_err());
    }

    #[test]
    fn playlist_resize_clamps_left_and_right_without_changing_row_count() {
        let drag = ResizeGesture {
            edge: Gripper::Left,
            x: 100.0,
            y: 100.0,
            start: ListSize { cols: 2, rows: 1 },
            upper_x: 50,
        };
        let (left, inset) = resized_list(drag, 1000.0, 1000.0);
        assert_eq!((left.width(), left.height(), inset), (275, 145, 0));
        let (right, inset) = resized_list(
            ResizeGesture {
                edge: Gripper::Right,
                ..drag
            },
            151.0,
            700.0,
        );
        assert_eq!((right.width(), right.height(), inset), (375, 145, 50));
        assert_eq!(scroll_pointer_fraction(58.0, -40.0, 4.0), 0.0);
        assert_eq!(scroll_pointer_fraction(58.0, 400.0, 4.0), 1.0);
    }

    #[test]
    fn persisted_layout_clamps_invalid_settings() {
        let prefs = PlayerPreferences {
            list_cols: 500,
            list_rows: 500,
            upper_x: 9000,
            volume: 2.0,
            balance: -2.0,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(
            (prefs.list_cols, prefs.list_rows, prefs.upper_x),
            (32, 22, 800)
        );
        assert_eq!((prefs.volume, prefs.balance), (1.0, -1.0));
        let decoded: PlayerPreferences = serde_json::from_str("{}").unwrap();
        assert!(decoded.eq_visible && decoded.list_visible);
    }

    #[test]
    fn now_playing_row_prefers_the_actual_queue_slot_for_duplicate_tracks() {
        let tracks = ["a", "b", "a"].map(|id| spotify_ui::Track {
            uri: format!("spotify:track:{id}"),
            title: id.into(),
            artist: String::new(),
            album: String::new(),
            duration_ms: 3000,
        });
        assert_eq!(
            playback_queue_row(&tracks, "spotify:track:a", Some(2)),
            Some(2)
        );
        assert_eq!(
            playback_queue_row(&tracks, "spotify:track:a", Some(1)),
            Some(0)
        );
        assert_eq!(
            playback_queue_row(&tracks, "spotify:track:other", Some(9)),
            None
        );
    }

    #[test]
    fn selection_and_transport_never_leave_queue() {
        let mut deck = Deck::default();
        deck.toggle(Transport::Previous);
        assert_eq!(deck.track, 0);
        deck.select(ROWS + 20);
        deck.toggle(Transport::Next);
        assert_eq!(deck.track, ROWS - 1);
        deck.toggle(Transport::Play);
        assert!(deck.playing);
        deck.toggle(Transport::Pause);
        assert!(!deck.playing);
        deck.toggle(Transport::Play);
        deck.toggle(Transport::Stop);
        assert_eq!(deck.clock(), "00:00");
        assert!(!deck.playing);
    }

    #[test]
    fn playlist_frame_leaves_the_right_content_bounds() {
        let sheet = RgbaImage::from_pixel(280, 186, Rgba([12, 24, 36, 255]));
        let frame = assemble_playlist(&sheet, 0x123456, true).unwrap();
        assert_eq!(frame.dimensions(), (275, 116));
        assert_eq!(*frame.get_pixel(12, 20), rgba(0x123456));
        assert_eq!(*frame.get_pixel(0, 20), Rgba([12, 24, 36, 255]));
        assert_eq!(*frame.get_pixel(274, 115), Rgba([12, 24, 36, 255]));
    }

    #[test]
    fn volume_fallback_uses_both_rail_endcaps() {
        let source = RgbaImage::from_fn(68, 28, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        let fallback = balance_frame(&source, 1, false).unwrap();
        assert_eq!(fallback.dimensions(), (38, 13));
        assert_eq!(
            [fallback.get_pixel(0, 0)[0], fallback.get_pixel(37, 0)[0]],
            [0, 67]
        );
        assert_eq!(fallback.get_pixel(37, 0)[1], 15);
        let own = balance_frame(&source, 0, true).unwrap();
        assert_eq!([own.get_pixel(0, 0)[0], own.get_pixel(37, 0)[0]], [9, 46]);
    }

    #[test]
    fn scroll_thumb_drag_retains_grab_offset_and_reaches_both_ends() {
        assert_eq!(scroll_thumb_offset(58.0, 0.0), 0.0);
        assert_eq!(scroll_thumb_offset(58.0, 1.0), 40.0);
        assert_eq!(scroll_pointer_fraction(58.0, 4.0, 4.0), 0.0);
        assert_eq!(scroll_pointer_fraction(58.0, 24.0, 4.0), 0.5);
        assert_eq!(scroll_pointer_fraction(58.0, 44.0, 4.0), 1.0);
    }

    #[test]
    fn playlist_growth_tiles_and_anchors_both_corners() {
        let initial = ResizeGesture {
            edge: Gripper::BottomRight,
            x: 300.0,
            y: 400.0,
            start: ListSize::default(),
            upper_x: 0,
        };
        let (r, inset) = resized_list(initial, 349.0, 459.0);
        assert_eq!((r.width(), r.height(), inset), (325, 174, 0));
        let (l, inset) = resized_list(
            ResizeGesture {
                edge: Gripper::BottomLeft,
                ..initial
            },
            251.0,
            459.0,
        );
        assert_eq!((l.width(), l.height(), inset), (325, 174, 50));
        assert!(list_tiles(r).contains(&(ListTile::BottomRight, 175, 136)));
        assert!(list_tiles(r).contains(&(ListTile::BottomFill, 150, 136)));
        assert_eq!(r.visible_rows(), 8);
        let (v, _) = resized_list(
            ResizeGesture {
                edge: Gripper::Bottom,
                ..initial
            },
            500.0,
            429.0,
        );
        assert_eq!((v.width(), v.height()), (275, 145));
    }

    #[test]
    fn corner_menu_skips_dividers_and_leaves_space_for_submenus() {
        assert_eq!(menu_step(MenuPage::Main, Some(0), true), 2);
        assert_eq!(menu_step(MenuPage::Main, Some(0), false), 9);
        assert_eq!(menu_step(MenuPage::Playback, Some(2), true), 4);
        assert_eq!(menu_host_height(116.0, false), 116.0);
        assert!(
            menu_host_height(116.0, true)
                >= submenu_position(MenuPage::Playback) + 5.0 * MENU_ROW + MENU_GAP + 2.0
        );
        assert_eq!(menu_host_height(348.0, true), 348.0);
    }

    #[test]
    fn playlist_colors_accept_classic_ini_casing() {
        let palette = playlist_colors(
            b"[Text]\r\nNormal=#000000\r\nCurrent=#0000FF\nNormalBG=#C0C0C0\nSelectedBG=broken",
        );
        assert_eq!(palette.normal, 0);
        assert_eq!(palette.current, 255);
        assert_eq!(palette.background, 0xc0c0c0);
        assert_eq!(palette.selected, PlaylistColors::default().selected);
    }
}
