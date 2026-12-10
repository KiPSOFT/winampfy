use gpui::prelude::FluentBuilder;
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, RenderImage, Role,
    StatefulInteractiveElement, Styled, TitlebarOptions, WeakEntity, Window, WindowBounds,
    WindowHandle, WindowOptions, div, img, px, rgb, size,
};
use image::{ImageReader, imageops::FilterType};
use md5::{Digest, Md5};
use reqwest::blocking::{Client, Response};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use super::{Player, Skin, load_skin, sprite};

const API: &str = "https://skins.webamp.org/graphql";
const ASSETS: &str = "https://r2.webampskins.org";
const PAGE: usize = 6;
const SEARCH_LIMIT: usize = 96;
const LIST_LIMIT: usize = 512 * 1024;
const IMAGE_LIMIT: usize = 2 * 1024 * 1024;
const ZIP_LIMIT: usize = 32 * 1024 * 1024;
const SEARCH: &str = r#"query SearchSkins($first:Int!,$offset:Int!,$query:String!){search_classic_skins(first:$first,offset:$offset,query:$query){md5 filename nsfw}}"#;
const BROWSE: &str = r#"query BrowseSkins($first:Int!,$offset:Int!){skins(first:$first,offset:$offset,sort:MUSEUM){count nodes{__typename ... on ClassicSkin {md5 filename nsfw}}}}"#;
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    id: String,
    name: String,
}
impl Entry {
    fn from_parts(id: &str, name: &str) -> Option<Self> {
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let name: String = name.chars().filter(|c| !c.is_control()).take(100).collect();
        let name = name.trim().to_owned();
        if name.is_empty() {
            return None;
        }
        Some(Self {
            id: id.to_ascii_lowercase(),
            name,
        })
    }
    fn label(&self) -> &str {
        if self.name.len() > 4
            && self
                .name
                .get(self.name.len() - 4..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".wsz"))
        {
            &self.name[..self.name.len() - 4]
        } else {
            &self.name
        }
    }
    fn archived(&self, root: &Path) -> PathBuf {
        root.join(format!("{}.wsz", self.id))
    }
    fn info(&self, root: &Path) -> PathBuf {
        root.join(format!("{}.json", self.id))
    }
}

struct Page {
    entries: Vec<Entry>,
    has_more: bool,
    total: Option<usize>,
}

fn client() -> Result<Client> {
    Client::builder()
        .user_agent("Winampfy-GPUI-Lab/0.1")
        .connect_timeout(Duration::from_secs(7))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())
}

fn bounded_response(response: Response, limit: usize) -> Result<Vec<u8>> {
    if !response.status().is_success() {
        return Err(format!("Museum HTTP {}", response.status().as_u16()));
    }
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err("Museum response is too large.".into());
    }
    let mut buffer = Vec::new();
    response
        .take(limit as u64 + 1)
        .read_to_end(&mut buffer)
        .map_err(|e| e.to_string())?;
    if buffer.len() > limit {
        return Err("Museum response is too large.".into());
    }
    Ok(buffer)
}

fn parse_page(data: &[u8], search: bool, offset: usize) -> Result<Page> {
    let graph: Value = serde_json::from_slice(data)
        .map_err(|_| "Invalid response from Skin Museum.".to_string())?;
    if graph
        .get("errors")
        .and_then(Value::as_array)
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err("Skin Museum could not process this request.".into());
    }
    let bucket = &graph["data"]["skins"];
    let (nodes, total) = if search {
        (graph["data"]["search_classic_skins"].as_array(), None)
    } else {
        (
            bucket["nodes"].as_array(),
            bucket["count"]
                .as_u64()
                .and_then(|x| usize::try_from(x).ok()),
        )
    };
    let nodes = nodes.ok_or_else(|| "Skin Museum returned no results field.".to_string())?;
    let has_more = nodes.len() > PAGE || total.is_some_and(|n| offset.saturating_add(PAGE) < n);
    let mut ids = HashSet::new();
    let entries = nodes
        .iter()
        .take(PAGE)
        .filter_map(|skin| {
            if (!search && skin["__typename"].as_str() != Some("ClassicSkin"))
                || skin["nsfw"].as_bool() != Some(false)
            {
                return None;
            }
            let entry = Entry::from_parts(skin["md5"].as_str()?, skin["filename"].as_str()?)?;
            ids.insert(entry.id.clone()).then_some(entry)
        })
        .collect();
    Ok(Page {
        entries,
        has_more,
        total,
    })
}

