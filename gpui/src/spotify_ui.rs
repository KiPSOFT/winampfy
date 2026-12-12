use gpui::prelude::FluentBuilder;

use crate::{Player, spotify_engine as engine};
pub use engine::SpotifySearchTrack as Track;
use gpui::*;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
pub fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("winampfy-spotify")
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

const MAX_TRACKS: usize = 10_000;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
fn queue_path() -> Option<PathBuf> {
    Some(
        dirs::data_local_dir()?
            .join("Winampfy GPUI Lab")
            .join("playlist.json"),
    )
}
pub fn load_queue() -> Vec<Track> {
    let Some(path) = queue_path() else {
        return vec![];
    };
    let Ok(file) = std::fs::File::open(path) else {
        return vec![];
    };
    if file.metadata().map_or(true, |m| m.len() > MAX_BYTES) {
        return vec![];
    }
    use std::io::Read;
    serde_json::from_reader::<_, Vec<Track>>(file.take(MAX_BYTES))
        .unwrap_or_default()
        .into_iter()
        .take(MAX_TRACKS)
        .filter(|track| track.uri.starts_with("spotify:track:"))
        .collect()
}
pub fn save_queue(queue: &[Track]) -> Result<(), String> {
    use std::io::Write;
    let path = queue_path().ok_or("No local data folder")?;
    let dir = path.parent().ok_or("No playlist folder")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let data = serde_json::to_vec(queue).map_err(|e| e.to_string())?;
    if data.len() as u64 > MAX_BYTES {
        return Err("Local queue is too large".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    file.write_all(&data).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
pub fn duration(ms: u32) -> String {
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Songs,
    Playlists,
}

#[derive(Clone)]
enum Row {
    Track(Track),
    List(engine::SpotifyPlaylistSummary),
}

#[derive(Clone, PartialEq, Eq)]
enum Request {
    Songs(String),
    Lists(String),
    Track(String),
    Playlist { uri: String, name: String },
}
impl Request {
    fn search(mode: Mode, text: &str) -> Result<Option<Self>, &'static str> {
        let text = text.trim();
        if text.is_empty() {
            return Ok((mode == Mode::Playlists).then(|| Self::Lists(String::new())));
        }
        if let Ok(uri) = engine::normalise_spotify_uri(text) {
            if uri.starts_with("spotify:track:") {
                return Ok(Some(Self::Track(uri)));
            }
            if uri.starts_with("spotify:playlist:") || uri.ends_with(":collection") {
                return Ok(Some(Self::Playlist {
                    uri,
                    name: "Spotify playlist".into(),
                }));
            }
            return Err("Paste a Spotify track or playlist link.");
        }
        Ok(Some(match mode {
            Mode::Songs => Self::Songs(text.into()),
            Mode::Playlists => Self::Lists(text.into()),
        }))
    }
}

#[derive(Default)]
struct Query {
    value: String,
    anchor: usize,
    cursor: usize,
}
impl Query {
    fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.value.len();
    }
    fn selection(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
    fn previous(&self) -> usize {
        self.value[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }
    fn next(&self) -> usize {
        self.cursor
            + self.value[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }
    fn move_to(&mut self, index: usize, extend: bool) {
        self.cursor = index;
        if !extend {
            self.anchor = index;
        }
    }
    fn replace(&mut self, text: &str) {
        let selected = self.selection();
        let remaining = 512usize.saturating_sub(
            self.value.chars().count() - self.value[selected.clone()].chars().count(),
        );
        let text: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(remaining)
            .collect();
        self.value.replace_range(selected.clone(), &text);
        self.move_to(selected.start + text.len(), false);
    }
    fn erase(&mut self, backward: bool) {
        if self.selection().is_empty() {
            self.anchor = if backward {
                self.previous()
            } else {
                self.next()
            };
        }
        self.replace("");
    }
}

use crate::{ListTile, PlaylistColors, place};
use std::collections::HashSet;

const PICKER_W: u32 = 525;
const PICKER_H: u32 = 378;
const TITLE_H: u32 = 20;
const CONNECT_W: u32 = 375;
const CONNECT_H: u32 = 166;

#[derive(Clone)]
struct Theme {
    font: String,
    colors: PlaylistColors,
    frame: Vec<std::sync::Arc<RenderImage>>,
    heading: u32,
    surface: u32,
    edge_light: u32,
    edge_dark: u32,
}
fn blend(a: u32, b: u32, weight: u32) -> u32 {
    [16, 8, 0].into_iter().fold(0u32, |rgb, shift| {
        rgb | (((((a >> shift) & 255) * (100 - weight) + ((b >> shift) & 255) * weight) / 100)
            << shift)
    })
}
fn luminance(color: u32) -> u32 {
    299 * (color >> 16 & 255) + 587 * (color >> 8 & 255) + 114 * (color & 255)
}
fn contrast(bg: u32, preferred: u32) -> u32 {
    if luminance(bg).abs_diff(luminance(preferred)) >= 82_000 {
        preferred
    } else if luminance(bg) > 119_000 {
        0x101010
    } else {
        0xf3f3f3
    }
}
impl Theme {
    fn read(skin: &crate::Skin, active: bool) -> Self {
        let tiles = [
            ListTile::TopLeft,
            ListTile::TopFill,
            ListTile::TopRight,
            ListTile::Left,
            ListTile::Right,
            ListTile::BottomFill,
        ];
        let frame: Vec<_> = tiles
            .iter()
            .map(|tile| skin.playlist.art(*tile, active).clone())
            .collect();
        let bar = frame[1]
            .as_bytes(0)
            .and_then(|data| data.get(4 * (10 * 25 + 12)..4 * (10 * 25 + 12) + 4))
            .map_or(skin.colors.background, |bgra| {
                u32::from(bgra[2]) << 16 | u32::from(bgra[1]) << 8 | u32::from(bgra[0])
            });
        let surface = blend(skin.colors.background, bar, 32);
        Self {
            font: skin.playlist_font.clone(),
            colors: skin.colors,
            frame,
            heading: contrast(bar, 0xffffff),
            surface,
            edge_light: blend(surface, 0xffffff, 38),
            edge_dark: blend(surface, 0x000000, 52),
        }
    }
    fn ink(&self) -> u32 {
        contrast(self.colors.background, self.colors.normal)
    }
    fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        enabled: bool,
        emphasized: bool,
    ) -> Stateful<Div> {
        let label: SharedString = label.into();
        let bg = if emphasized {
            self.colors.selected
        } else {
            self.surface
        };
        let fg = contrast(
            bg,
            if emphasized {
                self.colors.current
            } else {
                self.colors.normal
            },
        );
        let button = div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .flex_none()
            .h(px(24.))
            .relative()
            .px(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(rgb(self.edge_dark))
            .bg(rgb(bg))
            .text_color(rgb(fg))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w_full()
                    .h(px(1.))
                    .bg(rgb(self.edge_light)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(px(1.))
                    .bg(rgb(self.edge_light)),
            )
            .child(label);
        if enabled {
            button
                .cursor_pointer()
                .hover(|d| d.bg(rgb(blend(bg, fg, 13))))
                .active(|d| {
                    d.bg(rgb(blend(bg, 0x000000, 26)))
                        .border_color(rgb(self.edge_light))
                        .pt(px(1.))
                        .pl(px(9.))
                })
        } else {
            button.opacity(0.5)
        }
    }
    fn chrome(&self, width: u32, height: u32) -> Div {
        let mut top = div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(TITLE_H as f32));
        top = top
            .child(place(&self.frame[0], 0., 0., 25., 20.))
            .child(place(&self.frame[2], (width - 25) as f32, 0., 25., 20.));
        for x in (25..width - 25).step_by(25) {
            top = top.child(place(&self.frame[1], x as f32, 0., 25., 20.));
        }
        let mut rim = div()
            .absolute()
            .left_0()
            .top(px(TITLE_H as f32))
            .w_full()
            .h(px((height - TITLE_H) as f32))
            .overflow_hidden();
        for y in (0..height - TITLE_H).step_by(29) {
            rim = rim
                .child(place(&self.frame[3], 0., y as f32, 12., 29.))
                .child(place(
                    &self.frame[4],
                    (width - 20) as f32,
                    y as f32,
                    20.,
                    29.,
                ));
        }
        let mut bottom = div()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .h(px(5.))
            .overflow_hidden();
        for x in (0..width).step_by(25) {
            bottom = bottom.child(place(&self.frame[5], x as f32, -30., 25., 38.));
        }
        div()
            .absolute()
            .left_0()
            .top_0()
            .size_full()
            .child(top)
            .child(rim)
            .child(bottom)
    }
}

pub struct Library {
    player: WeakEntity<Player>,
    parent: AnyWindowHandle,
    engine: Arc<engine::PlayerState>,
    focus: FocusHandle,
    mode: Mode,
    query: Query,
    rows: Vec<Row>,
    playlist: Option<String>,
    scroll: UniformListScrollHandle,
    busy: bool,
    generation: u64,
    debounce: Option<Task<()>>,
    request: Option<Request>,
    abort: Option<tokio::task::AbortHandle>,
    message: Option<String>,
    connected: bool,
}

impl Library {
    fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce.take();
        if let Some(task) = self.abort.take() {
            task.abort();
        }
        self.request = None;
        self.busy = false;
    }

    fn update_connection(&mut self, cx: &mut Context<Self>) {
        let ready = self.engine.is_connected();
        if ready != self.connected {
            self.connected = ready;
            self.cancel();
            self.message = None;
            self.rows.clear();
            if ready {
                self.search(cx);
            }
            cx.notify();
        }
    }

    pub fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != mode || self.playlist.is_some() {
            self.cancel();
            self.mode = mode;
            self.rows.clear();
            self.playlist = None;
            self.query = Query::default();
            self.message = None;
            if mode == Mode::Playlists && self.connected {
                self.search(cx);
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if !self.engine.is_connected() {
            self.message = Some("Connect Spotify to search or open a playlist.".into());
            cx.notify();
            return;
        }
        match Request::search(self.mode, &self.query.value) {
            Ok(Some(request)) => self.fetch(request, cx),
            Ok(None) => {
                self.cancel();
                self.rows.clear();
                self.message = None;
                cx.notify();
            }
            Err(message) => {
                self.cancel();
                self.rows.clear();
                self.message = Some(message.into());
                cx.notify();
            }
        }
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.cancel();
        self.playlist = None;
        self.rows.clear();
        self.message = None;
        if self.connected {
            let generation = self.generation;
            self.debounce = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(350))
                    .await;
                let _ = weak.update(cx, |view, cx| {
                    if view.generation == generation {
                        // Do not cancel the task currently running this callback.
                        if let Some(task) = view.debounce.take() {
                            task.detach();
                        }
                        view.search(cx);
                    }
                });
            }));
        }
        cx.notify();
    }

    fn fetch(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.busy && self.request.as_ref() == Some(&request) {
            return;
        }
        self.cancel();
        let Ok(runtime) = runtime() else {
            self.message = Some("Audio runtime unavailable".into());
            cx.notify();
            return;
        };
        let engine = self.engine.clone();
        let generation = self.generation;
        self.playlist = match &request {
            Request::Playlist { name, .. } => Some(name.clone()),
            _ => None,
        };
        self.message = Some(
            if self.playlist.is_some() {
                "Loading tracks…"
            } else {
                "Searching Spotify…"
            }
            .into(),
        );
        self.rows.clear();
        self.scroll = UniformListScrollHandle::new();
        self.busy = true;
        self.request = Some(request.clone());
        let progress = Arc::new(std::sync::Mutex::new(None));
        let job_progress = progress.clone();
        let import = self.playlist.is_some();
        let job = runtime.spawn(async move {
            match request {
                Request::Songs(query) => engine::spotify_search(query, Some(30), &engine)
                    .await
                    .map(|tracks| tracks.into_iter().map(Row::Track).collect::<Vec<_>>()),
                Request::Lists(query) => engine::spotify_playlists(Some(query), Some(100), &engine)
                    .await
                    .map(|lists| lists.into_iter().map(Row::List).collect()),
                Request::Track(uri) => engine::spotify_track(&uri, &engine)
                    .await
                    .map(|track| vec![Row::Track(track)]),
                Request::Playlist { uri, .. } => engine::spotify_playlist_tracks(
                    uri,
                    |p| {
                        if let Ok(mut status) = job_progress.lock() {
                            *status = Some(format!(
                                "Loading playlist: {}/{}",
                                p.total.saturating_sub(p.remaining),
                                p.total
                            ));
                        }
                    },
                    &engine,
                )
                .await
                .map(|tracks| tracks.into_iter().map(Row::Track).collect()),
            }
        });
        self.abort = Some(job.abort_handle());
        if import {
            cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    let active = weak
                        .update(cx, |view, cx| {
                            if view.generation != generation || !view.busy {
                                return false;
                            }
                            if let Some(message) =
                                progress.lock().ok().and_then(|message| message.clone())
                            {
                                view.message = Some(message);
                                cx.notify();
                            }
                            true
                        })
                        .unwrap_or(false);
                    if !active {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let result = job.await.map_err(|e| e.to_string()).and_then(|x| x);
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.busy = false;
                view.abort = None;
                view.request = None;
                view.message = match result {
                    Ok(rows) => {
                        view.rows = rows;
                        None
                    }
                    Err(message) => Some(message),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        let _ = self
            .parent
            .update(cx, |_, owner, _| owner.activate_window());
        window.dismiss_reusable();
    }

    fn add(&mut self, tracks: Vec<Track>, replace: bool, cx: &mut Context<Self>) {
        let n = self
            .player
            .update(cx, |player, cx| {
                let tracks = eligible_tracks(&player.tracks, tracks, replace);
                let n = tracks.len();
                if n > 0 {
                    player.add_spotify_tracks(tracks, replace, cx);
                }
                n
            })
            .unwrap_or(0);
        self.message = Some(match n {
            0 => "Already in the queue.".into(),
            1 => "Added 1 track to the queue.".into(),
            _ => format!("Added {n} tracks to the queue."),
        });
        cx.notify();
    }

    fn playlist_tracks(&self) -> Vec<Track> {
        self.rows
            .iter()
            .filter_map(|row| match row {
                Row::Track(track) => Some(track.clone()),
                Row::List(_) => None,
            })
            .collect()
    }

    fn replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tracks = self.playlist_tracks();
        if tracks.is_empty() {
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "Replace the current queue?",
            Some("Only the Winampfy queue changes. Your Spotify playlists are not edited."),
            &["Cancel", "Replace"],
            cx,
        );
        cx.spawn(async move |weak, cx| {
            if answer.await.ok() == Some(1) {
                let _ = weak.update(cx, |view, cx| view.add(tracks, true, cx));
            }
        })
        .detach();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.cancel();
        self.playlist = None;
        self.rows.clear();
        self.message = None;
        if self.mode == Mode::Playlists && self.connected {
            self.search(cx);
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let edit = if key.modifiers.secondary(cx) {
            match key.key.as_str() {
                "a" => {
                    self.query.select_all();
                    false
                }
                "c" => {
                    let text = &self.query.value[self.query.selection()];
                    if !text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
                    }
                    false
                }
                "x" => {
                    let text = &self.query.value[self.query.selection()];
                    if text.is_empty() {
                        false
                    } else {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
                        self.query.replace("");
                        true
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.query.replace(&text);
                        true
                    } else {
                        false
                    }
                }
                _ => return,
            }
        } else {
            let extend = key.modifiers.shift;
            match key.key.as_str() {
                "escape" => {
                    self.close(window, cx);
                    false
                }
                "enter" => {
                    self.search(cx);
                    false
                }
                "left" => {
                    self.query.move_to(self.query.previous(), extend);
                    false
                }
                "right" => {
                    self.query.move_to(self.query.next(), extend);
                    false
                }
                "home" => {
                    self.query.move_to(0, extend);
                    false
                }
                "end" => {
                    self.query.move_to(self.query.value.len(), extend);
                    false
                }
                "backspace" | "delete" => {
                    self.query.erase(key.key == "backspace");
                    true
                }
                "space" => {
                    self.query.replace(" ");
                    true
                }
                _ => match key.key_char.as_deref() {
                    Some(text) => {
                        self.query.replace(text);
                        true
                    }
                    None => return,
                },
            }
        };
        if edit {
            self.edited(cx);
        }
        cx.notify();
        cx.stop_propagation();
    }
}

fn eligible_tracks(current: &[Track], incoming: Vec<Track>, replace: bool) -> Vec<Track> {
    let mut seen: HashSet<String> = if replace {
        HashSet::new()
    } else {
        current.iter().map(|track| track.uri.clone()).collect()
    };
    let room = if replace {
        MAX_TRACKS
    } else {
        MAX_TRACKS.saturating_sub(current.len())
    };
    incoming
        .into_iter()
        .filter(|track| seen.insert(track.uri.clone()))
        .take(room)
        .collect()
}

// Connection is independent of the playlist editor. Opening it does not launch
// OAuth or start playback; either operation needs its own explicit user action.
pub(crate) struct Connection {
    player: WeakEntity<Player>,
    parent: AnyWindowHandle,
    focus: FocusHandle,
    next: Option<Mode>,
}

impl Connection {
    pub(crate) fn show(
        &mut self,
        parent: AnyWindowHandle,
        next: Option<Mode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.parent = parent;
        self.next = next;
        window.activate_window();
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.next = None;
        let _ = self
            .parent
            .update(cx, |_, parent, _| parent.activate_window());
        window.dismiss_reusable();
    }

    fn primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entity) = self.player.upgrade() else {
            return;
        };
        let player = entity.read(cx);
        if player.is_spotify_ready() {
            let next = self.next;
            let parent = self.parent;
            self.close(window, cx);
            if let Some(mode) = next {
                let _ = parent.update(cx, |_, owner, cx| {
                    entity.update(cx, |player, cx| player.open_spotify(mode, owner, cx));
                });
            }
        } else if !player.spotify_connecting {
            entity.update(cx, |player, cx| player.connect_spotify(cx));
        }
    }
}

