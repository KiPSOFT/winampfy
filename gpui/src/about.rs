//! The original Winampfy About and Quick Start layout, rendered by GPUI.
use std::sync::{Arc, OnceLock};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Div, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, RenderImage, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Task, Window, WindowBackgroundAppearance,
    WindowBounds, WindowDecorations, WindowHandle, WindowOptions, div, img, linear_color_stop,
    linear_gradient, px, rgb, size,
};

const SITE_TITLE: &str = "ABOUT WINAMPFY";
const GUIDE_TITLE: &str = "WINAMPFY QUICK START";
const CREDIT: &str = "by KiPSOFT aka Serkan KOCAMAN";
const PANEL: u32 = 0x25283b;
const RIM: u32 = 0x666b82;
const BODY: u32 = 0x08090c;
const ORANGE: u32 = 0xf19a17;
const GREEN: u32 = 0x00f000;
const YELLOW: u32 = 0xf1ed35;
const GUIDE: [(&str, &str, &[&str]); 3] = [
    (
        "CONNECT SPOTIFY",
        "Press Play or open the + button in the Playlist Editor. Choose Connect Spotify and complete sign-in in your browser.",
        &["PLAY / +", "CONNECT SPOTIFY"],
    ),
    (
        "ADD SONGS",
        "In the Playlist Editor press +. Search by song or artist, or paste a Spotify track link. Choose + Add next to the song.",
        &["+", "SEARCH / URL", "+ ADD"],
    ),
    (
        "LOAD A PLAYLIST",
        "In the add window choose My playlists, or paste a Spotify playlist link. Open a playlist and choose Add playlist to keep your current queue.",
        &["MY PLAYLISTS", "OPEN", "ADD PLAYLIST"],
    ),
];

pub(crate) struct Dialog {
    parent: AnyWindowHandle,
    focus: FocusHandle,
    font: SharedString,
    step: Option<usize>,
}

fn logo() -> Option<Arc<RenderImage>> {
    static LOGO: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
    LOGO.get_or_init(|| {
        let image = crate::bitmap(include_bytes!("../assets/winampfy-mark.png").to_vec()).ok()?;
        Some(crate::sprite(image::imageops::resize(
            &image,
            144,
            144,
            image::imageops::FilterType::Lanczos3,
        )))
    })
    .clone()
}

impl Dialog {
    pub fn show(&mut self, font: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.font = font;
        self.change_step(None, window, cx);
        window.activate_window();
        self.focus.focus(window, cx);
    }
    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .parent
            .update(cx, |_, owner, _| owner.activate_window());
        window.dismiss_reusable();
    }
    fn change_step(&mut self, step: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let resize = self.step.is_some() != step.is_some();
        self.step = step;
        if resize {
            let (w, h) = if step.is_some() {
                (440., 270.)
            } else {
                (360., 184.)
            };
            window.resize_keep_edge(size(px(w), px(h)), false);
        }
        cx.notify();
    }
    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step {
            Some(n) if n + 1 < GUIDE.len() => self.change_step(Some(n + 1), window, cx),
            _ => self.close(window, cx),
        }
    }
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(n) = self.step.and_then(|n| n.checked_sub(1)) {
            self.change_step(Some(n), window, cx);
        }
    }
}

pub(crate) fn open(
    parent: AnyWindowHandle,
    font: SharedString,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Dialog>>> {
    let bounds = Bounds::centered(None, size(px(360.), px(184.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            app_owns_titlebar_drag: true,
            window_background: WindowBackgroundAppearance::Transparent,
            is_resizable: false,
            ..Default::default()
        },
        move |window, cx| {
            window.on_window_should_close(cx, move |window, cx| {
                let _ = parent.update(cx, |_, owner, _| owner.activate_window());
                window.dismiss_reusable();
                false
            });
            let dialog = cx.new(|cx| Dialog {
                parent,
                focus: cx.focus_handle(),
                font,
                step: None,
            });
            dialog.update(cx, |view, cx| view.focus.focus(window, cx));
            dialog
        },
    )
}

fn rule() -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(8.))
        .flex()
        .flex_col()
        .children(
            [
                0x0a0b11, 0x8a8051, 0x3e4254, 0x141621, 0x141621, 0x0a0b11, 0x8a8051, 0x3e4254,
            ]
            .map(|color| div().w_full().h(px(1.)).bg(rgb(color))),
        )
}

fn bevel(id: &'static str, label: &'static str, width: f32, enabled: bool) -> Stateful<Div> {
    let button = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(18.))
        .border_1()
        .border_color(rgb(0x111219))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgb(0x50546a), 0.),
            linear_color_stop(rgb(0x303347), 1.),
        ))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(0xe0e1e5))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w_full()
                .h(px(1.))
                .bg(rgb(0x858a9e)),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(px(1.))
                .bg(rgb(0x858a9e)),
        )
        .child(label);
    if enabled {
        button.cursor_pointer().hover(|d| d.bg(rgb(0x545a73)))
    } else {
        button.opacity(0.50)
    }
}

fn body_panel() -> Div {
    div()
        .flex_1()
        .min_h_0()
        .mx(px(6.))
        .my(px(6.))
        .border_1()
        .border_color(rgb(0x555a70))
        .bg(rgb(BODY))
}

