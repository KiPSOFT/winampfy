use std::{f32::consts::TAU, sync::Arc};

use gpui::{
    Bounds, Context, IntoElement, ParentElement, RenderImage, StatefulInteractiveElement, Styled,
    canvas, fill, point, px, rgb, size,
};
use image::RgbaImage;

use crate::{Player, rgba, sprite};

pub(crate) const W: u32 = 76;
pub(crate) const H: u32 = 16;
const N: usize = 1024;
const BARS: usize = 19;
const SAMPLE_RATE: f32 = 44_100.0;
// Standard Classic VISCOLOR.TXT defaults (background, grid, bars, waveform, peaks).
const DEFAULT_COLORS: [u32; 24] = [
    0x000000, 0x182129, 0xef3110, 0xce2910, 0xd65a00, 0xd66600, 0xd67300, 0xc67b08, 0xdea518,
    0xd6b521, 0xbdde29, 0x94de21, 0x29ce10, 0x32be10, 0x39b510, 0x319c08, 0x299400, 0x188408,
    0xffffff, 0xd6d6de, 0xb5bdbd, 0xa0aaaf, 0x949cad, 0x969696,
];
const BAND_LIMITS: [f32; BARS + 1] = [
    40., 85., 130., 175., 225., 285., 355., 450., 560., 710., 900., 1130., 1430., 1800., 2270.,
    2860., 3600., 4700., 6300., 16000.,
];

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Mode {
    #[default]
    Spectrum,
    Waveform,
    Off,
}
impl Mode {
    pub fn next(self) -> Self {
        match self {
            Self::Spectrum => Self::Waveform,
            Self::Waveform => Self::Off,
            Self::Off => Self::Spectrum,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Spectrum => "Spectrum analyzer",
            Self::Waveform => "Oscilloscope",
            Self::Off => "Visualizer off",
        }
    }
}

fn palette_over(data: Option<&[u8]>, mut palette: [u32; 24]) -> [u32; 24] {
    if let Some(data) = data {
        for (i, line) in String::from_utf8_lossy(data)
            .lines()
            .map(|s| {
                s.split("//")
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches('\u{feff}')
                    .trim()
            })
            .filter(|line| !line.is_empty() && !line.starts_with(';') && !line.starts_with('#'))
            .take(24)
            .enumerate()
        {
            let mut channels = line.split(',').map(|v| v.trim().parse::<u8>());
            if let (Some(Ok(r)), Some(Ok(g)), Some(Ok(b))) =
                (channels.next(), channels.next(), channels.next())
            {
                palette[i] = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            }
        }
    }
    palette
}

