use super::*;
use crate::design_review::{
    DesignNote,
    visual::{
        Viewport,
        session::{self, ElementPick, Input as Action},
    },
};
use std::{cell::Cell, rc::Rc, sync::Arc};
use url::Url;

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;

const CHECK_OK_BG: u32 = 0xeaf8f2;
const CHECK_OK_FG: u32 = 0x166534;
const CHECK_WARN_BG: u32 = 0xfff7ed;
const CHECK_WARN_FG: u32 = 0x9a3412;
const CHECK_ERR_BG: u32 = 0xffeeee;
const CHECK_ERR_FG: u32 = 0x991b1b;

pub(super) fn jpeg(bytes: Vec<u8>) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Drawer {
    #[default]
    None,
    Checks,
}

#[derive(Default)]
pub(super) struct Metadata {
    pub(super) title: String,
    pub(super) icon: Option<Arc<RenderImage>>,
}

pub(super) enum ChromePopup {
    New {
        pick: ElementPick,
        jpeg: Option<Vec<u8>>,
    },
    Edit {
        id: uuid::Uuid,
        number: usize,
        header: String,
        anchor: (f32, f32),
    },
}

#[derive(Default)]
pub(super) struct ParkedTab {
    pub(super) meta: Metadata,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) native: Option<Rc<wry::WebView>>,
    pub(super) chrome_target: bool,
    pub(super) target: String,
    pub(super) address: String,
    pub(super) viewport: Viewport,
}

impl ParkedTab {
    fn has_engine(&self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if self.native.is_some() {
            return true;
        }
        self.chrome_target && !self.target.is_empty()
    }
}

struct Divider;
impl Render for Divider {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub(super) fn panel_width(width: f32, sidebar: bool, requested: Option<f32>) -> f32 {
    let available = width - if sidebar && width >= 1240. { 242. } else { 0. };
    requested
        .unwrap_or(available * 0.52)
        .clamp(440., (available - 410.).max(440.))
}

pub(super) fn normalize_address(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return trimmed.to_owned();
    }
    let is_local_host = ["localhost", "127.0.0.1", "[::1]"].into_iter().any(|host| {
        trimmed.strip_prefix(host).is_some_and(|rest| {
            rest.is_empty() || matches!(rest.as_bytes()[0], b':' | b'/' | b'?' | b'#')
        })
    });
    if is_local_host {
        format!("http://{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn viewport_limit(viewport: Viewport) -> f32 {
    match viewport {
        Viewport::Desktop => 0.,
        Viewport::Tablet => 768.,
        Viewport::Mobile => 390.,
    }
}

fn viewport_ratio(viewport: Viewport) -> f32 {
    match viewport {
        Viewport::Desktop => 1280. / 800.,
        Viewport::Tablet => 768. / 1024.,
        Viewport::Mobile => 390. / 844.,
    }
}

fn device_label(viewport: Viewport) -> &'static str {
    match viewport {
        Viewport::Desktop => "desktop",
        Viewport::Tablet => "tablet",
        Viewport::Mobile => "mobile",
    }
}

fn tab_label(target: &str, title: &str) -> String {
    if !title.trim().is_empty() {
        return title.chars().take(18).collect();
    }
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return "New tab".into();
    }
    if let Ok(url) = Url::parse(trimmed) {
        let path = url.path().trim_end_matches('/');
        let label = if path.is_empty() {
            url.host_str().unwrap_or("Local")
        } else {
            path.rsplit('/').next().unwrap_or("Local")
        };
        return label.chars().take(18).collect();
    }
    trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .chars()
        .take(18)
        .collect()
}

fn chrome_pin_data(target: &str, viewport: Viewport, notes: &[DesignNote]) -> Vec<(usize, String)> {
    let device = device_label(viewport);
    notes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            if n.target != target || n.device != device || n.pin_selector.is_empty() {
                return None;
            }
            Some((i + 1, n.pin_selector.clone()))
        })
        .take(100)
        .collect()
}

fn crop_chrome_snapshot(jpeg_bytes: &[u8], rect: [f32; 4]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(jpeg_bytes).ok()?;
    let img_w = img.width();
    let img_h = img.height();
    if img_w == 0 || img_h == 0 {
        return None;
    }
    let pad = 28.0_f32;
    let x = rect[0].clamp(0.0, 1.0) * img_w as f32;
    let y = rect[1].clamp(0.0, 1.0) * img_h as f32;
    let w = rect[2].clamp(0.0, 1.0) * img_w as f32;
    let h = rect[3].clamp(0.0, 1.0) * img_h as f32;

    let mut left = (x - pad).max(0.0);
    let mut top = (y - pad).max(0.0);
    let mut right = (x + w + pad).min(img_w as f32);
    let mut bottom = (y + h + pad).min(img_h as f32);

    if right - left < 120.0 {
        let extra = (120.0 - (right - left)) / 2.0;
        left = (left - extra).max(0.0);
        right = (right + extra).min(img_w as f32);
    }
    if bottom - top < 64.0 {
        let extra = (64.0 - (bottom - top)) / 2.0;
        top = (top - extra).max(0.0);
        bottom = (bottom + extra).min(img_h as f32);
    }
    let crop_x = left.floor() as u32;
    let crop_y = top.floor() as u32;
    let crop_w = ((right - left).ceil() as u32).clamp(1, img_w - crop_x);
    let crop_h = ((bottom - top).ceil() as u32).clamp(1, img_h - crop_y);

    let cropped = img.crop_imm(crop_x, crop_y, crop_w, crop_h);
    let mut out = std::io::Cursor::new(Vec::new());
    cropped.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

pub(super) struct Panel {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) native: Option<Rc<wry::WebView>>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) native_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) native_blocked: Cell<bool>,
    pub(super) session: Option<session::Session>,
    pub(super) frame: Option<Arc<RenderImage>>,
    pub(super) raw_jpeg: Option<Vec<u8>>,
    pub(super) geometry: session::Geometry,
    pub(super) focus: FocusHandle,
    pub(super) meta: Metadata,
    pub(super) address: Entity<InputState>,
    pub(super) text: Entity<InputState>,
    pub(super) target: String,
    pub(super) viewport: Viewport,
    pub(super) chrome_popup: Option<ChromePopup>,
    pub(super) mark: bool,
    pub(super) show_pins: bool,
    pub(super) error: Option<String>,
    pub(super) parked: Vec<ParkedTab>,
    pub(super) active: usize,
    pub(super) width: Option<f32>,
    pub(super) drawer: Drawer,
    pub(super) menu_open: bool,
    pub(super) reload: Option<bool>,
    pub(super) selected_check: Option<uuid::Uuid>,
    pub(super) split: f32,
}