impl Render for Dialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let quick_start = self.step;
        let caption = if quick_start.is_some() {
            GUIDE_TITLE
        } else {
            SITE_TITLE
        };
        let header = div()
            .flex_none()
            .h(px(18.))
            .flex()
            .items_center()
            .gap(px(5.))
            .pl(px(5.))
            .pr(px(3.))
            .border_b_1()
            .border_color(rgb(0x090a10))
            .text_color(rgb(0xbec1ca))
            .child(rule())
            .child(caption)
            .child(rule())
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(
                div()
                    .id("about-close")
                    .role(Role::Button)
                    .aria_label("Close")
                    .w(px(11.))
                    .h(px(11.))
                    .bg(rgb(0x777d94))
                    .text_color(rgb(0x111219))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| view.close(window, cx)))
                    .child("×"),
            );
        let root = div()
            .id("about-winampfy")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .border_1()
            .border_color(rgb(RIM))
            .bg(rgb(PANEL))
            .text_color(rgb(0xc5c8d1))
            .font_family("Arial")
            .text_size(px(9.))
            .overflow_hidden()
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => view.close(window, cx),
                    "enter" => view.next(window, cx),
                    "left" => view.back(window, cx),
                    "right" if view.step.is_some_and(|n| n + 1 < GUIDE.len()) => {
                        view.next(window, cx)
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(header);
        let bottom = div()
            .h(px(26.))
            .flex_none()
            .px(px(7.))
            .gap(px(6.))
            .border_t_1()
            .border_color(rgb(0x11131b))
            .flex()
            .items_center()
            .justify_between()
            .text_color(rgb(0x969aac));
        if let Some(n) = quick_start {
            let (title, text, path) = GUIDE[n];
            let content = body_panel()
                .px(px(20.))
                .py(px(17.))
                .flex()
                .flex_col()
                .gap(px(11.))
                .child(
                    div()
                        .text_color(rgb(YELLOW))
                        .text_size(px(9.))
                        .child(format!("STEP {} / {}", n + 1, GUIDE.len())),
                )
                .child(
                    div()
                        .font_family(self.font.clone())
                        .text_color(rgb(GREEN))
                        .text_size(px(16.))
                        .child(title),
                )
                .child(div().text_size(px(11.)).line_height(px(15.)).child(text))
                .child(div().flex().items_center().gap(px(7.)).children(
                    path.iter().enumerate().flat_map(|(i, entry)| {
                        let arrow = (i > 0).then(|| div().text_color(rgb(YELLOW)).child("→"));
                        arrow.into_iter().chain(std::iter::once(
                            div()
                                .border_1()
                                .border_color(rgb(RIM))
                                .bg(rgb(0x303347))
                                .p(px(5.))
                                .child(*entry),
                        ))
                    }),
                ));
            root.child(content)
                .child(
                    div()
                        .h(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.))
                        .children((0..GUIDE.len()).map(|i| {
                            div().w(px(13.)).h(px(4.)).bg(rgb(if i == n {
                                0x00d800
                            } else {
                                0x090a0e
                            }))
                        })),
                )
                .child(
                    bottom
                        .child(
                            bevel("guide-back", "BACK", 68., n > 0)
                                .on_click(cx.listener(|view, _, window, cx| view.back(window, cx))),
                        )
                        .child("AVAILABLE AGAIN FROM ABOUT")
                        .child(
                            bevel(
                                "guide-next",
                                if n + 1 == GUIDE.len() {
                                    "LET’S PLAY"
                                } else {
                                    "NEXT"
                                },
                                68.,
                                true,
                            )
                            .on_click(cx.listener(|view, _, window, cx| view.next(window, cx))),
                        ),
                )
                .into_any_element()
        } else {
            root.child(
                body_panel()
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(82.))
                            .flex_none()
                            .when_some(logo(), |d, art| d.child(img(art).w(px(72.)).h(px(72.)))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .font_family(self.font.clone())
                            .child(
                                div()
                                    .text_color(rgb(ORANGE))
                                    .text_size(px(16.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("WINAMPFY"),
                            )
                            .child(
                                div()
                                    .mt(px(3.))
                                    .text_color(rgb(GREEN))
                                    .text_size(px(10.))
                                    .child(concat!("VERSION ", env!("CARGO_PKG_VERSION"))),
                            )
                            .child(
                                div()
                                    .mt(px(10.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .text_color(rgb(0x969aac))
                                    .child("OLD-SCHOOL WINAMP LOOK.")
                                    .child("SPOTIFY UNDER THE HOOD."),
                            )
                            .child(div().mt(px(8.)).text_color(rgb(ORANGE)).child(CREDIT)),
                    ),
            )
            .child(
                bottom.child("POWERED BY GPUI + LIBRESPOT").child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(bevel("about-help", "HOW TO USE", 76., true).on_click(
                            cx.listener(|view, _, window, cx| {
                                view.change_step(Some(0), window, cx)
                            }),
                        ))
                        .child(
                            bevel("about-ok", "OK", 62., true).on_click(
                                cx.listener(|view, _, window, cx| view.close(window, cx)),
                            ),
                        ),
                ),
            )
            .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_about_logo_decodes_and_quick_start_has_three_steps() {
        assert!(super::logo().is_some());
        assert_eq!(super::GUIDE.len(), 3);
    }
}