pub(crate) struct Theme {
    palette: [u32; 24],
    grid: Arc<RenderImage>,
}
impl Theme {
    pub fn from_skin(base: Option<&[u8]>, own: Option<&[u8]>) -> Self {
        let palette = palette_over(own, palette_over(base, DEFAULT_COLORS));
        let grid = RgbaImage::from_fn(W, H, |x, y| {
            if x % 2 == 0 && y % 2 == 0 {
                rgba(palette[1])
            } else {
                rgba(palette[0])
            }
        });
        Self {
            palette,
            grid: sprite(grid),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Display {
    bars: [f32; BARS],
    peaks: [f32; BARS],
    wave: [u8; W as usize],
    signal: bool,
}
impl Default for Display {
    fn default() -> Self {
        Self {
            bars: [0.; BARS],
            peaks: [0.; BARS],
            wave: [H as u8 / 2; W as usize],
            signal: false,
        }
    }
}

struct Transform {
    bins: [(f32, f32); N],
    window: [f32; N],
    twiddles: [(f32, f32); N / 2],
}
impl Transform {
    fn new() -> Self {
        Self {
            bins: [(0., 0.); N],
            window: std::array::from_fn(|i| 0.5 - 0.5 * (TAU * i as f32 / (N - 1) as f32).cos()),
            twiddles: std::array::from_fn(|i| (-TAU * i as f32 / N as f32).sin_cos()),
        }
    }

    fn bands(&mut self, pcm: &[f32]) -> [f32; BARS] {
        let tail = &pcm[pcm.len().saturating_sub(N)..];
        let zeros = N - tail.len();
        for i in 0..N {
            let value = i.checked_sub(zeros).map_or(0., |n| finite(tail[n]));
            let reverse = i.reverse_bits() >> (usize::BITS - N.trailing_zeros());
            self.bins[reverse] = (value * self.window[i], 0.);
        }
        let mut span = 2;
        while span <= N {
            let half = span / 2;
            for base in (0..N).step_by(span) {
                for j in 0..half {
                    let (sin, cos) = self.twiddles[j * (N / span)];
                    let (x, y) = self.bins[base + j + half];
                    let (r, i) = (x * cos - y * sin, x * sin + y * cos);
                    let (x, y) = self.bins[base + j];
                    self.bins[base + j] = (x + r, y + i);
                    self.bins[base + j + half] = (x - r, y - i);
                }
            }
            span *= 2;
        }
        let bin = |f: f32| {
            (f * N as f32 / SAMPLE_RATE)
                .round()
                .clamp(1., (N / 2) as f32) as usize
        };
        std::array::from_fn(|band| {
            let lo = bin(BAND_LIMITS[band]);
            let hi = bin(BAND_LIMITS[band + 1]).max(lo + 1).min(N / 2);
            let magnitude = self.bins[lo..hi]
                .iter()
                .fold(0f32, |m, (r, i)| m.max(r * r + i * i))
                .sqrt()
                * 4.
                / N as f32;
            let db = 20. * magnitude.max(1.0e-6).log10();
            ((db + 65.) / 64.).clamp(0., 1.) * H as f32
        })
    }
}

fn finite(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1., 1.)
    } else {
        0.
    }
}

pub(crate) struct Analyzer {
    fft: Transform,
    pub display: Display,
    last_frame: std::time::Instant,
}
impl Analyzer {
    pub fn new() -> Self {
        Self {
            fft: Transform::new(),
            display: Display::default(),
            last_frame: std::time::Instant::now(),
        }
    }
    pub fn push(&mut self, pcm: &[f32], mode: Mode) {
        self.last_frame = std::time::Instant::now();
        self.display.signal = !pcm.is_empty();
        match mode {
            Mode::Spectrum => {
                let bands = self.fft.bands(pcm);
                for (i, height) in bands.into_iter().enumerate() {
                    self.display.bars[i] = height.max(self.display.bars[i] - 1.0);
                    self.display.peaks[i] =
                        (self.display.peaks[i] - 0.45).max(self.display.bars[i]);
                }
            }
            Mode::Waveform if !pcm.is_empty() => {
                let tail = &pcm[pcm.len().saturating_sub(512)..];
                self.display.wave = std::array::from_fn(|i| {
                    let sample = finite(tail[i * tail.len() / W as usize]);
                    ((1. - sample) * 0.5 * (H - 1) as f32).round() as u8
                });
            }
            _ => {}
        }
    }
    pub fn expire(&mut self) {
        if self.last_frame.elapsed() > std::time::Duration::from_millis(160) {
            self.display = Display::default();
        }
    }
}

pub(crate) fn panel(
    theme: &Theme,
    display: Display,
    mode: Mode,
    playing: bool,
    cx: &Context<Player>,
) -> impl IntoElement {
    let palette = theme.palette;
    let draw = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut quad = |x: u32, y: u32, w: u32, h: u32, color: u32| {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(x as f32), px(y as f32)),
                        size(px(w as f32), px(h as f32)),
                    ),
                    rgb(color),
                ));
            };
            if !display.signal {
                return;
            }
            match mode {
                Mode::Spectrum => {
                    for x in 0..BARS {
                        let height = display.bars[x].round() as u32;
                        for level in 0..height {
                            let y = H - 1 - level;
                            quad(x as u32 * 4, y, 3, 1, palette[2 + y as usize]);
                        }
                        let peak = display.peaks[x].round() as u32;
                        if peak > 0 {
                            quad(x as u32 * 4, H - peak, 3, 1, palette[23]);
                        }
                    }
                }
                Mode::Waveform => {
                    for (x, y) in display.wave.into_iter().enumerate() {
                        let y = u32::from(y);
                        let previous = if x == 0 {
                            y
                        } else {
                            u32::from(display.wave[x - 1])
                        };
                        let depth = (y as i32 - H as i32 / 2).unsigned_abs().min(4) as usize;
                        quad(
                            x as u32,
                            y.min(previous),
                            1,
                            y.abs_diff(previous) + 1,
                            palette[18 + depth],
                        );
                    }
                }
                Mode::Off => {}
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let mut slot = crate::action_slot("mini-visualizer", 24., 43., W as f32, H as f32)
        .aria_label(format!("{}; click to change visualizer mode", mode.label()))
        .on_click(cx.listener(|view, _, window, cx| {
            view.mini_mode = view.mini_mode.next();
            view.mini_display = Display::default();
            view.update_mini_visualizer(window, cx);
            cx.notify();
        }));
    if mode != Mode::Off && playing {
        slot = slot
            .child(crate::place(&theme.grid, 0., 0., W as f32, H as f32))
            .child(draw);
    }
    slot
}

