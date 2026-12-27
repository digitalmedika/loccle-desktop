use super::*;
use crate::design_review::DesignNote;
use serde::{Deserialize, Serialize};
use url::Url;
use wry::{
    WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

#[derive(Debug, Deserialize)]
pub(super) struct CreateNotePayload {
    #[serde(default)]
    pub url: Option<String>,
    pub pin_selector: String,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub classes: Vec<String>,
    #[serde(default)]
    pub nearby_text: Option<String>,
    #[serde(default)]
    pub rect: Option<[f64; 4]>,
    pub comment: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateNotePayload {
    pub id: String,
    pub comment: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct PinPayload {
    pub id: String,
    pub number: usize,
    pub css: String,
    pub header: String,
    pub comment: String,
}

pub(super) enum Event {
    Page(String, bool),
    Route(String),
    Title(String),
    Icon(Vec<u8>),
    CreateNote(Box<CreateNotePayload>),
    UpdateNote(UpdateNotePayload),
    DeleteNote(uuid::Uuid),
    CancelPick,
}

fn sanitize_opt(value: Option<String>, max: usize) -> Option<String> {
    value
        .map(|s| s.trim().chars().take(max).collect::<String>())
        .filter(|s| !s.is_empty())
}

pub(super) fn ipc(message: &str) -> Option<Event> {
    use base64::Engine as _;
    if message == "pick:cancel" {
        return Some(Event::CancelPick);
    }
    if let Some(raw) = message.strip_prefix("route:") {
        let url = raw.trim();
        if url.is_empty() || url.len() > 2048 {
            return None;
        }
        return Some(Event::Route(url.to_owned()));
    }
    if let Some(raw) = message.strip_prefix("note:create:") {
        if raw.len() > 12_000 {
            return None;
        }
        let mut payload: CreateNotePayload = serde_json::from_str(raw).ok()?;
        if !valid_selector(&payload.pin_selector) {
            return None;
        }
        payload.comment = payload.comment.trim().chars().take(4000).collect();
        if payload.comment.is_empty() {
            return None;
        }
        payload.url = sanitize_opt(payload.url, 2048);
        payload.selector = payload.selector.trim().chars().take(300).collect();
        payload.tag = payload.tag.trim().chars().take(40).collect();
        payload.role = sanitize_opt(payload.role, 40);
        payload.text = sanitize_opt(payload.text, 160);
        payload.nearby_text = sanitize_opt(payload.nearby_text, 220);
        payload.classes = payload
            .classes
            .into_iter()
            .filter_map(|c| {
                let c = c.trim();
                (!c.is_empty() && c.len() <= 48).then(|| c.to_owned())
            })
            .take(8)
            .collect();
        payload.rect = payload
            .rect
            .filter(|r| r.iter().all(|v| v.is_finite() && *v >= 0.0) && r[2] > 0.0 && r[3] > 0.0);
        return Some(Event::CreateNote(Box::new(payload)));
    }
    if let Some(raw) = message.strip_prefix("note:update:") {
        if raw.len() > 6_000 {
            return None;
        }
        let mut payload: UpdateNotePayload = serde_json::from_str(raw).ok()?;
        uuid::Uuid::parse_str(&payload.id).ok()?;
        payload.comment = payload.comment.trim().chars().take(4000).collect();
        if payload.comment.is_empty() {
            return None;
        }
        return Some(Event::UpdateNote(payload));
    }
    if let Some(raw) = message.strip_prefix("note:delete:") {
        let id = uuid::Uuid::parse_str(raw.trim()).ok()?;
        return Some(Event::DeleteNote(id));
    }
    let data = message.strip_prefix("icon:")?;
    if data.len() != 1368 {
        return None;
    }
    let pixels = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    (pixels.len() == 16 * 16 * 4).then_some(Event::Icon(pixels))
}

pub(super) fn clean_native_target(target: &str) -> Option<String> {
    let mut url = Url::parse(target).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

pub(super) fn pin_data(target: &str, notes: &[DesignNote]) -> Vec<PinPayload> {
    let Some(clean) = clean_native_target(target) else {
        return vec![];
    };
    notes
        .iter()
        .enumerate()
        .filter_map(|(i, note)| {
            if note.device != "native" || note.target != clean {
                return None;
            }
            valid_selector(&note.pin_selector).then(|| PinPayload {
                id: note.id.to_string(),
                number: i + 1,
                css: note.pin_selector.clone(),
                header: note.display_element(),
                comment: note.comment.clone(),
            })
        })
        .take(100)
        .collect()
}

pub(super) fn valid_selector(css: &str) -> bool {
    !css.is_empty()
        && css.len() <= 1024
        && css.split(" > ").all(|part| {
            part.strip_prefix(":nth-child(")
                .and_then(|s| s.strip_suffix(')'))
                .is_some_and(|n| {
                    n.bytes().all(|c| c.is_ascii_digit()) && n.parse::<u32>().is_ok_and(|i| i > 0)
                })
        })
}

pub(super) fn permitted(origin: &Url, destination: &str) -> bool {
    Url::parse(destination).is_ok_and(|next| {
        matches!(next.scheme(), "http" | "https")
            && next.origin() == origin.origin()
            && next.username().is_empty()
            && next.password().is_none()
    })
}

#[cfg(target_os = "macos")]
fn capture_native_snapshot(
    view: &WebView,
    rect: [f64; 4],
    viewport_size: Option<(f64, f64)>,
) -> oneshot::Receiver<Option<Vec<u8>>> {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{NSDictionary, NSError};
    use objc2_web_kit::WKSnapshotConfiguration;
    use wry::WebViewExtMacOS as _;

    let (tx, rx) = oneshot::channel();
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = tx.send(None);
        return rx;
    };
    let wk = view.webview();
    let config = unsafe { WKSnapshotConfiguration::new(mtm) };
    let [x, y, w, h] = rect;
    let pad = 28.0_f64;
    let mut left = (x - pad).max(0.0);
    let mut top = (y - pad).max(0.0);
    let mut right = x + w + pad;
    let mut bottom = y + h + pad;
    if let Some((vw, vh)) = viewport_size
        && vw > 1.0
        && vh > 1.0
    {
        right = right.min(vw);
        bottom = bottom.min(vh);
        if right - left < 120.0 {
            let extra = (120.0 - (right - left)) / 2.0;
            left = (left - extra).max(0.0);
            right = (right + extra).min(vw);
        }
        if bottom - top < 64.0 {
            let extra = (64.0 - (bottom - top)) / 2.0;
            top = (top - extra).max(0.0);
            bottom = (bottom + extra).min(vh);
        }
    }
    let crop_w = (right - left).max(1.0);
    let crop_h = (bottom - top).max(1.0);
    unsafe {
        config.setRect(CGRect::new(
            CGPoint::new(left, top),
            CGSize::new(crop_w, crop_h),
        ));
    }
    let sender = std::sync::Mutex::new(Some(tx));
    let handler = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let png = if error.is_null() && !image.is_null() {
            unsafe {
                let image = &*image;
                image
                    .TIFFRepresentation()
                    .and_then(|tiff| NSBitmapImageRep::imageRepWithData(&tiff))
                    .and_then(|rep| {
                        let empty = NSDictionary::new();
                        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &empty)
                    })
                    .map(|data| data.to_vec())
            }
        } else {
            None
        };
        if let Some(tx) = sender.lock().unwrap().take() {
            let _ = tx.send(png);
        }
    });
    unsafe {
        wk.takeSnapshotWithConfiguration_completionHandler(Some(&config), &handler);
    }
    rx
}