fn find(query: &str, offset: usize) -> Result<Page> {
    let agent = client()?;
    let validate = query.trim();
    let (document, variables) = if validate.is_empty() {
        (BROWSE, json!({"first":PAGE+1,"offset":offset}))
    } else {
        (
            SEARCH,
            json!({"first":PAGE+1,"offset":offset,"query":validate}),
        )
    };
    let response = agent
        .post(API)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .body(json!({"query":document,"variables":variables}).to_string())
        .send()
        .map_err(|e| e.to_string())?;
    parse_page(
        &bounded_response(response, LIST_LIMIT)?,
        !validate.is_empty(),
        offset,
    )
}

fn preview(agent: &Client, entry: &Entry) -> Result<Arc<RenderImage>> {
    let response = agent
        .get(format!("{ASSETS}/screenshots/{}.png", entry.id))
        .timeout(Duration::from_secs(7))
        .send()
        .map_err(|e| e.to_string())?;
    let bytes = bounded_response(response, IMAGE_LIMIT)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1280);
    limits.max_image_height = Some(1280);
    limits.max_alloc = Some(9 * 1024 * 1024);
    reader.limits(limits);
    let art = reader.decode().map_err(|e| e.to_string())?;
    let thumb = art.resize(180, 150, FilterType::Nearest).to_rgba8();
    Ok(sprite(thumb))
}

fn root_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("WINAMPFY_LAB_SKINS") {
        return Ok(path.into());
    }
    dirs::data_local_dir()
        .map(|path| path.join("Winampfy GPUI Lab").join("Skins"))
        .ok_or_else(|| "Cannot find a local skin folder.".to_string())
}

fn load_info(path: &Path) -> Option<Entry> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > 2048 {
        return None;
    }
    let value: Value = serde_json::from_reader(file.take(2048)).ok()?;
    let entry = Entry::from_parts(value["id"].as_str()?, value["name"].as_str()?)?;
    (path.file_stem()?.to_str()? == entry.id).then_some(entry)
}
fn library(root: &Path) -> Vec<Entry> {
    let Ok(entries) = fs::read_dir(root) else {
        return vec![];
    };
    let mut out: Vec<_> = entries
        .filter_map(|ent| ent.ok())
        .filter(|ent| ent.path().extension().is_some_and(|s| s == "json"))
        .take(2048)
        .filter_map(|ent| load_info(&ent.path()))
        .filter(|entry| entry.archived(root).is_file())
        .collect();
    out.sort_by_key(|entry| entry.name.to_lowercase());
    out
}

fn digest_hex(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|&b| {
            [
                HEX[(b >> 4) as usize] as char,
                HEX[(b & 0x0f) as usize] as char,
            ]
        })
        .collect()
}
fn read_verified(path: &Path, expected: &str) -> Option<()> {
    let file = fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    if length == 0 || length > ZIP_LIMIT as u64 {
        return None;
    }
    let mut limited = file.take(ZIP_LIMIT as u64);
    let mut digest = Md5::new();
    let mut buffer = [0u8; 32 * 1024];
    loop {
        let n = limited.read(&mut buffer).ok()?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    (digest_hex(&digest.finalize()) == expected).then_some(())
}

fn atomic_write(root: &Path, path: &Path, data: &[u8]) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
    temp.write_all(data).map_err(|e| e.to_string())?;
    temp.persist(path).map(|_| ()).map_err(|e| e.to_string())
}

