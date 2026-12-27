use super::*;
use url::Url;
use wry::{
    WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

pub(super) enum Event {
    Page(String, bool),
    Title(String),
    Icon(Vec<u8>),
    Pick(String),
}

pub(super) fn ipc(message: &str) -> Option<Event> {
    use base64::Engine as _;
    if valid_selector(message) {
        return Some(Event::Pick(message.to_owned()));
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

pub(super) fn pin_data(target: &str, notes: &[String]) -> Vec<(usize, String)> {
    let Ok(mut url) = Url::parse(target) else {
        return vec![];
    };
    url.set_query(None);
    url.set_fragment(None);
    let prefix = format!("{url} (native) · CSS ");
    notes
        .iter()
        .enumerate()
        .filter_map(|(i, note)| {
            let (css, _) = note.strip_prefix(&prefix)?.split_once(": ")?;
            valid_selector(css).then(|| (i + 1, css.to_owned()))
        })
        .take(100)
        .collect()
}

pub(super) fn valid_selector(css: &str) -> bool {
    css.len() <= 1024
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

impl Panel {
    pub(super) fn has_native(&self) -> bool {
        self.native.is_some()
    }

    pub(super) fn native_pins(&self, notes: &[String]) {
        let Some(view) = &self.native else { return };
        let pins = if self.drawer == Drawer::Notes {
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
            self.selector = None;
            self.line = None;
        }
        true
    }

    #[cfg(debug_assertions)]
    pub(super) fn native_open_devtools(&self) {
        if let Some(view) = &self.native {
            view.open_devtools();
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
            panel.selector = None;
            panel.line = None;
            panel.error = None;
            cx.notify();
            return Ok(());
        }
        let origin = url.clone();
        let (tx, rx) = async_channel::bounded(8);
        let pick = tx.clone();
        let titles = tx.clone();
        let view = WebViewBuilder::new()
            .with_visible(false)
            .with_focused(false)
            .with_incognito(true)
            .with_url(url.as_str())
            .with_navigation_handler(move |next| permitted(&origin, &next))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_ipc_handler(move |request| {
                if let Some(event) = ipc(request.body()) {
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
        panel.selector = None;
        panel.line = None;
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
                        if let Event::Page(url, _) = next {
                            if tab.address.trim() == tab.target {
                                tab.address = url.clone();
                            }
                            tab.target = url;
                            tab.selector = None;
                            cx.notify();
                        }
                        return true;
                    }
                    let (next, finished) = match next {
                        Event::Page(url, finished) => (url, finished),
                        Event::Title(_) | Event::Icon(_) => unreachable!(),
                        Event::Pick(css) => {
                            if p.mark {
                                p.selector = Some(css);
                                p.line = None;
                                p.mark = false;
                                p.drawer = Drawer::Notes;
                                p.sync_pins(&this.chats[this.active].design_notes);
                                p.release_native_focus();
                                p.text.update(cx, |s, cx| s.focus(window, cx));
                                cx.notify();
                            }
                            return true;
                        }
                    };
                    p.mark = false;
                    p.selector = None;
                    p.line = None;
                    if p.address.read(cx).value().trim() == p.target && next != p.target {
                        p.set_target(next.clone(), window, cx);
                    }
                    p.target = next;
                    if finished {
                        p.sync_pins(&this.chats[this.active].design_notes);
                    }
                    cx.notify();
                    true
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
    use super::{Url, permitted};

    #[test]
    fn native_pins_only_include_matching_paths_and_valid_selectors() {
        let notes = vec![
            "http://localhost/other (native) · CSS :nth-child(1): other".into(),
            "http://localhost/cart (native) · CSS :nth-child(2): private text".into(),
            "http://localhost/cart (native) · CSS script: invalid".into(),
        ];
        assert_eq!(
            super::pin_data("http://localhost/cart?q=2#item", &notes),
            vec![(2, ":nth-child(2)".into())]
        );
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