impl Panel {
    pub(super) fn clear_frame(&mut self, cx: &mut App) {
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, None);
        }
        self.raw_jpeg = None;
    }

    pub(super) fn clear_chrome(&mut self, cx: &mut App) {
        self.session = None;
        self.chrome_popup = None;
        self.clear_frame(cx);
        self.geometry = session::Geometry::default();
    }

    pub(super) fn has_active_page(&self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if self.native.is_some() {
            return true;
        }
        self.session.is_some()
    }

    pub fn running(&self) -> bool {
        self.has_active_page() || self.parked.iter().any(ParkedTab::has_engine)
    }

    pub fn set_target(&self, target: String, window: &mut Window, cx: &mut Context<Desktop>) {
        self.address
            .update(cx, |s, cx| s.set_value(target, window, cx));
    }

    pub fn show_checks(&mut self) {
        self.drawer = Drawer::Checks;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.hide_native();
    }

    pub fn on_qa_capture(&mut self, id: uuid::Uuid) {
        self.selected_check = Some(id);
        if !self.has_active_page() {
            self.show_checks();
        }
    }

    pub fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        Self {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native_bounds: Rc::new(Cell::new(None)),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native_blocked: Cell::new(false),
            session: None,
            frame: None,
            raw_jpeg: None,
            geometry: session::Geometry::default(),
            focus: cx.focus_handle(),
            meta: Metadata::default(),
            address: cx
                .new(|cx| InputState::new(window, cx).placeholder("localhost:3000 or index.html")),
            text: cx
                .new(|cx| InputState::new(window, cx).placeholder("Add a note for this element…")),
            target: String::new(),
            viewport: Viewport::Desktop,
            chrome_popup: None,
            mark: false,
            show_pins: true,
            error: None,
            parked: Vec::new(),
            active: 0,
            width: None,
            drawer: Drawer::None,
            menu_open: false,
            reload: None,
            selected_check: None,
            split: 0.5,
        }
    }

    pub(super) fn auto_reload_enabled(&self) -> bool {
        // Static HTML pages have no dev-server HMR, so auto-reload defaults to on there
        // and off on loopback dev servers unless explicitly toggled.
        self.reload.unwrap_or_else(|| {
            self.session.is_some() && !self.target.is_empty() && Url::parse(&self.target).is_err()
        })
    }

    pub(super) fn after_patch(&mut self, diffs: &[crate::coding::FileDiffPreview]) {
        if self.auto_reload_enabled()
            && diffs.iter().any(|file| {
                matches!(
                    file.path.rsplit('.').next(),
                    Some(
                        "html"
                            | "htm"
                            | "css"
                            | "scss"
                            | "js"
                            | "jsx"
                            | "ts"
                            | "tsx"
                            | "vue"
                            | "svelte"
                    )
                )
            })
        {
            self.chrome_popup = None;
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if self.native_reload() {
                return;
            }
            if self.session.is_some() {
                self.dispatch(Action::Reload);
            }
        }
    }

    pub(super) fn sync_pins(&self, notes: &[DesignNote]) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if self.has_native() {
            self.native_pins(notes);
            return;
        }
        if let Some(session) = &self.session {
            let pins = if self.show_pins {
                chrome_pin_data(&self.target, self.viewport, notes)
            } else {
                vec![]
            };
            session.overlay.send_modify(|state| {
                state.pins = pins;
            });
        }
    }

    fn dispatch(&mut self, event: Action) {
        if let Some(s) = &self.session
            && s.input.try_send(event).is_err()
        {
            self.error = Some("Preview busy or disconnected. Reload to reconnect.".into());
        }
    }
}

fn track(bounds: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
        .absolute()
        .inset_0()
        .size_full()
}

fn tool_icon_btn(
    id: impl Into<ElementId>,
    glyph: &'static str,
    active: bool,
    disabled: bool,
) -> Stateful<Div> {
    let color = if active { ACCENT } else { MUTED };
    div()
        .id(id)
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .rounded_md()
        .when(active, |el| el.bg(rgb(PALE)))
        .when(disabled, |el| el.opacity(0.35))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(if active { rgb(PALE) } else { rgb(0xf0f0f5) }))
        })
        .child(icon(glyph, color, 15.))
}

impl Desktop {
    pub(super) fn cancel_inspect(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(p) = &mut self.qa {
            if p.menu_open {
                p.menu_open = false;
                cx.notify();
                return true;
            }
            if p.chrome_popup.take().is_some() {
                cx.notify();
                return true;
            }
            if p.mark {
                self.toggle_inspect(cx);
                return true;
            }
        }
        false
    }

    pub(super) fn attach_snapshot_to_note(
        &mut self,
        chat_id: usize,
        note_id: uuid::Uuid,
        file: ImageFile,
    ) {
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        if let Some(note) = chat.design_notes.iter_mut().find(|n| n.id == note_id) {
            note.snapshot = Some(file);
            return;
        }
        for turn in chat.turns.iter_mut().rev() {
            if let Some(note) = turn.design_notes.iter_mut().find(|n| n.id == note_id) {
                note.snapshot = Some(file);
                return;
            }
        }
    }

    pub(super) fn remove_design_note(&mut self, id: uuid::Uuid, cx: &mut Context<Self>) {
        let before = self.chats[self.active].design_notes.len();
        self.chats[self.active].design_notes.retain(|n| n.id != id);
        if self.chats[self.active].design_notes.len() != before {
            if let Some(p) = &mut self.qa {
                if matches!(p.chrome_popup, Some(ChromePopup::Edit { id: edit_id, .. }) if edit_id == id)
                {
                    p.chrome_popup = None;
                }
                p.sync_pins(&self.chats[self.active].design_notes);
            }
            self.save(cx);
            cx.notify();
        }
    }

    pub(super) fn sync_browser_pins(&self) {
        if let Some(p) = &self.qa {
            p.sync_pins(&self.chats[self.active].design_notes);
        }
    }