fn install(entry: &Entry, base: Option<&Path>, offline: bool) -> Result<Skin> {
    install_at(&root_path()?, entry, base, offline)
}

fn install_at(root: &Path, entry: &Entry, base: Option<&Path>, offline: bool) -> Result<Skin> {
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let final_path = entry.archived(root);
    let mut skin = if read_verified(&final_path, &entry.id).is_some() {
        load_skin(&final_path, base).map_err(|e| e.to_string())?
    } else {
        if offline {
            return Err(
                "The saved copy is missing or damaged. Download it again from Museum.".into(),
            );
        }
        let response = client()?
            .get(format!("{ASSETS}/skins/{}.wsz", entry.id))
            .send()
            .map_err(|e| e.to_string())?;
        let data = bounded_response(response, ZIP_LIMIT)?;
        if digest_hex(&Md5::digest(&data)) != entry.id {
            return Err("Download did not match the Museum catalog.".into());
        }
        let mut temp = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
        temp.write_all(&data).map_err(|e| e.to_string())?;
        let parsed = load_skin(temp.path(), base)
            .map_err(|e| format!("Classic skin could not be rendered: {e}"))?;
        temp.persist(&final_path).map_err(|e| e.to_string())?;
        parsed
    };
    skin.name = entry.name.clone();
    atomic_write(
        root,
        &entry.info(root),
        json!({"id":entry.id,"name":entry.name})
            .to_string()
            .as_bytes(),
    )?;
    atomic_write(root, &root.join("active-skin"), entry.id.as_bytes())?;
    Ok(skin)
}
pub(crate) fn preferred_skin(base: Option<&Path>) -> Option<Skin> {
    preferred_skin_at(&root_path().ok()?, base)
}

fn preferred_skin_at(root: &Path, base: Option<&Path>) -> Option<Skin> {
    let mut id = String::new();
    fs::File::open(root.join("active-skin"))
        .ok()?
        .take(40)
        .read_to_string(&mut id)
        .ok()?;
    let entry = Entry::from_parts(id.trim(), "saved").and_then(|p| load_info(&p.info(root)))?;
    let path = entry.archived(root);
    read_verified(&path, &entry.id)?;
    let mut skin = load_skin(&path, base).ok()?;
    skin.name = entry.name;
    Some(skin)
}

pub(crate) fn clear_preference() -> Result<()> {
    clear_preference_at(&root_path()?)
}