pub(crate) fn open_connection(
    player: WeakEntity<Player>,
    parent: AnyWindowHandle,
    next: Option<Mode>,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Connection>>> {
    let bounds = Bounds::centered(None, size(px(CONNECT_W as f32), px(CONNECT_H as f32)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            app_owns_titlebar_drag: true,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.set_window_title("Spotify Connection");
            let source = player.upgrade();
            let dialog = cx.new(|cx| {
                if let Some(source) = source {
                    cx.observe(&source, |_: &mut Connection, _, cx| cx.notify())
                        .detach();
                }
                Connection {
                    player,
                    parent,
                    focus: cx.focus_handle(),
                    next,
                }
            });
            let weak = dialog.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let _ = weak.update(cx, |dialog, cx| dialog.close(window, cx));
                false
            });
            dialog.update(cx, |dialog, cx| dialog.focus.focus(window, cx));
            dialog
        },
    )
}

impl Render for Connection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(entity) = self.player.upgrade() else {
            return div().into_any_element();
        };
        let player = entity.read(cx);
        let ready = player.is_spotify_ready();
        let busy = !ready && player.spotify_connecting;
        let theme = Theme::read(&player.skin, window.is_window_active());
        let hint: SharedString = if ready {
            "You can now play songs or add them to your playlist.".into()
        } else if busy {
            "Finish signing in in your browser, then come back here.".into()
        } else if let Some(error) = player.spotify_message.clone() {
            error.into()
        } else {
            "Sign in to your Spotify Premium account in your browser.".into()
        };
        let button = if ready && self.next.is_some() {
            "Continue to playlist"
        } else if ready {
            "Done"
        } else if busy {
            "Connecting…"
        } else {
            "Connect Spotify"
        };
        div()
            .id("spotify-connection")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(rgb(theme.colors.background))
            .font_family(theme.font.clone())
            .text_color(rgb(theme.ink()))
            .text_size(px(13.))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => view.close(window, cx),
                    "enter" => view.primary(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(theme.chrome(CONNECT_W, CONNECT_H))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right(px(24.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(theme.heading))
                    .child("SPOTIFY CONNECTION")
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .child(
                div()
                    .id("spotify-connection-close")
                    .role(Role::Button)
                    .aria_label("Close")
                    .absolute()
                    .top(px(3.))
                    .right(px(2.))
                    .w(px(10.))
                    .h(px(11.))
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| view.close(window, cx))),
            )
            .child(
                div()
                    .absolute()
                    .top(px(31.))
                    .left(px(20.))
                    .right(px(24.))
                    .bottom(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(if ready {
                                "Spotify connected"
                            } else {
                                "Connect to Spotify"
                            }),
                    )
                    .child(div().flex_1().overflow_hidden().child(hint))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.))
                            .when(!ready, |d| {
                                d.child(theme.button("dismiss", "Close", true, false).on_click(
                                    cx.listener(|view, _, window, cx| view.close(window, cx)),
                                ))
                            })
                            .child(
                                theme
                                    .button("connect-continue", button, !busy, true)
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.primary(window, cx)),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