    pub(super) fn design_note_card(
        &self,
        index: usize,
        note: &DesignNote,
        removable: bool,
        id_prefix: SharedString,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let thumb_path = note
            .snapshot
            .as_ref()
            .and_then(|file| self.storage.as_ref().map(|s| s.artifacts().path(file)));
        let snapshot_id = note.snapshot.as_ref().map(ImageFile::id);
        let expanded = snapshot_id.is_some() && self.preview == snapshot_id;
        let note_id = note.id;

        column()
            .gap_1p5()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(white())
            .child(
                row()
                    .gap_2()
                    .items_start()
                    .when(!expanded, |r| {
                        r.when_some(thumb_path.clone(), |card, path| {
                            card.child(
                                div()
                                    .id(SharedString::from(format!("{id_prefix}-thumb-{index}")))
                                    .w(px(64.))
                                    .h(px(46.))
                                    .flex_none()
                                    .rounded_md()
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(rgb(LINE))
                                    .bg(rgb(0xeeeef5))
                                    .cursor_pointer()
                                    .child(img(path).size_full().object_fit(ObjectFit::Cover))
                                    .when_some(snapshot_id, |el, img_id| {
                                        el.on_click(cx.listener(move |this, _, _, cx| {
                                            this.preview = if this.preview == Some(img_id) {
                                                None
                                            } else {
                                                Some(img_id)
                                            };
                                            cx.notify();
                                        }))
                                    }),
                            )
                        })
                    })
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                row()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex_none()
                                            .px_1p5()
                                            .rounded_full()
                                            .bg(rgb(ACCENT))
                                            .text_color(white())
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child((index + 1).to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(MUTED))
                                            .child(note.display_header()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(INK))
                                    .child(note.comment.clone()),
                            ),
                    )
                    .when(removable, |card| {
                        card.child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-rm-{index}")))
                                .cursor_pointer()
                                .p_1()
                                .rounded_sm()
                                .hover(|s| s.bg(rgb(0xe5e6ec)))
                                .child(icon("x", MUTED, 12.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_design_note(note_id, cx);
                                })),
                        )
                    }),
            )
            .when(expanded, |card| {
                card.when_some(thumb_path, |card, path| {
                    card.child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-full-{index}")))
                            .w_full()
                            .h(px(160.))
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgb(LINE))
                            .bg(rgb(0xf4f4f8))
                            .cursor_pointer()
                            .child(img(path).size_full().object_fit(ObjectFit::Contain))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.preview = None;
                                cx.notify();
                            })),
                    )
                })
            })
    }

    pub(super) fn close_browser_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(mut panel) = self.qa.take() {
            panel.clear_frame(cx);
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            panel.clear_native();
        }
    }

    pub(super) fn toggle_browser_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.qa.is_some() {
            self.close_browser_workspace(cx);
        } else {
            let mut panel = Panel::new(window, cx);
            if self.agent_frame.is_some() {
                panel.drawer = Drawer::Checks;
            }
            self.qa = Some(panel);
        }
        cx.notify();
    }

    pub(super) fn open_specific_target(
        &mut self,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = &self.qa {
            panel.set_target(target, window, cx);
        }
        self.open_preview_target(window, cx);
    }

    pub(super) fn open_preview_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.chats[self.active].project.clone() else {
            return;
        };
        let Some(panel) = &mut self.qa else { return };
        let raw = panel.address.read(cx).value().to_string();
        let target = normalize_address(&raw);
        if target.is_empty() {
            panel.error = Some("Enter a localhost URL or project HTML path.".into());
            cx.notify();
            return;
        }
        if target != raw.trim() {
            panel.set_target(target.clone(), window, cx);
        }
        let url = match crate::design_review::resolve(&project, &target) {
            Ok(url) => url,
            Err(err) => {
                panel.error = Some(err);
                cx.notify();
                return;
            }
        };
        if panel.drawer == Drawer::Checks {
            panel.drawer = Drawer::None;
        }
        let viewport = panel.viewport;

        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if url.scheme() != "file" {
            match self.open_native(url, target.clone(), window, cx) {
                Ok(()) => return,
                Err(native_err) => {
                    if crate::browser::detect_chrome().is_err() {
                        if let Some(p) = &mut self.qa {
                            p.error = Some(native_err);
                        }
                        cx.notify();
                        return;
                    }
                    // Seamlessly fall back to the Chrome engine if native WebView is unavailable.
                }
            }
        } else {
            panel.clear_native();
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = url;

        self.start_chrome(target, viewport, window, cx);
    }

    fn start_chrome(
        &mut self,
        target: String,
        viewport: Viewport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.qa.as_mut() else {
            return;
        };
        let Some(root) = self.chats[self.active].project.clone() else {
            return;
        };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        panel.clear_native();
        panel.target = target;
        panel.meta = Metadata::default();
        panel.clear_chrome(cx);
        panel.mark = false;
        panel.viewport = viewport;
        panel.error = None;
        cx.notify();
        let (session, frames) = match session::start(root, &panel.target, viewport) {
            Ok(pair) => pair,
            Err(e) => {
                panel.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let sender = session.input.clone();
        panel.session = Some(session);
        panel.sync_pins(&self.chats[self.active].design_notes);
        let renderer = cx.svg_renderer();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut previous: Option<Arc<Image>> = None;
            while let Ok(mut result) = frames.recv().await {
                // Keep the current frame visible while decoding the next one off the UI thread.
                let mut ready = None;
                let mut raw_bytes = None;
                if let Ok(frame) = &mut result
                    && !previous.as_ref().is_some_and(|old| old.bytes == frame.jpeg)
                {
                    let bytes = std::mem::take(&mut frame.jpeg);
                    raw_bytes = Some(bytes.clone());
                    let encoded = jpeg(bytes);
                    let source = encoded.clone();
                    let renderer = renderer.clone();
                    match executor
                        .spawn(async move { source.to_image_data(renderer) })
                        .await
                    {
                        Ok(image) => {
                            previous = Some(encoded);
                            ready = Some(image);
                        }
                        Err(_) => continue,
                    }
                }
                if this
                    .update_in(cx, |this, window, cx| {
                        let Some(p) = this.qa.as_mut().filter(|p| {
                            p.session
                                .as_ref()
                                .is_some_and(|s| s.input.same_channel(&sender))
                        }) else {
                            return;
                        };
                        match result {
                            Ok(frame) => {
                                if let Some(image) = ready
                                    && let Some(old) = p.frame.replace(image)
                                {
                                    cx.drop_image(old, None);
                                }
                                if let Some(bytes) = raw_bytes {
                                    p.raw_jpeg = Some(bytes);
                                }
                                p.geometry = frame.geometry;
                                if p.mark
                                    && let Some(pick) = frame.selection
                                {
                                    p.mark = false;
                                    if let Some(s) = &p.session {
                                        s.overlay.send_modify(|state| state.hover = None);
                                    }
                                    p.chrome_popup = Some(ChromePopup::New {
                                        pick,
                                        jpeg: p.raw_jpeg.clone(),
                                    });
                                    p.text.update(cx, |s, cx| {
                                        s.set_value("", window, cx);
                                        s.focus(window, cx);
                                    });
                                }
                                p.error = None;
                            }
                            Err(e) => {
                                p.error = Some(e.to_string());
                                p.clear_chrome(cx);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn switch_tab(
        &mut self,
        index: usize,
        close: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &mut self.qa else { return };
        if index == p.active && !close {
            if p.drawer == Drawer::Checks {
                p.drawer = Drawer::None;
                cx.notify();
            }
            return;
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            p.stop_native_pick();
            p.hide_native();
        }
        let had_chrome = p.session.is_some();
        p.clear_chrome(cx);
        if !close {
            let parked = ParkedTab {
                meta: std::mem::take(&mut p.meta),
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                native: p.native.take(),
                chrome_target: had_chrome && !p.target.is_empty(),
                target: std::mem::take(&mut p.target),
                address: p.address.read(cx).value().to_string(),
                viewport: p.viewport,
            };
            p.parked.insert(p.active, parked);
        } else {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                p.native = None;
            }
        }
        p.active = index.min(p.parked.len());
        let tab = if index < p.parked.len() {
            p.parked.remove(index)
        } else {
            ParkedTab::default()
        };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            p.native = tab.native;
            p.reset_native_bounds();
        }
        p.meta = tab.meta;
        p.target = tab.target;
        p.viewport = tab.viewport;
        p.error = None;
        p.mark = false;
        p.chrome_popup = None;
        if p.drawer == Drawer::Checks {
            p.drawer = Drawer::None;
        }
        p.set_target(tab.address, window, cx);
        let resume_chrome = tab.chrome_target && !p.target.is_empty();
        let target = p.target.clone();
        let viewport = p.viewport;
        if resume_chrome {
            self.start_chrome(target, viewport, window, cx);
        } else if let Some(p) = &self.qa {
            p.sync_pins(&self.chats[self.active].design_notes);
            cx.notify();
        }
    }

    fn set_viewport(&mut self, viewport: Viewport, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.qa else { return };
        if p.viewport == viewport {
            return;
        }
        p.viewport = viewport;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if p.has_native() {
            p.reset_native_bounds();
            cx.notify();
            return;
        }
        if p.session.is_some() && !p.target.is_empty() {
            let target = p.target.clone();
            self.start_chrome(target, viewport, window, cx);
            return;
        }
        cx.notify();
    }

    fn reload_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.qa else { return };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if p.native_reload() {
            cx.notify();
            return;
        }
        if p.session.is_some() {
            p.chrome_popup = None;
            p.dispatch(Action::Reload);
            cx.notify();
            return;
        }
        if !p.address.read(cx).value().trim().is_empty() {
            self.open_preview_target(window, cx);
        }
    }

    fn toggle_inspect(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.qa else { return };
        if p.drawer == Drawer::Checks {
            p.drawer = Drawer::None;
        }
        p.chrome_popup = None;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if p.native_toggle_inspect() {
            cx.notify();
            return;
        }
        if let Some(s) = &p.session {
            p.mark = !p.mark;
            if !p.mark {
                s.overlay.send_modify(|state| state.hover = None);
            }
            cx.notify();
        }
    }

    fn submit_chrome_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.qa else { return };
        let comment = p.text.read(cx).value().trim().to_owned();
        if comment.is_empty() {
            return;
        }
        let Some(popup) = p.chrome_popup.take() else {
            return;
        };
        let target = p.target.clone();
        let viewport = p.viewport;
        p.text.update(cx, |s, cx| s.set_value("", window, cx));
        let chat_id = self.active;
        match popup {
            ChromePopup::New { pick, jpeg } => {
                let note_id = uuid::Uuid::new_v4();
                let rect = pick.rect;
                let note = DesignNote {
                    id: note_id,
                    target,
                    device: device_label(viewport).into(),
                    pin_selector: pick.pin_selector,
                    selector: pick.selector,
                    tag: pick.tag,
                    role: pick.role,
                    text: pick.text,
                    classes: pick.classes,
                    nearby_text: pick.nearby_text,
                    line: pick.line,
                    comment,
                    snapshot: None,
                };
                self.chats[chat_id].design_notes.push(note);
                if let Some(p) = &mut self.qa {
                    p.show_pins = true;
                    p.sync_pins(&self.chats[chat_id].design_notes);
                }
                self.save(cx);
                cx.notify();
                if let (Some(bytes), Some(store)) =
                    (jpeg, self.storage.as_ref().map(Storage::artifacts))
                {
                    let executor = cx.background_executor().clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let saved = executor
                            .spawn(async move {
                                let png = crop_chrome_snapshot(&bytes, rect)?;
                                let mut file = store.import_clipboard(png).ok()?;
                                file.name = "ui-note.png".into();
                                Some(file)
                            })
                            .await;
                        if let Some(file) = saved {
                            let _ = this.update(cx, |this, cx| {
                                this.attach_snapshot_to_note(chat_id, note_id, file);
                                this.save(cx);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                }
            }
            ChromePopup::Edit { id, .. } => {
                if let Some(note) = self.chats[chat_id]
                    .design_notes
                    .iter_mut()
                    .find(|n| n.id == id)
                {
                    note.comment = comment;
                    self.save(cx);
                }
                if let Some(p) = &self.qa {
                    p.sync_pins(&self.chats[chat_id].design_notes);
                }
                cx.notify();
            }
        }
    }

    fn open_externally(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.chats[self.active].project.clone() else {
            return;
        };
        let Some(p) = &mut self.qa else { return };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(result) = p.native_external_url(&root) {
            match result {
                Ok(url) => cx.open_url(url.as_str()),
                Err(err) => p.error = Some(err),
            }
            cx.notify();
            return;
        }
        let candidate = if !p.target.is_empty() {
            p.target.clone()
        } else {
            normalize_address(&p.address.read(cx).value())
        };
        let candidate = if candidate.is_empty() {
            "index.html".to_owned()
        } else {
            candidate
        };
        match crate::design_review::resolve(&root, &candidate) {
            Ok(url) if url.scheme() != "file" => cx.open_url(url.as_str()),
            Ok(url) => {
                let result = self
                    .storage
                    .as_ref()
                    .ok_or_else(|| std::io::Error::other("Workspace storage unavailable"))
                    .and_then(|storage| {
                        crate::design_review::open(&storage.design_review(), &root, url.as_str())
                    });
                if let Err(err) = result
                    && let Some(p) = &mut self.qa
                {
                    p.error = Some(format!("Could not open externally: {err}"));
                }
            }
            Err(err) => p.error = Some(err),
        }
        cx.notify();
    }

    pub(super) fn qa_panel(
        &self,
        p: &Panel,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let win_width = f32::from(window.viewport_size().width);
        let overlay = win_width < 980.;
        let current_width = if overlay {
            win_width
        } else {
            panel_width(win_width, self.sidebar_visible, p.width)
        };
        let chat = &self.chats[self.active];
        let shots: Vec<_> = chat
            .turns
            .iter()
            .flat_map(|t| &t.images)
            .rev()
            .filter_map(|f| Some((f, f.qa.as_ref()?)))
            .collect();
        let latest_status = shots.first().map(|(_, r)| r.status());

        // 1. Tab strip + workspace close
        let total_tabs = p.parked.len() + 1;
        let mut tabs = row()
            .id("browser-tabs")
            .overflow_x_scroll()
            .min_w_0()
            .flex_1()
            .gap_1();
        for i in 0..total_tabs {
            let active = i == p.active && p.drawer != Drawer::Checks;
            let (target, meta) = if i == p.active {
                (&p.target, &p.meta)
            } else {
                let tab = &p.parked[i - usize::from(i > p.active)];
                (&tab.target, &tab.meta)
            };
            let label = tab_label(target, &meta.title);
            let can_close = total_tabs > 1 || !target.is_empty();
            tabs = tabs.child(
                row()
                    .id(("browser-tab-wrap", i))
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if active { rgb(0xffffff) } else { rgb(0xf3f3f8) })
                    .border_1()
                    .border_color(if active { rgb(LINE) } else { rgb(0xf3f3f8) })
                    .hover(|s| s.bg(if active { rgb(0xffffff) } else { rgb(0xebebf2) }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.switch_tab(i, false, window, cx);
                        }),
                    )
                    .when_some(meta.icon.clone(), |el, fav| {
                        el.child(img(fav).size(px(14.)).flex_none())
                    })
                    .when(meta.icon.is_none(), |el| {
                        el.child(icon("globe", if active { ACCENT } else { MUTED }, 12.))
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active { rgb(INK) } else { rgb(MUTED) })
                            .child(label),
                    )
                    .when(can_close && i == p.active, |el| {
                        el.child(
                            div()
                                .id(("browser-tab-close", i))
                                .cursor_pointer()
                                .rounded_sm()
                                .p_0p5()
                                .hover(|s| s.bg(rgb(0xe5e6ec)))
                                .child(icon("x", MUTED, 11.))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        let next = this
                                            .qa
                                            .as_ref()
                                            .map(|panel| {
                                                panel
                                                    .active
                                                    .min(panel.parked.len().saturating_sub(1))
                                            })
                                            .unwrap_or(0);
                                        this.switch_tab(next, true, window, cx);
                                    }),
                                ),
                        )
                    }),
            );
        }
        if total_tabs < 8 {
            tabs = tabs.child(
                tool_icon_btn("browser-add-tab", "plus", false, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.switch_tab(total_tabs, false, window, cx);
                    },
                )),
            );
        }

        let notes_count = chat.design_notes.len();
        let checks_count = shots.len();
        let show_checks_pill = checks_count > 0 || self.agent_frame.is_some();
        let check_dot = if self.agent_frame.is_some() {
            Some(ACCENT)
        } else {
            latest_status.map(|status| match status {
                "Passed" => CHECK_OK_FG,
                "Warning" => CHECK_WARN_FG,
                _ => CHECK_ERR_FG,
            })
        };

        let tab_bar = row()
            .px_2()
            .h_10()
            .gap_1()
            .flex_none()
            .bg(rgb(0xfafafd))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(tabs)
            .when(notes_count > 0, |bar| {
                bar.child(
                    row()
                        .id("browser-pins-toggle")
                        .cursor_pointer()
                        .h(px(26.))
                        .px_1p5()
                        .gap_1()
                        .rounded_md()
                        .bg(if p.show_pins {
                            rgb(PALE)
                        } else {
                            rgb(0xfafafd)
                        })
                        .hover(|s| {
                            s.bg(if p.show_pins {
                                rgb(PALE)
                            } else {
                                rgb(0xebebf2)
                            })
                        })
                        .child(icon("pin", if p.show_pins { ACCENT } else { MUTED }, 14.))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if p.show_pins { rgb(ACCENT) } else { rgb(MUTED) })
                                .child(notes_count.to_string()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.qa {
                                p.show_pins = !p.show_pins;
                                p.sync_pins(&this.chats[this.active].design_notes);
                            }
                            cx.notify();
                        })),
                )
            })
            .when(show_checks_pill, |bar| {
                bar.child(
                    row()
                        .id("browser-checks")
                        .cursor_pointer()
                        .h(px(26.))
                        .px_1p5()
                        .gap_1()
                        .rounded_md()
                        .bg(if p.drawer == Drawer::Checks {
                            rgb(PALE)
                        } else {
                            rgb(0xfafafd)
                        })
                        .hover(|s| {
                            s.bg(if p.drawer == Drawer::Checks {
                                rgb(PALE)
                            } else {
                                rgb(0xebebf2)
                            })
                        })
                        .child(icon(
                            "scan-eye",
                            if p.drawer == Drawer::Checks {
                                ACCENT
                            } else {
                                MUTED
                            },
                            15.,
                        ))
                        .when_some(check_dot, |el, color| {
                            el.child(div().size(px(6.)).rounded_full().bg(rgb(color)))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.qa {
                                p.drawer = if p.drawer == Drawer::Checks {
                                    Drawer::None
                                } else {
                                    Drawer::Checks
                                };
                                p.sync_pins(&this.chats[this.active].design_notes);
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                tool_icon_btn("browser-close-workspace", "x", false, false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.close_browser_workspace(cx);
                        cx.notify();
                    },
                )),
            );

        // 2. Unified Icon-Only Browser Toolbar (Back, Forward, Reload, Address, Viewport, Inspect, More)
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let has_native = p.has_native();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let has_native = false;
        let has_page = p.has_active_page();
        let can_reload = has_page || !p.address.read(cx).value().trim().is_empty();
        let (vp_icon, next_vp) = match p.viewport {
            Viewport::Desktop => ("monitor", Viewport::Tablet),
            Viewport::Tablet => ("tablet", Viewport::Mobile),
            Viewport::Mobile => ("smartphone", Viewport::Desktop),
        };

        let toolbar =
            row()
                .gap_1()
                .px_2()
                .py_1p5()
                .flex_none()
                .bg(white())
                .border_b_1()
                .border_color(rgb(LINE))
                .child(
                    tool_icon_btn("browser-back", "arrow-left", false, !has_native).when(
                        has_native,
                        |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                #[cfg(any(target_os = "macos", target_os = "windows"))]
                                if let Some(p) = &mut this.qa {
                                    p.native_go_back();
                                    cx.notify();
                                }
                                let _ = (this, cx);
                            }))
                        },
                    ),
                )
                .child(
                    tool_icon_btn("browser-forward", "arrow-right", false, !has_native).when(
                        has_native,
                        |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                #[cfg(any(target_os = "macos", target_os = "windows"))]
                                if let Some(p) = &mut this.qa {
                                    p.native_go_forward();
                                    cx.notify();
                                }
                                let _ = (this, cx);
                            }))
                        },
                    ),
                )
                .child(
                    tool_icon_btn("browser-reload", "rotate-cw", false, !can_reload).when(
                        can_reload,
                        |el| {
                            el.on_click(cx.listener(|this, _, window, cx| {
                                this.reload_active(window, cx);
                            }))
                        },
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&p.address).aria_label("Local URL or project HTML"))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "enter" {
                                this.open_preview_target(window, cx);
                                cx.stop_propagation();
                            }
                        })),
                )
                .child(
                    tool_icon_btn(
                        "browser-viewport-cycle",
                        vp_icon,
                        p.viewport != Viewport::Desktop,
                        false,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_viewport(next_vp, window, cx);
                    })),
                )
                .child(
                    tool_icon_btn("browser-inspect", "mouse-pointer-click", p.mark, !has_page)
                        .when(has_page, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_inspect(cx);
                            }))
                        }),
                )
                .child(
                    tool_icon_btn("browser-more", "ellipsis", p.menu_open, false).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.qa {
                                p.menu_open = !p.menu_open;
                            }
                            cx.notify();
                        }),
                    ),
                );

        // 3. Optional slim icon-only overflow strip (shifts WebView cleanly with zero flicker)
        let overflow_bar = p.menu_open.then(|| {
            let mut viewports = row().gap_0p5().p_0p5().rounded_md().bg(rgb(0xf3f3f8));
            for (vp, id, glyph) in [
                (Viewport::Desktop, "vp-desktop", "monitor"),
                (Viewport::Tablet, "vp-tablet", "tablet"),
                (Viewport::Mobile, "vp-mobile", "smartphone"),
            ] {
                let selected = p.viewport == vp;
                viewports = viewports.child(
                    div()
                        .id(id)
                        .cursor_pointer()
                        .size(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .bg(if selected {
                            rgb(0xffffff)
                        } else {
                            rgb(0xf3f3f8)
                        })
                        .child(icon(glyph, if selected { ACCENT } else { MUTED }, 14.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_viewport(vp, window, cx);
                        })),
                );
            }
            let auto_on = p.auto_reload_enabled();
            let mut bar = row()
                .px_2()
                .py_1()
                .gap_1()
                .flex_none()
                .bg(rgb(0xfafafd))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(viewports)
                .child(div().flex_1())
                .child(
                    tool_icon_btn("browser-auto-reload", "refresh-cw", auto_on, false).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.qa {
                                let next = !p.auto_reload_enabled();
                                p.reload = Some(next);
                            }
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    tool_icon_btn("browser-external", "external-link", false, false).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.qa {
                                p.menu_open = false;
                            }
                            this.open_externally(cx);
                        }),
                    ),
                );
            #[cfg(all(debug_assertions, any(target_os = "macos", target_os = "windows")))]
            if has_native {
                bar = bar.child(
                    tool_icon_btn("browser-devtools", "code-xml", false, false).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.qa {
                                p.menu_open = false;
                                p.native_open_devtools();
                            }
                            cx.notify();
                            #[cfg(target_os = "macos")]
                            cx.spawn(async move |this, cx| {
                                for delay in [80, 250] {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(delay))
                                        .await;
                                    let _ = this.update(cx, |this, cx| {
                                        if let Some(p) = &this.qa {
                                            p.native_detach_devtools();
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                            .detach();
                        }),
                    ),
                );
            }
            bar
        });

        // 4. Assemble main Browser Workspace panel
        let mut panel = column()
            .w(px(current_width))
            .h_full()
            .flex_none()
            .bg(white())
            .border_l_1()
            .border_color(rgb(LINE))
            .when(overlay, |e| e.absolute().right_0().top_0().occlude())
            .child(tab_bar)
            .child(toolbar)
            .when_some(overflow_bar, |el, bar| el.child(bar));

        // Live agent check banner (when agent is capturing while user stays on live preview)
        if p.drawer != Drawer::Checks
            && let Some((label, _)) = &self.agent_frame
        {
            panel = panel.child(
                row()
                    .px_3()
                    .py_1()
                    .bg(rgb(PALE))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .flex_none()
                    .text_xs()
                    .child(Spinner::new().small().color(rgb(ACCENT).into()))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(rgb(INK))
                            .child(format!("Agent checking · {label}")),
                    )
                    .child(
                        Button::new("browser-view-live-check")
                            .small()
                            .ghost()
                            .label("View")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = &mut this.qa {
                                    p.show_checks();
                                }
                                cx.notify();
                            })),
                    ),
            );
        }

        // Inline error banner
        if let Some(error) = p.error.clone() {
            panel = panel.child(
                row()
                    .px_3()
                    .py_1p5()
                    .bg(rgb(CHECK_ERR_BG))
                    .border_b_1()
                    .border_color(rgb(0xfecaca))
                    .flex_none()
                    .text_xs()
                    .child(div().flex_1().text_color(rgb(CHECK_ERR_FG)).child(error))
                    .child(
                        div()
                            .id("browser-dismiss-err")
                            .cursor_pointer()
                            .child(icon("x", CHECK_ERR_FG, 12.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = &mut this.qa {
                                    p.error = None;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }

        // Main Workspace Body: Checks view OR Live Viewport (Native / Chrome / Empty)
        if p.drawer == Drawer::Checks {
            panel = panel.child(self.checks_view(p, &shots, current_width - 32., cx));
        } else {
            panel = panel.child(self.live_viewport(p, current_width, cx));
        }

        if overlay {
            return panel.into_any_element();
        }
        let divider = div()
            .id("browser-divider")
            .flex_none()
            .w(px(6.))
            .h_full()
            .cursor_col_resize()
            .hover(|s| s.bg(rgb(PALE)))
            .on_drag(Divider, |_, _, _, cx| cx.new(|_| Divider))
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<Divider>, window, cx| {
                if let Some(p) = &mut this.qa {
                    p.width = Some(f32::from(window.viewport_size().width - e.event.position.x));
                    cx.notify();
                }
            }));
        row()
            .gap_0()
            .h_full()
            .flex_none()
            .child(divider)
            .child(panel)
            .into_any_element()
    }

    fn live_viewport(&self, p: &Panel, current_width: f32, cx: &Context<Self>) -> AnyElement {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(view) = &p.native {
            return self.native_canvas(view, p);
        }

        if let Some(frame) = &p.frame {
            let bounds = Rc::new(Cell::new(Bounds::default()));
            let available = (current_width - 28.).max(260.);
            let ratio = viewport_ratio(p.viewport);
            let w = match p.viewport {
                Viewport::Desktop => available,
                Viewport::Tablet => available.min(560.),
                Viewport::Mobile => available.min(390.),
            };
            let h = w / ratio;
            let hover_bounds = bounds.clone();
            let notes = &self.chats[self.active].design_notes;

            let popup_el = p.chrome_popup.as_ref().map(|popup| {
                let card_w = (w - 16.).clamp(220., 300.);
                let card_h = 112.;
                let (badge, anchor_x, anchor_bottom, anchor_top, edit_id) = match popup {
                    ChromePopup::New { pick, .. } => {
                        let tmp = DesignNote {
                            target: p.target.clone(),
                            selector: pick.selector.clone(),
                            tag: pick.tag.clone(),
                            role: pick.role.clone(),
                            text: pick.text.clone(),
                            ..Default::default()
                        };
                        let label = match pick.line {
                            Some(line) => format!("{} · :{}", tmp.display_element(), line),
                            None => tmp.display_element(),
                        };
                        (
                            label,
                            pick.rect[0] * w,
                            (pick.rect[1] + pick.rect[3]) * h,
                            pick.rect[1] * h,
                            None,
                        )
                    }
                    ChromePopup::Edit {
                        id,
                        number,
                        header,
                        anchor,
                    } => (
                        format!("#{number} · {header}"),
                        anchor.0 * w,
                        anchor.1 * h + 22.,
                        anchor.1 * h,
                        Some(*id),
                    ),
                };
                let left = anchor_x.clamp(8., (w - card_w - 8.).max(8.));
                let top = if h - anchor_bottom >= card_h + 10. {
                    anchor_bottom + 6.
                } else {
                    (anchor_top - card_h - 6.).clamp(8., (h - card_h - 8.).max(8.))
                };

                column()
                    .id("chrome-note-popup")
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(card_w))
                    .p_2()
                    .gap_2()
                    .rounded_lg()
                    .bg(white())
                    .border_1()
                    .border_color(rgb(0xd5d4e3))
                    .shadow_md()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        row()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(rgb(PALE))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(ACCENT))
                                    .child(badge),
                            )
                            .child(
                                div()
                                    .id("chrome-popup-close")
                                    .cursor_pointer()
                                    .p_0p5()
                                    .rounded_sm()
                                    .hover(|s| s.bg(rgb(0xf2f2f8)))
                                    .child(icon("x", MUTED, 12.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(p) = &mut this.qa {
                                            p.chrome_popup = None;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .child(Input::new(&p.text).aria_label("Design note"))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if event.keystroke.key == "enter" {
                                    this.submit_chrome_popup(window, cx);
                                    cx.stop_propagation();
                                } else if event.keystroke.key == "escape" {
                                    if let Some(p) = &mut this.qa {
                                        p.chrome_popup = None;
                                    }
                                    cx.notify();
                                    cx.stop_propagation();
                                }
                            })),
                    )
                    .child(
                        row()
                            .justify_between()
                            .when_some(edit_id, |r, id| {
                                r.child(
                                    Button::new("chrome-popup-delete")
                                        .small()
                                        .ghost()
                                        .label("Delete")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_design_note(id, cx);
                                        })),
                                )
                            })
                            .when(edit_id.is_none(), |r| {
                                r.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child("Enter to add · Esc to cancel"),
                                )
                            })
                            .child(
                                row()
                                    .gap_1()
                                    .child(
                                        Button::new("chrome-popup-cancel")
                                            .small()
                                            .ghost()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(p) = &mut this.qa {
                                                    p.chrome_popup = None;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("chrome-popup-save")
                                            .small()
                                            .label(if edit_id.is_some() { "Save" } else { "Add" })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit_chrome_popup(window, cx);
                                            })),
                                    ),
                            ),
                    )
            });

            return column()
                .id("browser-chrome-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .bg(rgb(0xf4f4f8))
                .p_3()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("browser-chrome-frame")
                        .track_focus(&p.focus)
                        .relative()
                        .overflow_hidden()
                        .flex_none()
                        .w(px(w))
                        .h(px(h))
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(white())
                        .cursor_pointer()
                        .child(img(frame.clone()).size_full())
                        .when_some(
                            p.geometry.hover.filter(|_| p.mark),
                            |d, [x, y, width, height]| {
                                d.child(
                                    div()
                                        .absolute()
                                        .left(px(w * x))
                                        .top(px(h * y))
                                        .w(px(w * width))
                                        .h(px(h * height))
                                        .bg(rgba(0x6155cc22))
                                        .border_2()
                                        .border_color(rgb(ACCENT)),
                                )
                            },
                        )
                        .when_some(
                            match &p.chrome_popup {
                                Some(ChromePopup::New { pick, .. }) => Some(pick.rect),
                                _ => None,
                            },
                            |d, [x, y, width, height]| {
                                d.child(
                                    div()
                                        .absolute()
                                        .left(px(w * x))
                                        .top(px(h * y))
                                        .w(px(w * width))
                                        .h(px(h * height))
                                        .bg(rgba(0x6155cc22))
                                        .border_2()
                                        .border_color(rgb(ACCENT)),
                                )
                            },
                        )
                        .when(p.show_pins, |d| {
                            d.children(p.geometry.pins.iter().filter_map(|&(num, x, y)| {
                                let note = notes.get(num.checked_sub(1)?)?;
                                let note_id = note.id;
                                let header = note.display_element();
                                let comment = note.comment.clone();
                                Some(
                                    div()
                                        .id(("chrome-pin", num))
                                        .absolute()
                                        .left(px((x * w).min(w - 24.)))
                                        .top(px((y * h).min(h - 20.)))
                                        .bg(rgb(ACCENT))
                                        .hover(|s| s.bg(rgb(0x5146b8)))
                                        .text_color(white())
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .rounded_full()
                                        .border_1()
                                        .border_color(white())
                                        .px_1p5()
                                        .cursor_pointer()
                                        .child(num.to_string())
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                if let Some(p) = &mut this.qa {
                                                    p.chrome_popup = Some(ChromePopup::Edit {
                                                        id: note_id,
                                                        number: num,
                                                        header: header.clone(),
                                                        anchor: (x, y),
                                                    });
                                                    p.text.update(cx, |s, cx| {
                                                        s.set_value(comment.clone(), window, cx);
                                                        s.focus(window, cx);
                                                    });
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                )
                            }))
                        })
                        .when_some(popup_el, |d, popup| d.child(popup))
                        .child(track(bounds.clone()))
                        .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, _| {
                            if let Some(p) = this.qa.as_ref().filter(|p| p.mark)
                                && let Some(s) = &p.session
                            {
                                let area = hover_bounds.get();
                                s.overlay.send_modify(|state| {
                                    state.hover = Some((
                                        (e.position.x - area.origin.x) / area.size.width,
                                        (e.position.y - area.origin.y) / area.size.height,
                                    ))
                                });
                            }
                        }))
                        .on_hover(cx.listener(|this, inside: &bool, _, _| {
                            if !inside
                                && let Some(s) = this.qa.as_ref().and_then(|p| p.session.as_ref())
                            {
                                s.overlay.send_modify(|state| state.hover = None);
                            }
                        }))
                        .on_scroll(cx.listener(|this, e: &ScrollEvent, _, _| {
                            let Some(p) = this.qa.as_mut() else { return };
                            if p.chrome_popup.is_some() {
                                return;
                            }
                            let dy = f32::from(e.delta.pixel_delta(px(32.)).y);
                            let scroll = (-dy * 1.5).round() as i32;
                            if scroll != 0 {
                                p.dispatch(Action::Scroll(scroll));
                            }
                        }))
                        .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                            let Some(p) = this
                                .qa
                                .as_mut()
                                .filter(|p| !p.mark && p.chrome_popup.is_none())
                            else {
                                return;
                            };
                            let k = &e.keystroke;
                            if (k.modifiers.platform || k.modifiers.control)
                                && !k.modifiers.alt
                                && k.key.eq_ignore_ascii_case("v")
                            {
                                if let Some(text) =
                                    cx.read_from_clipboard().and_then(|item| item.text())
                                    && !text.is_empty()
                                {
                                    p.dispatch(Action::Type(text));
                                    cx.stop_propagation();
                                }
                                return;
                            }
                            if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
                                return;
                            }
                            match k.key.as_str() {
                                "backspace" => p.dispatch(Action::Backspace),
                                "enter" => p.dispatch(Action::Enter),
                                "tab" => p.dispatch(Action::Tab),
                                "space" => p.dispatch(Action::Type(" ".into())),
                                "pageup" => p.dispatch(Action::Scroll(-400)),
                                "pagedown" => p.dispatch(Action::Scroll(400)),
                                _ => {
                                    if let Some(text) = k
                                        .key_char
                                        .as_ref()
                                        .filter(|t| !t.chars().any(char::is_control))
                                    {
                                        p.dispatch(Action::Type(text.clone()));
                                    } else {
                                        return;
                                    }
                                }
                            }
                            cx.stop_propagation();
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                let area = bounds.get();
                                let x = (e.position.x - area.origin.x) / area.size.width;
                                let y = (e.position.y - area.origin.y) / area.size.height;
                                if let Some(p) = &mut this.qa {
                                    if p.chrome_popup.take().is_some() {
                                        cx.notify();
                                        return;
                                    }
                                    window.focus(&p.focus, cx);
                                    p.dispatch(if p.mark {
                                        Action::Inspect(x, y)
                                    } else {
                                        Action::Click(x, y)
                                    });
                                    cx.notify();
                                }
                            }),
                        ),
                )
                .child(div().text_xs().text_color(rgb(MUTED)).child(if p.mark {
                    "Click any element to add a note."
                } else {
                    "Click to interact · Scroll or type directly."
                }))
                .into_any_element();
        }

        if p.session.is_some() {
            return column()
                .flex_1()
                .w_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Spinner::new().small().color(rgb(ACCENT).into()))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Starting preview…"),
                )
                .into_any_element();
        }

        // Empty tab state
        let has_index = self.chats[self.active]
            .project
            .as_ref()
            .is_some_and(|root| root.join("index.html").is_file());
        column()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .p_6()
            .gap_3()
            .child(
                div()
                    .p_3()
                    .rounded_xl()
                    .bg(rgb(PALE))
                    .child(icon("globe", ACCENT, 22.)),
            )
            .child(
                column()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .child("Browser Workspace"),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child(
                        "Open a local dev server or project HTML file to preview and inspect.",
                    )),
            )
            .when(has_index, |el| {
                el.child(
                    Button::new("browser-quick-index")
                        .small()
                        .label("Open index.html")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_specific_target("index.html".into(), window, cx);
                        })),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Local only · Use trusted apps and test data."),
            )
            .into_any_element()
    }

    fn checks_view(
        &self,
        p: &Panel,
        shots: &[(&ImageFile, &crate::design_review::visual::Report)],
        available: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut body = column()
            .id("browser-checks-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .text_xs()
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .child("Visual Checks"),
                    )
                    .when(p.has_active_page(), |r| {
                        r.child(
                            Button::new("browser-back-to-page")
                                .small()
                                .ghost()
                                .label("Back to page")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(p) = &mut this.qa {
                                        p.drawer = Drawer::None;
                                        p.sync_pins(&this.chats[this.active].design_notes);
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            );
        if let Some((label, frame)) = &self.agent_frame {
            body = body.child(
                column()
                    .gap_2()
                    .p_2()
                    .rounded_lg()
                    .bg(rgb(0xfafafd))
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        row()
                            .gap_2()
                            .child(Spinner::new().small().color(rgb(ACCENT).into()))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(INK))
                                    .child(label.clone()),
                            ),
                    )
                    .child(
                        img(frame.clone())
                            .w_full()
                            .h(px(260.))
                            .flex_none()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }
        if shots.is_empty() && self.agent_frame.is_none() {
            return body
                .child(
                    column()
                        .p_4()
                        .rounded_lg()
                        .bg(rgb(0xfafafd))
                        .border_1()
                        .border_color(rgb(LINE))
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(INK))
                                .child("No visual checks yet"),
                        )
                        .child(div().text_color(rgb(MUTED)).child(
                            "Ask the agent in chat to check layout or responsiveness. Fresh captures and before/after diffs appear here.",
                        )),
                )
                .into_any_element();
        }
        if let Some(storage) = &self.storage
            && !shots.is_empty()
        {
            let index = shots
                .iter()
                .position(|(f, _)| Some(f.id()) == p.selected_check)
                .unwrap_or(0);
            let (file, report) = shots[index];
            let previous = shots[index + 1..].iter().find(|(other, r)| {
                r.target == report.target
                    && r.scenario == report.scenario
                    && file.width == other.width
                    && file.height == other.height
            });
            let ratio = file.width.max(1) as f32 / file.height.max(1) as f32;
            let w = available.max(240.).min(480. * ratio);
            let h = w / ratio;
            let mut compare = div()
                .relative()
                .self_center()
                .flex_none()
                .w(px(w))
                .h(px(h))
                .rounded_md()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(LINE))
                .child(img(storage.artifacts().path(file)).size_full());
            if let Some((before, _)) = previous {
                let bounds = Rc::new(Cell::new(Bounds::default()));
                compare = compare.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .w(px(w * p.split))
                        .overflow_hidden()
                        .border_r_2()
                        .border_color(rgb(ACCENT))
                        .child(
                            img(storage.artifacts().path(before))
                                .w(px(w))
                                .h(px(h))
                                .flex_none(),
                        ),
                );
                body = body.child(
                    div()
                        .text_color(rgb(MUTED))
                        .child("Before / After · drag across image to compare"),
                );
                body = body.child(
                    compare
                        .id("browser-check-split")
                        .cursor_col_resize()
                        .child(track(bounds.clone()))
                        .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                            if e.dragging()
                                && let Some(p) = &mut this.qa
                            {
                                let area = bounds.get();
                                p.split = ((e.position.x - area.origin.x) / area.size.width)
                                    .clamp(0., 1.);
                                cx.notify();
                            }
                        })),
                );
            } else {
                body = body.child(compare);
            }
            let (badge_bg, badge_fg) = match report.status() {
                "Passed" => (CHECK_OK_BG, CHECK_OK_FG),
                "Warning" => (CHECK_WARN_BG, CHECK_WARN_FG),
                _ => (CHECK_ERR_BG, CHECK_ERR_FG),
            };
            body = body.child(
                row()
                    .gap_2()
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(rgb(badge_bg))
                            .text_color(rgb(badge_fg))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(report.status()),
                    )
                    .child(div().text_color(rgb(MUTED)).child(format!(
                        "Overflow {}px · Broken {} · JS errors {} · Blocked {}{}",
                        report.overflow,
                        report.broken,
                        report.errors,
                        report.blocked,
                        if report.incomplete {
                            " · Incomplete"
                        } else {
                            ""
                        }
                    ))),
            );
            let mut list = column().gap_1();
            for (i, (f, r)) in shots.iter().enumerate() {
                let id = f.id();
                let (dot_color, selected) = (
                    match r.status() {
                        "Passed" => CHECK_OK_FG,
                        "Warning" => CHECK_WARN_FG,
                        _ => CHECK_ERR_FG,
                    },
                    index == i,
                );
                list = list.child(
                    row()
                        .id(("browser-check-shot", i))
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1p5()
                        .gap_2()
                        .bg(if selected { rgb(PALE) } else { rgb(0xfafafd) })
                        .hover(|s| s.bg(if selected { rgb(PALE) } else { rgb(0xf2f2f8) }))
                        .child(div().size(px(6.)).rounded_full().bg(rgb(dot_color)))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(rgb(INK))
                                .child(format!(
                                    "#{} · {} · {}×{} · {}",
                                    shots.len() - i,
                                    r.status(),
                                    f.width,
                                    f.height,
                                    r.target
                                )),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = &mut this.qa {
                                p.selected_check = Some(id);
                                cx.notify();
                            }
                        })),
                );
            }
            body = body.child(list);
        }
        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DesignNote, Viewport, chrome_pin_data, crop_chrome_snapshot, normalize_address,
        panel_width, tab_label,
    };

    #[test]
    fn divider_leaves_space_for_chat_and_sidebar() {
        assert_eq!(panel_width(980., false, Some(0.)), 440.);
        assert_eq!(panel_width(1280., true, Some(1200.)), 628.);
        assert_eq!(panel_width(1280., false, Some(600.)), 600.);
    }

    #[test]
    fn address_normalization_handles_bare_loopback_and_static_paths() {
        assert_eq!(
            normalize_address("localhost:5173/app"),
            "http://localhost:5173/app"
        );
        assert_eq!(normalize_address("127.0.0.1:8000"), "http://127.0.0.1:8000");
        assert_eq!(normalize_address("[::1]:3000"), "http://[::1]:3000");
        assert_eq!(
            normalize_address("https://localhost:8443"),
            "https://localhost:8443"
        );
        assert_eq!(normalize_address("index.html"), "index.html");
        assert_eq!(normalize_address("dist/index.html"), "dist/index.html");
        assert_eq!(normalize_address("localhost.html"), "localhost.html");
    }

    #[test]
    fn tab_labels_prefer_title_then_path_segment_then_host() {
        assert_eq!(tab_label("http://localhost:3000", "My App"), "My App");
        assert_eq!(
            tab_label("http://localhost:3000/dashboard", ""),
            "dashboard"
        );
        assert_eq!(tab_label("http://localhost:3000/", ""), "localhost");
        assert_eq!(tab_label("dist/landing.html", ""), "landing.html");
        assert_eq!(tab_label("", ""), "New tab");
    }

    #[test]
    fn chrome_pins_match_target_and_viewport() {
        let notes = vec![
            DesignNote {
                target: "index.html".into(),
                device: "desktop".into(),
                pin_selector: "#hero".into(),
                comment: "tighten spacing".into(),
                ..Default::default()
            },
            DesignNote {
                target: "index.html".into(),
                device: "mobile".into(),
                pin_selector: "#cta".into(),
                comment: "enlarge button".into(),
                ..Default::default()
            },
            DesignNote {
                target: "other.html".into(),
                device: "desktop".into(),
                pin_selector: "#nav".into(),
                comment: "hide item".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            chrome_pin_data("index.html", Viewport::Desktop, &notes),
            vec![(1, "#hero".into())]
        );
        assert_eq!(
            chrome_pin_data("index.html", Viewport::Mobile, &notes),
            vec![(2, "#cta".into())]
        );
        assert!(chrome_pin_data("index.html", Viewport::Tablet, &notes).is_empty());
    }

    #[test]
    fn chrome_snapshot_crops_element_with_padding() {
        let img = image::RgbaImage::from_pixel(400, 300, image::Rgba([240, 240, 250, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let cropped = crop_chrome_snapshot(&buf.into_inner(), [0.25, 0.25, 0.25, 0.2]).unwrap();
        let decoded = image::load_from_memory(&cropped).unwrap();
        assert!(decoded.width() >= 120 && decoded.width() <= 400);
        assert!(decoded.height() >= 64 && decoded.height() <= 300);
    }
}