fn clear_preference_at(root: &Path) -> Result<()> {
    let path = root.join("active-skin");
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[derive(Clone)]
struct Card {
    entry: Entry,
    preview: Option<Arc<RenderImage>>,
}

pub(crate) struct Explorer {
    player: WeakEntity<Player>,
    parent: AnyWindowHandle,
    base: Option<PathBuf>,
    focus: FocusHandle,
    query: String,
    committed: String,
    all_selected: bool,
    offline: bool,
    offset: usize,
    has_more: bool,
    cards: Vec<Card>,
    selected: Option<usize>,
    generation: u64,
    cancel: Arc<AtomicBool>,
    busy: bool,
    installing: bool,
    message: String,
    owned: HashSet<String>,
}
impl Drop for Explorer {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn open(
    player: WeakEntity<Player>,
    parent: AnyWindowHandle,
    base: Option<PathBuf>,
    cx: &mut App,
) -> gpui::Task<gpui::Result<WindowHandle<Explorer>>> {
    let bounds = Bounds::centered(None, size(px(610.0), px(486.0)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Winampfy Skin Museum".into()),
                ..Default::default()
            }),
            is_resizable: false,
            ..Default::default()
        },
        move |window, cx| {
            window.on_window_should_close(cx, move |window, cx| {
                let _ = parent.update(cx, |_, owner, _| owner.activate_window());
                window.dismiss_reusable();
                false
            });
            let view = cx.new(|cx| Explorer {
                player,
                parent,
                base,
                focus: cx.focus_handle(),
                query: String::new(),
                committed: String::new(),
                all_selected: false,
                offline: false,
                offset: 0,
                has_more: false,
                cards: vec![],
                selected: None,
                generation: 0,
                cancel: Arc::new(AtomicBool::new(false)),
                busy: false,
                installing: false,
                message: String::new(),
                owned: root_path()
                    .ok()
                    .map(|p| library(&p).into_iter().map(|e| e.id).collect())
                    .unwrap_or_default(),
            });
            view.update(cx, |view, cx| {
                view.focus.focus(window, cx);
                view.refresh(cx);
            });
            view
        },
    )
}
impl Explorer {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let query = self.committed.clone();
        let offset = self.offset;
        let offline = self.offline;
        self.busy = true;
        self.cards.clear();
        self.selected = None;
        self.has_more = false;
        self.message = if offline {
            "Reading downloaded skins…"
        } else {
            "Connecting to Skin Museum…"
        }
        .into();
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if offline {
                let items = library(&root_path()?);
                let needle = query.to_lowercase();
                let filtered = items
                    .into_iter()
                    .filter(|e| e.name.to_lowercase().contains(&needle))
                    .collect::<Vec<_>>();
                let total = filtered.len();
                Ok(Page {
                    entries: filtered.into_iter().skip(offset).take(PAGE).collect(),
                    has_more: offset + PAGE < total,
                    total: Some(total),
                })
            } else {
                find(&query, offset)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let items = match result {
                Ok(page) => {
                    let count = page.entries.len();
                    let _ = this.update(cx, |view, cx| {
                        if view.generation != generation {
                            return;
                        }
                        view.busy = false;
                        view.has_more = page.has_more;
                        view.cards = page
                            .entries
                            .iter()
                            .cloned()
                            .map(|entry| Card {
                                entry,
                                preview: None,
                            })
                            .collect();
                        view.selected = (!view.cards.is_empty()).then_some(0);
                        view.message = if count == 0 {
                            if offline {
                                "No downloaded skins match.".into()
                            } else if page.has_more {
                                "No safe classic skins on this page. Try Next.".into()
                            } else {
                                "No matching classic skins.".into()
                            }
                        } else if let Some(total) = page.total {
                            format!(
                                "{count} skins shown · page {} · {total} catalog entries",
                                offset / PAGE + 1
                            )
                        } else {
                            format!("{count} skins shown · page {}", offset / PAGE + 1)
                        };
                        cx.notify();
                    });
                    page.entries
                }
                Err(message) => {
                    let _ = this.update(cx, |view, cx| {
                        if view.generation == generation {
                            view.busy = false;
                            view.message = format!("{message} Try Search again.");
                            cx.notify();
                        }
                    });
                    return;
                }
            };
            // Installed mode never needs a network request. Museum thumbnails
            // arrive incrementally and never block the result list.
            if offline || items.is_empty() {
                return;
            }
            let client_task = cx.background_executor().spawn(async move { client() });
            let Ok(agent) = client_task.await else {
                return;
            };
            for entry in items {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let image_agent = agent.clone();
                let id = entry.id.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { preview(&image_agent, &entry) });
                let Ok(art) = task.await else {
                    continue;
                };
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let _ = this.update(cx, |view, cx| {
                    if view.generation != generation {
                        return;
                    }
                    if let Some(card) = view.cards.iter_mut().find(|card| card.entry.id == id) {
                        card.preview = Some(art);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.committed = self.query.trim().to_owned();
        self.offset = 0;
        self.all_selected = false;
        self.refresh(cx);
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.installing || self.busy {
            return;
        }
        let Some(entry) = self
            .selected
            .and_then(|idx| self.cards.get(idx))
            .map(|card| card.entry.clone())
        else {
            return;
        };
        let offline = self.offline;
        let base = self.base.clone();
        let worker_entry = entry.clone();
        self.installing = true;
        self.message = if self.owned.contains(&entry.id) {
            format!("Opening {}…", entry.label())
        } else {
            format!("Downloading {}…", entry.label())
        };
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { install(&worker_entry, base.as_deref(), offline) });
        let player = self.player.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                view.installing = false;
                view.message = match result {
                    Ok(skin) => {
                        view.owned.insert(entry.id);
                        let applied = player
                            .update(cx, |player, cx| {
                                player.skin = skin;
                                player.skin_error = false;
                                cx.notify();
                            })
                            .is_ok();
                        if applied {
                            format!("Applied: {}", entry.name)
                        } else {
                            format!("Saved: {}", entry.name)
                        }
                    }
                    Err(error) => error,
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn append(&mut self, text: &str) {
        if self.all_selected {
            self.query.clear();
            self.all_selected = false;
        }
        let left = SEARCH_LIMIT.saturating_sub(self.query.chars().count());
        self.query
            .extend(text.chars().filter(|c| !c.is_control()).take(left));
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.secondary(cx) {
            match key.key.as_str() {
                "a" => self.all_selected = true,
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.append(&text);
                    }
                }
                _ => return,
            }
        } else {
            match key.key.as_str() {
                "escape" => {
                    let _ = self
                        .parent
                        .update(cx, |_, owner, _| owner.activate_window());
                    window.dismiss_reusable();
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    self.search(cx);
                }
                "backspace" | "delete" => {
                    if self.all_selected {
                        self.query.clear();
                        self.all_selected = false;
                    } else {
                        self.query.pop();
                    }
                }
                "space" => self.append(" "),
                _ => {
                    if let Some(ch) = key.key_char.as_deref() {
                        self.append(ch);
                    } else {
                        return;
                    }
                }
            }
        }
        cx.notify();
        cx.stop_propagation();
    }
}

fn button(id: &'static str, label: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .px(px(12.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(rgb(0x515865))
        .bg(rgb(if enabled { 0x303744 } else { 0x242932 }))
        .text_color(rgb(if enabled { 0xe3e8ef } else { 0x79818d }))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|b| b.bg(rgb(0x414e60)))
        })
        .child(label.to_owned())
}
impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cards = self
            .cards
            .iter()
            .enumerate()
            .map(|(index, card)| {
                let selected = self.selected == Some(index);
                let installed = self.owned.contains(&card.entry.id);
                div()
                    .id(index)
                    .role(Role::Button)
                    .aria_label(card.entry.name.clone())
                    .w(px(182.0))
                    .h(px(142.0))
                    .p(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if selected { 0x79aafa } else { 0x3e4653 }))
                    .bg(rgb(if selected { 0x2c405b } else { 0x262d37 }))
                    .hover(|d| d.bg(rgb(0x344258)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.selected = Some(index);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .h(px(106.0))
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .bg(rgb(0x151b23))
                            .when_some(card.preview.as_ref(), |d, art| {
                                d.child(img(art.clone()).h(px(104.0)).w(px(128.0)))
                            })
                            .when(card.preview.is_none(), |d| {
                                d.child(div().text_color(rgb(0x909ead)).child(if installed {
                                    "Saved locally"
                                } else {
                                    "Classic .wsz"
                                }))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(card.entry.label().to_owned()),
                            )
                            .when(installed, |d| {
                                d.child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(rgb(0x97dcb6))
                                        .child("SAVED"),
                                )
                            }),
                    )
            })
            .collect::<Vec<_>>();
        let selected = self.selected.and_then(|idx| self.cards.get(idx));
        let enabled = selected.is_some() && !self.busy && !self.installing;
        let label = if self.installing {
            "Applying…"
        } else if self.offline || selected.is_some_and(|card| self.owned.contains(&card.entry.id)) {
            "Apply skin"
        } else {
            "Download & apply"
        };
        let root = div()
            .id("explorer")
            .size_full()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(16.0))
            .bg(rgb(0x1c222a))
            .text_color(rgb(0xe3e8ef))
            .text_size(px(12.0))
            .on_key_down(cx.listener(|view, event, window, cx| view.key(event, window, cx)))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        button("museum-tab", "Skin Museum", true).on_click(cx.listener(
                            |view, _, _, cx| {
                                if view.offline {
                                    view.offline = false;
                                    view.search(cx);
                                }
                            },
                        )),
                    )
                    .child(
                        button("installed-tab", "Downloaded", true).on_click(cx.listener(
                            |view, _, _, cx| {
                                if !view.offline {
                                    view.offline = true;
                                    view.query.clear();
                                    view.search(cx);
                                }
                            },
                        )),
                    )
                    .child(div().flex_1().text_right().text_color(rgb(0x9ba9bb)).child(
                        if self.offline {
                            "LOCAL LIBRARY"
                        } else {
                            "CLASSIC WINAMP SKINS"
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("skin-search-field")
                            .role(Role::TextInput)
                            .aria_label("Search classic skins")
                            .flex_1()
                            .h(px(28.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .border_1()
                            .border_color(rgb(0x53647e))
                            .bg(rgb(if self.all_selected {
                                0x284779
                            } else {
                                0x151b23
                            }))
                            .on_click(
                                cx.listener(|view, _, window, cx| view.focus.focus(window, cx)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .when(self.query.is_empty(), |d| d.text_color(rgb(0xa6b5c8)))
                                    .child(if self.query.is_empty() {
                                        "Search classic skins…".to_owned()
                                    } else {
                                        self.query.clone()
                                    }),
                            ),
                    )
                    .child(
                        button("search", "Search", true)
                            .on_click(cx.listener(|view, _, _, cx| view.search(cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .gap(px(8.0))
                    .children(cards),
            )
            .child(
                div()
                    .h(px(20.0))
                    .truncate()
                    .text_color(rgb(0xbac8d8))
                    .child(self.message.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        button("prev", "Previous", self.offset > 0 && !self.busy).on_click(
                            cx.listener(|view, _, _, cx| {
                                if view.offset > 0 && !view.busy {
                                    view.offset = view.offset.saturating_sub(PAGE);
                                    view.refresh(cx);
                                }
                            }),
                        ),
                    )
                    .child(
                        button("next", "Next", self.has_more && !self.busy).on_click(cx.listener(
                            |view, _, _, cx| {
                                if view.has_more && !view.busy {
                                    view.offset = view.offset.saturating_add(PAGE);
                                    view.refresh(cx);
                                }
                            },
                        )),
                    )
                    .child(div().flex_1())
                    .child(
                        button("apply", label, enabled)
                            .on_click(cx.listener(|view, _, _, cx| view.apply(cx))),
                    ),
            );
        root
    }
}

pub(crate) fn smoke(base: Option<&Path>) -> Result<()> {
    if find("", 0)?.entries.is_empty() {
        return Err("Empty catalog page".into());
    }
    let page = find("Winamp98", 0)?;
    let skin = page
        .entries
        .into_iter()
        .find(|entry| entry.name.eq_ignore_ascii_case("winamp98g.wsz"))
        .ok_or_else(|| "WinAmp98 not found in search results".to_string())?;
    let _thumb = preview(&client()?, &skin)?;
    let installed = install(&skin, base, false)?;
    let _offline = install(&skin, base, true)?;
    let preferred = preferred_skin(base).ok_or_else(|| "Active skin not restored".to_string())?;
    if preferred.name != installed.name {
        return Err("Restored the wrong skin".into());
    }
    clear_preference()?;
    if preferred_skin(base).is_some() {
        return Err("Default preference could not be restored".into());
    }
    println!(
        "museum_live_search=ok preview=ok download=ok archive=ok offline=ok persisted=ok default=ok skin={}",
        installed.name
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_adult_unknown_modern_and_bad_data_and_keeps_raw_page_boundaries() {
        let id = "0123456789abcdef0123456789abcdef";
        let data = json!({"data":{"skins":{"count":9,"nodes":[
            {"__typename":"ClassicSkin","md5":id,"filename":"sample.wsz","nsfw":false},
            {"__typename":"ClassicSkin","md5":id,"filename":"duplicate.wsz","nsfw":false},
            {"__typename":"ClassicSkin","md5":"../../bad","filename":"bad","nsfw":false},
            {"__typename":"ModernSkin","md5":id,"filename":"modern","nsfw":false},
            {"__typename":"ClassicSkin","md5":id,"filename":"hidden","nsfw":true},
            {"__typename":"ClassicSkin","md5":id,"filename":"unknown"},
            {"__typename":"ClassicSkin","md5":"1123456789abcdef0123456789abcdef","filename":"next page","nsfw":false}
        ]}}});
        let page = parse_page(data.to_string().as_bytes(), false, 0).unwrap();
        assert_eq!(
            page.entries
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["sample.wsz"]
        );
        assert!(page.has_more);
    }
    #[test]
    fn local_cache_lists_only_paired_records_and_verifies_archive_bytes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        assert!(library(&path.join("nonexistent")).is_empty());
        let bytes = b"catalog fixture";
        let id = digest_hex(&Md5::digest(bytes));
        let skin = Entry::from_parts(&id, "Sample.WSZ").unwrap();
        assert_eq!(skin.label(), "Sample");
        assert!(Entry::from_parts(&id, "  ").is_none());
        let archived = skin.archived(path);
        let meta = json!({"id":id,"name":skin.name}).to_string();
        atomic_write(path, &skin.info(path), meta.as_bytes()).unwrap();
        atomic_write(path, &path.join("incorrect-stem.json"), meta.as_bytes()).unwrap();
        assert!(library(path).is_empty());
        atomic_write(path, &archived, bytes).unwrap();
        assert_eq!(library(path), vec![skin]);
        assert!(read_verified(&archived, &id).is_some());
        atomic_write(path, &archived, b"changed").unwrap();
        assert!(read_verified(&archived, &id).is_none());
        atomic_write(path, &archived, b"").unwrap();
        assert!(read_verified(&archived, &id).is_none());
    }

    #[test]
    fn offline_apply_restores_active_skin_and_reset_keeps_download() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let source = path.join("fixture.wsz");
        crate::tests::write_test_base(&source);
        let bytes = fs::read(source).unwrap();
        let id = digest_hex(&Md5::digest(&bytes));
        let skin = Entry::from_parts(&id, "Offline Classic.wsz").unwrap();
        let saved = skin.archived(path);
        assert!(install_at(path, &skin, None, true).is_err());
        assert!(preferred_skin_at(path, None).is_none());
        atomic_write(path, &saved, &bytes).unwrap();
        assert_eq!(install_at(path, &skin, None, true).unwrap().name, skin.name);
        assert_eq!(preferred_skin_at(path, None).unwrap().name, skin.name);
        clear_preference_at(path).unwrap();
        clear_preference_at(path).unwrap();
        assert!(preferred_skin_at(path, None).is_none());
        assert_eq!(library(path), vec![skin.clone()]);
        install_at(path, &skin, None, true).unwrap();
        atomic_write(path, &saved, b"damaged").unwrap();
        assert!(preferred_skin_at(path, None).is_none());
        assert!(install_at(path, &skin, None, true).is_err());
    }

    #[test]
    fn search_distinguishes_empty_results_from_graphql_errors() {
        let page = parse_page(br#"{"data":{"search_classic_skins":[]}}"#, true, 18).unwrap();
        assert!(page.entries.is_empty());
        assert!(!page.has_more);
        assert!(page.total.is_none());
        for response in [
            b"not json".as_slice(),
            br#"{"errors":[{"message":"offline"}]}"#,
            br#"{"data":{}}"#,
        ] {
            assert!(parse_page(response, true, 0).is_err());
        }
    }

    #[test]
    fn catalog_names_never_construct_paths() {
        let e = Entry::from_parts("0123456789abcdef0123456789ABCDEF", "../../test.wsz").unwrap();
        assert_eq!(
            e.archived(Path::new("/cache")),
            Path::new("/cache/0123456789abcdef0123456789abcdef.wsz")
        );
        assert!(Entry::from_parts("../foo", "a").is_none());
    }
}