pub fn open(
    player: WeakEntity<Player>,
    parent: AnyWindowHandle,
    engine: Arc<engine::PlayerState>,
    mode: Mode,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Library>>> {
    let bounds = Bounds::centered(None, size(px(PICKER_W as f32), px(PICKER_H as f32)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            app_owns_titlebar_drag: true,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.set_window_title("Add to Playlist");
            window.on_window_should_close(cx, move |window, cx| {
                let _ = parent.update(cx, |_, owner, _| owner.activate_window());
                window.dismiss_reusable();
                false
            });
            let source = player.upgrade();
            let connected = engine.is_connected();
            let entity = cx.new(|cx| {
                if let Some(source) = source {
                    cx.observe(&source, |view: &mut Library, _, cx| {
                        view.update_connection(cx);
                        // Theme and queue are read from the player, not persisted separately.
                        cx.notify();
                    })
                    .detach();
                }
                Library {
                    player,
                    parent,
                    engine,
                    focus: cx.focus_handle(),
                    mode,
                    query: Query::default(),
                    rows: vec![],
                    playlist: None,
                    scroll: UniformListScrollHandle::new(),
                    busy: false,
                    generation: 0,
                    debounce: None,
                    request: None,
                    abort: None,
                    message: None,
                    connected,
                }
            });
            entity.update(cx, |view, cx| {
                view.focus.focus(window, cx);
                if view.mode == Mode::Playlists && connected {
                    view.search(cx);
                }
            });
            entity
        },
    )
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let player = self.player.upgrade();
        let Some(player) = player.as_ref().map(|entity| entity.read(cx)) else {
            return div().into_any_element();
        };
        let theme = Theme::read(&player.skin, window.is_window_active());
        let queued: Arc<HashSet<String>> =
            Arc::new(player.tracks.iter().map(|t| t.uri.clone()).collect());
        let connecting = player.spotify_connecting;
        let content_theme = theme.clone();
        let in_playlist = self.playlist.is_some();
        let can_add_playlist = in_playlist && !self.rows.is_empty() && !self.busy;
        let rows = uniform_list(
            "spotify-results",
            self.rows.len(),
            cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        let row = view.rows.get(index)?.clone();
                        let (label, secondary, right, action, already) = match &row {
                            Row::Track(track) => (
                                &track.title,
                                &track.artist,
                                duration(track.duration_ms),
                                if queued.contains(&track.uri) {
                                    "Added"
                                } else {
                                    "+ Add"
                                },
                                queued.contains(&track.uri),
                            ),
                            Row::List(list) => (
                                &list.name,
                                &list.owner,
                                if list.track_count == 0 {
                                    String::new()
                                } else {
                                    list.track_count.to_string()
                                },
                                "Open",
                                false,
                            ),
                        };
                        let label = label.clone();
                        let secondary = secondary.clone();
                        let row_label = format!("{action}: {label}");
                        Some(
                            div()
                                .id(index)
                                .h(px(35.))
                                .px(px(6.))
                                .gap(px(6.))
                                .flex()
                                .items_center()
                                .border_b_1()
                                .border_color(rgb(content_theme.surface))
                                .hover(|d| {
                                    d.bg(rgb(blend(
                                        content_theme.colors.background,
                                        content_theme.colors.selected,
                                        25,
                                    )))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .child(
                                            div()
                                                .h(px(15.))
                                                .text_size(px(12.))
                                                .truncate()
                                                .child(label),
                                        )
                                        .child(
                                            div()
                                                .h(px(14.))
                                                .text_size(px(10.))
                                                .opacity(0.76)
                                                .truncate()
                                                .child(secondary),
                                        ),
                                )
                                .child(
                                    div()
                                        .w(px(33.))
                                        .flex_none()
                                        .text_right()
                                        .text_size(px(10.))
                                        .child(right),
                                )
                                .child(
                                    content_theme
                                        .button(
                                            ("spotify-row-action", index),
                                            action,
                                            !already,
                                            !already,
                                        )
                                        .aria_label(row_label)
                                        .w(px(60.))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            if already || view.busy {
                                                return;
                                            }
                                            match row.clone() {
                                                Row::Track(track) => {
                                                    view.add(vec![track], false, cx)
                                                }
                                                Row::List(list) => view.fetch(
                                                    Request::Playlist {
                                                        uri: list.uri,
                                                        name: list.name,
                                                    },
                                                    cx,
                                                ),
                                            }
                                        })),
                                ),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();

        let selection = self.query.selection();
        let placeholder = if self.mode == Mode::Songs {
            "Song, artist or Spotify link"
        } else {
            "Filter your playlists or paste a Spotify link"
        };
        let input = div()
            .id("query")
            .aria_label(placeholder)
            .flex_1()
            .min_w_0()
            .h(px(24.))
            .px(px(6.))
            .flex()
            .items_center()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(theme.edge_light))
            .bg(rgb(theme.colors.background))
            .on_click(cx.listener(|view, _, window, cx| view.focus.focus(window, cx)));
        let input = if self.query.value.is_empty() {
            input.child(div().opacity(0.75).truncate().child(placeholder))
        } else {
            let first = self.query.value[..selection.start].to_owned();
            let middle = self.query.value[selection.clone()].to_owned();
            let last = self.query.value[selection.end..].to_owned();
            input.child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .overflow_hidden()
                    .child(div().truncate().child(first))
                    .when(selection.is_empty(), |d| {
                        d.child(div().flex_none().w(px(1.)).h(px(13.)).bg(rgb(theme.ink())))
                    })
                    .when(!selection.is_empty(), |d| {
                        d.child(
                            div()
                                .truncate()
                                .bg(rgb(theme.colors.selected))
                                .text_color(rgb(contrast(
                                    theme.colors.selected,
                                    theme.colors.current,
                                )))
                                .child(middle),
                        )
                    })
                    .child(div().truncate().child(last)),
            )
        };
        let signin = self
            .engine
            .snapshot()
            .filter(|state| !self.connected && (connecting || state.state == "error"))
            .map(|state| state.message)
            .unwrap_or_default();
        let footer = self.message.clone().unwrap_or_else(|| {
            if self.rows.is_empty() {
                if self.connected && !self.query.value.trim().is_empty() {
                    "No matches.".into()
                } else if self.mode == Mode::Playlists {
                    "Open a playlist to review and add its tracks.".into()
                } else {
                    "Search by title or artist, or paste a Spotify link.".into()
                }
            } else if in_playlist {
                format!("{} tracks", self.rows.len())
            } else {
                format!("{} results", self.rows.len())
            }
        });
        let body = div()
            .absolute()
            .top(px(25.))
            .bottom(px(9.))
            .left(px(13.))
            .right(px(21.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .gap(px(5.))
                    .items_center()
                    .child(
                        theme
                            .button("songs", "Songs", true, self.mode == Mode::Songs)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.set_mode(Mode::Songs, window, cx)
                            })),
                    )
                    .child(
                        theme
                            .button(
                                "playlists",
                                "My playlists",
                                true,
                                self.mode == Mode::Playlists,
                            )
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.set_mode(Mode::Playlists, window, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .when(!self.connected, |d| {
                        d.child(
                            theme
                                .button(
                                    "connect",
                                    if connecting {
                                        "Connecting…"
                                    } else {
                                        "Connect Spotify"
                                    },
                                    !connecting,
                                    true,
                                )
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let next = view.mode;
                                    let _ = view.parent.update(cx, |_, owner, cx| {
                                        let _ = view.player.update(cx, |player, cx| {
                                            player.open_spotify_connection(Some(next), owner, cx);
                                        });
                                    });
                                })),
                        )
                    })
                    .when(self.connected, |d| {
                        d.child(
                            div()
                                .text_size(px(10.))
                                .opacity(0.75)
                                .child("Spotify connected"),
                        )
                    }),
            )
            .child(
                div().flex().gap(px(5.)).items_center().child(input).child(
                    theme
                        .button("search", "Search", self.connected, false)
                        .on_click(cx.listener(|view, _, _, cx| view.search(cx))),
                ),
            )
            .when_some(self.playlist.clone(), |d, name| {
                d.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .items_center()
                        .child(
                            theme
                                .button("back-to-search", "‹ Back", true, false)
                                .on_click(cx.listener(|view, _, _, cx| view.back(cx))),
                        )
                        .child(div().flex_1().truncate().child(name)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(theme.edge_light))
                    .child(rows)
                    .when(!self.connected && self.rows.is_empty(), |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(10.))
                                .top(px(10.))
                                .text_size(px(11.))
                                .child(if signin.is_empty() {
                                    "Connect Spotify Premium to add songs and playlists.".into()
                                } else {
                                    signin
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(25.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.))
                            .truncate()
                            .child(footer),
                    )
                    .when(can_add_playlist, |d| {
                        d.child(
                            theme
                                .button("add-playlist", "Add playlist", true, true)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.add(view.playlist_tracks(), false, cx)
                                })),
                        )
                        .child(
                            theme
                                .button("replace", "Replace queue…", true, false)
                                .on_click(
                                    cx.listener(|view, _, window, cx| view.replace(window, cx)),
                                ),
                        )
                    }),
            );
        div()
            .id("spotify-library")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .font_family(theme.font.clone())
            .text_color(rgb(theme.ink()))
            .text_size(px(12.))
            .bg(rgb(theme.colors.background))
            .on_key_down(cx.listener(|view, event, window, cx| view.key(event, window, cx)))
            .child(theme.chrome(PICKER_W, PICKER_H))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px((PICKER_W - 25) as f32))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(theme.heading))
                    .child("ADD TO PLAYLIST")
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .child(
                div()
                    .id("spotify-close")
                    .role(Role::Button)
                    .aria_label("Close Add to Playlist")
                    .absolute()
                    .top(px(3.))
                    .right(px(2.))
                    .w(px(10.))
                    .h(px(11.))
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| view.close(window, cx))),
            )
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, Query, Request, Track, contrast, eligible_tracks};
    fn track(id: &str) -> Track {
        Track {
            uri: format!("spotify:track:{id}"),
            title: id.into(),
            artist: "".into(),
            album: "".into(),
            duration_ms: 2000,
        }
    }
    #[test]
    fn search_routes_playlist_links_and_account_playlists() {
        assert!(
            matches!(Request::search(Mode::Songs, "  Başka  "), Ok(Some(Request::Songs(q))) if q == "Başka")
        );
        assert!(
            matches!(Request::search(Mode::Songs, "https://open.spotify.com/playlist/xyz?si=23"),
            Ok(Some(Request::Playlist { uri, .. })) if uri == "spotify:playlist:xyz")
        );
        assert!(
            matches!(Request::search(Mode::Playlists, ""), Ok(Some(Request::Lists(q))) if q.is_empty())
        );
        assert!(Request::search(Mode::Songs, "spotify:album:abc").is_err());
    }
    #[test]
    fn editing_respects_utf8_and_selection() {
        let mut query = Query::default();
        query.replace("ışık🎵");
        query.erase(true);
        assert_eq!(query.value, "ışık");
        query.move_to(query.previous(), false);
        query.replace("İ");
        assert_eq!(query.value, "ışıİk");
        query.select_all();
        query.replace("Yeni");
        assert_eq!(query.value, "Yeni");
    }
    #[test]
    fn add_playlist_does_not_duplicate_existing_tracks() {
        let current = [track("a")];
        let incoming = vec![track("a"), track("b"), track("b")];
        assert_eq!(eligible_tracks(&current, incoming.clone(), false).len(), 1);
        assert_eq!(eligible_tracks(&current, incoming, true).len(), 2);
    }
    #[test]
    fn text_has_contrast_on_light_and_dark_skin_surfaces() {
        assert_eq!(contrast(0xeeeeee, 0xffffff), 0x101010);
        assert_eq!(contrast(0x151715, 0x000000), 0xf3f3f3);
        assert_eq!(contrast(0x000000, 0x00ff00), 0x00ff00);
    }
}