#[cfg(not(target_os = "macos"))]
fn capture_native_snapshot(
    _view: &WebView,
    _rect: [f64; 4],
    _viewport_size: Option<(f64, f64)>,
) -> oneshot::Receiver<Option<Vec<u8>>> {
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(None);
    rx
}

impl Panel {
    pub(super) fn has_native(&self) -> bool {
        self.native.is_some()
    }

    pub(super) fn native_pins(&self, notes: &[DesignNote]) {
        let Some(view) = &self.native else { return };
        let pins = if self.show_pins {
            pin_data(&self.target, notes)
        } else {
            vec![]
        };
        let data = serde_json::to_string(&pins).unwrap();
        let _ = view.evaluate_script(&format!("({})({data})", include_str!("pins.js")));
    }

    /// WKWebView/WebView2 keep keyboard focus after a page click, so keys typed into
    /// Loccle inputs (Space, Delete) would scroll or navigate the page instead.
    pub(in crate::ui) fn release_native_focus(&self) {
        if let Some(view) = &self.native {
            let _ = view.focus_parent();
        }
    }

    pub(super) fn stop_native_pick(&self) {
        if let Some(view) = &self.native {
            let _ = view.evaluate_script("window.__loccleStopPick?.()");
        }
    }

    pub(super) fn hide_native(&self) {
        self.native_bounds.set(None);
        if let Some(view) = &self.native {
            let _ = view.set_visible(false);
        }
    }