pub(crate) fn test_signal(time: f32) -> [f32; N] {
    std::array::from_fn(|i| {
        let t = i as f32 / SAMPLE_RATE;
        let notes = [
            (95., 0.34),
            (329., 0.18),
            (691., 0.09),
            (1451., 0.08),
            (3021., 0.04),
            (6671., 0.025),
        ];
        notes
            .into_iter()
            .map(|(f, a)| {
                a * (0.55 + 0.4 * (time * 7. + f * 0.028).sin()) * (TAU * (t + time) * f).sin()
            })
            .sum()
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Analyzer, BARS, DEFAULT_COLORS, Mode, N, SAMPLE_RATE, TAU, Transform, palette_over,
    };
    #[test]
    fn fft_places_bass_and_treble_in_different_bands() {
        let mut fft = Transform::new();
        let max_band = |bands: [f32; BARS]| {
            bands
                .into_iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap()
                .0
        };
        let tone = |freq: f32| {
            std::array::from_fn::<_, N, _>(|i| 0.55 * (TAU * freq * i as f32 / SAMPLE_RATE).sin())
        };
        assert!(max_band(fft.bands(&tone(108.))) < 4);
        assert!(max_band(fft.bands(&tone(5100.))) > 14);
        assert_eq!(fft.bands(&[0.; N]), [0.; BARS]);
        assert_eq!(fft.bands(&[f32::NAN; N]), [0.; BARS]);
    }
    #[test]
    fn skin_colors_override_defaults_and_invalid_rows_keep_their_slot() {
        let base = palette_over(
            Some(b"\xef\xbb\xbf0,0,1, // background\n1,2,3\n"),
            DEFAULT_COLORS,
        );
        let active = palette_over(Some(b"40,50,60\ninvalid\n9,8,7"), base);
        assert_eq!(
            &active[..4],
            &[0x28323c, 0x010203, 0x090807, DEFAULT_COLORS[3]]
        );
    }
    #[test]
    fn mode_cycles_and_waveform_responds_to_signal() {
        assert!(
            Mode::Spectrum.next() == Mode::Waveform
                && Mode::Waveform.next() == Mode::Off
                && Mode::Off.next() == Mode::Spectrum
        );
        let mut analyzer = Analyzer::new();
        analyzer.push(&[1.; N], Mode::Waveform);
        assert!(analyzer.display.signal);
        assert!(analyzer.display.wave.iter().all(|y| *y == 0));
    }
}