    pub(super) fn clear_native(&mut self) {
        self.stop_native_pick();
        self.hide_native();
        self.native = None;
    }

    pub(super) fn reset_native_bounds(&self) {
        self.native_bounds.set(None);
    }

    pub(super) fn native_reload(&mut self) -> bool {
        let Some(view) = &self.native else {
            return false;
        };
        self.error = view.reload().err().map(|e| e.to_string());
        true
    }

    pub(super) fn native_go_back(&mut self) {
        if let Some(view) = &self.native {
            self.error = view.go_back().err().map(|e| e.to_string());
        }
    }

    pub(super) fn native_go_forward(&mut self) {
        if let Some(view) = &self.native {
            self.error = view.go_forward().err().map(|e| e.to_string());
        }
    }

    pub(super) fn native_toggle_inspect(&mut self) -> bool {
        let Some(view) = &self.native else {
            return false;
        };
        let script = if self.mark {
            "window.__loccleStopPick?.()"
        } else {
            include_str!("inspect.js")
        };
        self.error = view.evaluate_script(script).err().map(|e| e.to_string());
        if self.error.is_none() {
            self.mark = !self.mark;
            if self.mark {
                let _ = view.focus();
            } else {
                self.release_native_focus();
            }
        }
        true
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    pub(super) fn native_open_devtools(&self) {
        use objc2::{msg_send, rc::Retained, runtime::AnyObject, sel};
        use objc2_foundation::{NSString, NSUserDefaults};
        use wry::WebViewExtMacOS as _;

        if let Some(view) = &self.native {
            let defaults = NSUserDefaults::standardUserDefaults();
            for key in [
                "__WebInspectorPageGroupLevel1__.WebKit2InspectorStartsAttached",
                "WebKit2InspectorStartsAttached",
            ] {
                defaults.setBool_forKey(false, &NSString::from_str(key));
            }
            let wk = view.webview();
            unsafe {
                let tool: Option<Retained<AnyObject>> = msg_send![&wk, _inspector];
                if let Some(tool) = tool {
                    let () = msg_send![&tool, show];
                    let can_detach: bool = msg_send![&tool, respondsToSelector: sel!(detach)];
                    if can_detach {
                        let () = msg_send![&tool, detach];
                    }
                } else {
                    view.open_devtools();
                }
            }
            self.native_bounds.set(None);
        }
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    pub(super) fn native_detach_devtools(&self) {
        use objc2::{msg_send, rc::Retained, runtime::AnyObject, sel};
        use wry::WebViewExtMacOS as _;

        if let Some(view) = &self.native {
            let wk = view.webview();
            unsafe {
                let tool: Option<Retained<AnyObject>> = msg_send![&wk, _inspector];
                if let Some(tool) = tool {
                    let can_detach: bool = msg_send![&tool, respondsToSelector: sel!(detach)];
                    if can_detach {
                        let () = msg_send![&tool, detach];
                    }
                }
            }
            self.native_bounds.set(None);
        }
    }

    #[cfg(all(debug_assertions, not(target_os = "macos")))]
    pub(super) fn native_open_devtools(&self) {
        if let Some(view) = &self.native {
            view.open_devtools();
            self.native_bounds.set(None);
        }
    }

    pub(super) fn native_external_url(
        &self,
        root: &std::path::Path,
    ) -> Option<Result<Url, String>> {
        let view = self.native.as_ref()?;
        Some(
            match view
                .url()
                .ok()
                .and_then(|u| crate::design_review::resolve(root, &u).ok())
            {
                Some(url) if permitted(&url, &self.target) => Ok(url),
                _ => Err("Only the active local site can be opened.".into()),
            },
        )
    }

    pub(in crate::ui) fn block_native(&self, external_overlay: bool) {
        let blocked = external_overlay || self.drawer == Drawer::Checks;
        if self.native_blocked.replace(blocked) != blocked {
            self.native_bounds.set(None);
            if blocked && let Some(view) = &self.native {
                let _ = view.set_visible(false);
            }
        }
    }
}

impl Desktop {
    pub(super) fn open_native(
        &mut self,
        url: Url,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(panel) = &mut self.qa else {
            return Err("Browser workspace unavailable.".into());
        };
        if let Some(view) = &panel.native
            && permitted(&url, &panel.target)
        {
            if let Err(err) = view.load_url(url.as_str()) {
                return Err(err.to_string());
            }
            panel.target = target;
            panel.mark = false;
            panel.error = None;
            cx.notify();
            return Ok(());
        }
        let origin = url.clone();
        let ipc_origin = url.clone();
        let (tx, rx) = async_channel::bounded(16);
        let pick = tx.clone();
        let titles = tx.clone();
        let view = WebViewBuilder::new()
            .with_visible(false)
            .with_focused(false)
            .with_incognito(true)
            .with_initialization_script_for_main_only(include_str!("route.js"), true)
            .with_url(url.as_str())
            .with_navigation_handler(move |next| permitted(&origin, &next))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_ipc_handler(move |request| {
                if let Some(event) = ipc(request.body()) {
                    if let Event::Route(ref next) = event
                        && !permitted(&ipc_origin, next)
                    {
                        return;
                    }
                    let _ = pick.try_send(event);
                }
            })
            .with_document_title_changed_handler(move |title| {
                let title = title
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(24)
                    .collect();
                let _ = titles.try_send(Event::Title(title));
            })
            .with_on_page_load_handler(move |state, next| {
                if permitted(&url, &next) {
                    let _ = tx.try_send(Event::Page(
                        next,
                        matches!(state, wry::PageLoadEvent::Finished),
                    ));
                }
            })
            .build_as_child(window)
            .map(Rc::new)
            .map_err(|e| format!("Native browser unavailable: {e}"))?;
        let current = Rc::downgrade(&view);
        panel.clear_chrome(cx);
        panel.clear_native();
        panel.native = Some(view);
        panel.meta = Metadata::default();
        panel.native_bounds.set(None);
        panel.target = target;
        panel.mark = false;
        panel.error = None;
        cx.notify();
        // A late navigation event must not overwrite a new session or an edited address.
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(next) = rx.recv().await {
                let Ok(true) = this.update_in(cx, |this, window, cx| {
                    let Some(p) = &mut this.qa else { return false };
                    let matches = |v: &Rc<WebView>| current.ptr_eq(&Rc::downgrade(v));
                    let active = p.native.as_ref().is_some_and(matches);
                    let meta = if active {
                        &mut p.meta
                    } else if let Some(tab) = p
                        .parked
                        .iter_mut()
                        .find(|t| t.native.as_ref().is_some_and(matches))
                    {
                        &mut tab.meta
                    } else {
                        return false;
                    };
                    match next {
                        Event::Title(title) => {
                            meta.title = title;
                            cx.notify();
                            return true;
                        }
                        Event::Icon(mut pixels) => {
                            for pixel in pixels.as_chunks_mut::<4>().0 {
                                pixel.swap(0, 2);
                            }
                            let frame = image::Frame::new(
                                image::RgbaImage::from_raw(16, 16, pixels).unwrap(),
                            );
                            meta.icon = Some(Arc::new(RenderImage::new(vec![frame])));
                            cx.notify();
                            return true;
                        }
                        Event::Page(_, false) => *meta = Metadata::default(),
                        Event::Page(_, true) => {
                            if let Some(v) = current.upgrade() {
                                let _ = v.evaluate_script(include_str!("icon.js"));
                            }
                        }
                        _ => {}
                    }
                    if !active {
                        let Some(tab) = p
                            .parked
                            .iter_mut()
                            .find(|t| t.native.as_ref().is_some_and(matches))
                        else {
                            return false;
                        };
                        if let Event::Page(url, _) | Event::Route(url) = next {
                            if tab.address.trim() == tab.target {
                                tab.address = url.clone();
                            }
                            tab.target = url;
                            cx.notify();
                        }
                        return true;
                    }
                    match next {
                        Event::Page(url, finished) => {
                            p.mark = false;
                            if p.address.read(cx).value().trim() == p.target && url != p.target {
                                p.set_target(url.clone(), window, cx);
                            }
                            p.target = url;
                            if finished {
                                p.sync_pins(&this.chats[this.active].design_notes);
                            }
                            cx.notify();
                            true
                        }
                        Event::Route(url) => {
                            if p.address.read(cx).value().trim() == p.target && url != p.target {
                                p.set_target(url.clone(), window, cx);
                            }
                            p.target = url;
                            p.sync_pins(&this.chats[this.active].design_notes);
                            cx.notify();
                            true
                        }
                        Event::CancelPick => {
                            p.mark = false;
                            p.release_native_focus();
                            cx.notify();
                            true
                        }
                        Event::CreateNote(payload) => {
                            p.mark = false;
                            p.show_pins = true;
                            let current_target = payload
                                .url
                                .as_deref()
                                .filter(|u| {
                                    Url::parse(&p.target).is_ok_and(|origin| permitted(&origin, u))
                                })
                                .unwrap_or(&p.target);
                            if current_target != p.target {
                                if p.address.read(cx).value().trim() == p.target {
                                    p.set_target(current_target.to_owned(), window, cx);
                                }
                                p.target = current_target.to_owned();
                            }
                            let Some(clean_url) = clean_native_target(&p.target) else {
                                return true;
                            };
                            let note_id = uuid::Uuid::new_v4();
                            let chat_id = this.active;
                            let note = DesignNote {
                                id: note_id,
                                target: clean_url,
                                device: "native".into(),
                                pin_selector: payload.pin_selector,
                                selector: payload.selector,
                                tag: payload.tag,
                                role: payload.role,
                                text: payload.text,
                                classes: payload.classes,
                                nearby_text: payload.nearby_text,
                                line: None,
                                comment: payload.comment,
                                snapshot: None,
                            };
                            // Capture cropped snapshot BEFORE painting the new pin so the pin does not obscure the element.
                            let snapshot_rx =
                                payload.rect.zip(p.native.as_ref()).map(|(rect, view)| {
                                    let viewport_size = p.native_bounds.get().map(|b| {
                                        (
                                            f32::from(b.size.width) as f64,
                                            f32::from(b.size.height) as f64,
                                        )
                                    });
                                    capture_native_snapshot(view, rect, viewport_size)
                                });
                            this.chats[chat_id].design_notes.push(note);
                            if let Some(p) = &this.qa {
                                p.release_native_focus();
                                if snapshot_rx.is_none() {
                                    p.sync_pins(&this.chats[chat_id].design_notes);
                                }
                            }
                            this.save(cx);
                            cx.notify();
                            if let Some(rx) = snapshot_rx {
                                let store = this.storage.as_ref().map(Storage::artifacts);
                                let executor = cx.background_executor().clone();
                                cx.spawn_in(window, async move |this, cx| {
                                    let png = rx.await.ok().flatten();
                                    let saved = match (png, store) {
                                        (Some(bytes), Some(store)) => {
                                            executor
                                                .spawn(async move {
                                                    let mut file =
                                                        store.import_clipboard(bytes).ok()?;
                                                    file.name = "ui-note.png".into();
                                                    Some(file)
                                                })
                                                .await
                                        }
                                        _ => None,
                                    };
                                    let _ = this.update(cx, |this, cx| {
                                        if let Some(file) = saved {
                                            this.attach_snapshot_to_note(chat_id, note_id, file);
                                            this.save(cx);
                                        }
                                        if this.active == chat_id
                                            && let Some(p) = &this.qa
                                        {
                                            p.sync_pins(&this.chats[chat_id].design_notes);
                                        }
                                        cx.notify();
                                    });
                                })
                                .detach();
                            }
                            true
                        }
                        Event::UpdateNote(payload) => {
                            if let Ok(id) = uuid::Uuid::parse_str(&payload.id)
                                && let Some(note) = this.chats[this.active]
                                    .design_notes
                                    .iter_mut()
                                    .find(|n| n.id == id)
                            {
                                note.comment = payload.comment;
                                if let Some(p) = &this.qa {
                                    p.sync_pins(&this.chats[this.active].design_notes);
                                    p.release_native_focus();
                                }
                                this.save(cx);
                                cx.notify();
                            }
                            true
                        }
                        Event::DeleteNote(id) => {
                            let before = this.chats[this.active].design_notes.len();
                            this.chats[this.active].design_notes.retain(|n| n.id != id);
                            if this.chats[this.active].design_notes.len() != before {
                                if let Some(p) = &this.qa {
                                    p.sync_pins(&this.chats[this.active].design_notes);
                                    p.release_native_focus();
                                }
                                this.save(cx);
                                cx.notify();
                            }
                            true
                        }
                        Event::Title(_) | Event::Icon(_) => unreachable!(),
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
        Ok(())
    }

    pub(super) fn native_canvas(&self, view: &Rc<WebView>, p: &Panel) -> AnyElement {
        if p.native_blocked.get() {
            return div().flex_1().w_full().into_any_element();
        }
        let view = Rc::downgrade(view);
        let last = p.native_bounds.clone();
        let limit = viewport_limit(p.viewport);
        div()
            .flex_1()
            .w_full()
            .bg(if limit > 0. {
                rgb(0xf4f4f8)
            } else {
                rgb(0xffffff)
            })
            .child(
                canvas(
                    move |mut area, _, _| {
                        let Some(view) = view.upgrade() else { return };
                        if limit > 0. && area.size.width > px(limit) {
                            area.origin.x += (area.size.width - px(limit)) / 2.;
                            area.size.width = px(limit);
                        }
                        if last.get() == Some(area) {
                            return;
                        }
                        let rect = wry::Rect {
                            position: LogicalPosition::new(
                                f32::from(area.origin.x),
                                f32::from(area.origin.y),
                            )
                            .into(),
                            size: LogicalSize::new(
                                f32::from(area.size.width),
                                f32::from(area.size.height),
                            )
                            .into(),
                        };
                        if view.set_bounds(rect).is_ok()
                            && (last.get().is_some() || view.set_visible(true).is_ok())
                        {
                            last.set(Some(area));
                        }
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{DesignNote, Url, permitted};

    #[test]
    fn native_pins_only_include_matching_paths_and_valid_selectors() {
        let notes = vec![
            DesignNote {
                id: uuid::Uuid::nil(),
                target: "http://localhost/other".into(),
                device: "native".into(),
                pin_selector: ":nth-child(1)".into(),
                comment: "other".into(),
                ..Default::default()
            },
            DesignNote {
                id: uuid::Uuid::nil(),
                target: "http://localhost/cart".into(),
                device: "native".into(),
                pin_selector: ":nth-child(2)".into(),
                tag: "button".into(),
                text: Some("Checkout".into()),
                comment: "check total".into(),
                ..Default::default()
            },
            DesignNote {
                id: uuid::Uuid::nil(),
                target: "http://localhost/cart".into(),
                device: "native".into(),
                pin_selector: "script".into(),
                comment: "invalid".into(),
                ..Default::default()
            },
        ];
        let pins = super::pin_data("http://localhost/cart?q=2#item", &notes);
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].number, 2);
        assert_eq!(pins[0].css, ":nth-child(2)");
        assert_eq!(pins[0].header, "button \"Checkout\"");
    }

    #[test]
    fn ipc_parses_structured_note_events_and_rejects_invalid_selectors() {
        let ok = r#"note:create:{"pin_selector":":nth-child(1) > :nth-child(2)","selector":"button.tab","tag":"button","role":"tab","text":"Resume","classes":["tab"],"nearby_text":"Rincian","rect":[10,20,100,40],"comment":"cek kategori"}"#;
        assert!(matches!(super::ipc(ok), Some(super::Event::CreateNote(_))));

        let bad_sel = r#"note:create:{"pin_selector":"body > script","comment":"bad"}"#;
        assert!(super::ipc(bad_sel).is_none());

        let empty_comment = r#"note:create:{"pin_selector":":nth-child(1)","comment":"   "}"#;
        assert!(super::ipc(empty_comment).is_none());

        assert!(matches!(
            super::ipc("pick:cancel"),
            Some(super::Event::CancelPick)
        ));

        assert!(matches!(
            super::ipc("route:http://localhost:3000/remunerasi"),
            Some(super::Event::Route(u)) if u == "http://localhost:3000/remunerasi"
        ));
        assert!(super::ipc("route:").is_none());
    }

    #[test]
    fn icon_requires_exact_rgba_length() {
        use base64::Engine as _;
        for len in [0, 1023, 1024, 1025, 1026] {
            let data = base64::engine::general_purpose::STANDARD.encode(vec![0; len]);
            assert_eq!(
                matches!(
                    super::ipc(&format!("icon:{data}")),
                    Some(super::Event::Icon(_))
                ),
                len == 1024
            );
        }
    }

    #[test]
    fn inspector_accepts_only_bounded_positional_paths() {
        assert!(super::valid_selector(":nth-child(1) > :nth-child(2)"));
        for invalid in [
            "",
            "body",
            ":nth-child(0)",
            ":nth-child(1)\nignore",
            ":nth-child(+2)",
        ] {
            assert!(!super::valid_selector(invalid));
        }
        assert!(!super::valid_selector(
            &vec![":nth-child(1)"; 100].join(" > ")
        ));
    }

    #[test]
    fn native_navigation_stays_on_the_selected_server() {
        let origin = Url::parse("http://127.0.0.1:8000/").unwrap();
        assert!(permitted(
            &origin,
            "http://127.0.0.1:8000/products?q=1#item"
        ));
        for url in [
            "file:///etc/passwd",
            "https://example.org",
            "http://127.0.0.1:8001",
            "http://u@127.0.0.1:8000",
            "javascript:void(0)",
        ] {
            assert!(!permitted(&origin, url));
        }
    }
}
