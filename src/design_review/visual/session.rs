use super::*;
use async_channel::{Receiver, Sender};

pub enum Input {
    Click(f32, f32),
    Inspect(f32, f32),
    Scroll(i32),
    Type(String),
    Backspace,
    Enter,
    Tab,
    Reload,
    Refresh,
}

#[derive(Default, Clone)]
pub struct Overlay {
    pub hover: Option<(f32, f32)>,
    pub pins: Vec<(usize, String)>,
}

#[derive(Clone, Deserialize, Default, PartialEq)]
pub struct Geometry {
    pub hover: Option<[f32; 4]>,
    pub pins: Vec<(usize, f32, f32)>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ElementPick {
    pub pin_selector: String,
    pub selector: String,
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
    pub line: Option<usize>,
    /// Normalized [x, y, width, height] in viewport coordinates (0..=1).
    pub rect: [f32; 4],
}

pub struct Frame {
    pub jpeg: Vec<u8>,
    pub selection: Option<ElementPick>,
    pub geometry: Geometry,
}

pub struct Session {
    pub input: Sender<Input>,
    pub overlay: tokio::sync::watch::Sender<Overlay>,
    _stop: tokio_util::sync::DropGuard,
}

pub fn start(
    root: PathBuf,
    target: &str,
    viewport: Viewport,
) -> Result<(Session, Receiver<Result<Frame>>)> {
    let root = root.canonicalize()?;
    let url = super::super::resolve(&root, target)?;
    let (input, events) = async_channel::bounded(128);
    let (overlay, state) = tokio::sync::watch::channel(Overlay::default());
    let (frames, output) = async_channel::bounded(2);
    let stop = tokio_util::sync::CancellationToken::new();
    let guard = stop.clone().drop_guard();
    std::thread::Builder::new()
        .name("local-preview".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(Into::into)
                .and_then(|rt| {
                    rt.block_on(async {
                        tokio::select! {
                            _ = stop.cancelled() => Ok(()),
                            result = run(root, url, viewport, events, state, &frames) => result,
                        }
                    })
                });
            if let Err(e) = result {
                let _ = frames.send_blocking(Err(e));
            }
        })?;
    Ok((
        Session {
            input,
            overlay,
            _stop: guard,
        },
        output,
    ))
}

async fn run(
    root: PathBuf,
    url: Url,
    viewport: Viewport,
    events: Receiver<Input>,
    state: tokio::sync::watch::Receiver<Overlay>,
    frames: &Sender<Result<Frame>>,
) -> Result<()> {
    let timeout = crate::browser::default_timeout();
    let (mut page, _chrome, _profile) = tokio::time::timeout(timeout, launch(root, url)).await??;
    tokio::time::timeout(timeout, page.navigate(viewport)).await??;
    let mut previous: Option<(Vec<u8>, Geometry)> = None;
    loop {
        let event = tokio::select! {
            next = events.recv() => next?,
            _ = sleep(Duration::from_millis(150)) => Input::Refresh,
        };
        let mut selection = tokio::time::timeout(timeout, interact(&mut page, event)).await??;
        // Drain rapid typing before encoding another JPEG. Never skip a selection.
        for _ in 0..32 {
            if selection.is_some() {
                break;
            }
            let Ok(next) = events.try_recv() else { break };
            selection = tokio::time::timeout(timeout, interact(&mut page, next)).await??;
        }
        let overlay = state.borrow().clone();
        let geometry = tokio::time::timeout(timeout, locate(&mut page, &overlay)).await??;
        let jpeg = tokio::time::timeout(timeout, page.frame()).await??;
        if selection.is_none()
            && previous
                .as_ref()
                .is_some_and(|(bytes, rects)| bytes == &jpeg && rects == &geometry)
        {
            continue;
        }
        previous = Some((jpeg.clone(), geometry.clone()));
        frames
            .send(Ok(Frame {
                jpeg,
                selection,
                geometry,
            }))
            .await
            .map_err(|_| "Preview closed")?;
    }
}

async fn locate(page: &mut Page, overlay: &Overlay) -> Result<Geometry> {
    if overlay.hover.is_none() && overlay.pins.is_empty() {
        return Ok(Geometry::default());
    }
    let js = r#"((point,notes)=>{
        const w=innerWidth,h=innerHeight,pins=[];
        const el=point && document.elementFromPoint(point[0]*w,point[1]*h);
        const r=el?.getBoundingClientRect();
        for(const [id,css] of notes){
            try {
                const nodes=document.querySelectorAll(css);
                if(nodes.length!==1) continue;
                const b=nodes[0].getBoundingClientRect();
                if(b.width && b.height && b.bottom>0 && b.right>0 && b.top<h && b.left<w)
                    pins.push([id,Math.max(0,b.left/w),Math.max(0,b.top/h)]);
            } catch {}
        }
        return {hover:r?[r.left/w,r.top/h,r.width/w,r.height/h]:null,pins};
    })"#;
    let value = page
        .evaluate(&format!(
            "{js}({},{})",
            json!(overlay.hover),
            json!(overlay.pins)
        ))
        .await?;
    Ok(serde_json::from_value(value)?)
}

// A hint only: compiled templates and generated IDs need source inspection by the agent.
fn source_line(page: &Page, selector: &str) -> Option<usize> {
    let id = selector.strip_prefix('#')?;
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return None;
    }
    let path = page.url.to_file_path().ok()?.canonicalize().ok()?;
    if !path.starts_with(&page.root) || path.metadata().ok()?.len() > 2_000_000 {
        return None;
    }
    let html = std::fs::read_to_string(path).ok()?;
    let mut found = None;
    for quote in ['"', '\''] {
        for (i, _) in html.match_indices(&format!("id={quote}{id}{quote}")) {
            if html[..i].ends_with(char::is_whitespace) {
                if found.is_some() {
                    return None;
                }
                found = Some(1 + html[..i].matches('\n').count());
            }
        }
    }
    found
}

async fn interact(page: &mut Page, event: Input) -> Result<Option<ElementPick>> {
    let mut selection = None;
    match event {
        Input::Inspect(x, y) | Input::Click(x, y) => {
            let point = page
                .evaluate(&format!("[innerWidth*{x},innerHeight*{y}]"))
                .await?;
            let (x, y) = (
                point[0].as_f64().ok_or("Invalid x")?,
                point[1].as_f64().ok_or("Invalid y")?,
            );
            if matches!(event, Input::Inspect(..)) {
                let js = r#"((x,y)=>{
                    const el = document.elementFromPoint(x, y);
                    if (!el) return null;
                    const clean = (s, m) => (s || '').replace(/\s+/g, ' ').trim().slice(0, m);
                    const clsOf = node => {
                        const out = [];
                        for (const c of (node.classList || [])) {
                            if (!c || c.length > 40 || /[:/\[\]]/.test(c)) continue;
                            out.push(c);
                            if (out.length >= 6) break;
                        }
                        return out;
                    };
                    const pinPath = [];
                    for (let cur = el; cur; cur = cur.parentElement) {
                        const idx = cur.parentElement ? Array.from(cur.parentElement.children).indexOf(cur) + 1 : 1;
                        pinPath.unshift(':nth-child(' + idx + ')');
                    }
                    let selector = '';
                    if (el.id && document.querySelectorAll('#' + CSS.escape(el.id)).length === 1) {
                        selector = '#' + CSS.escape(el.id);
                    } else {
                        const parts = [];
                        let cur = el;
                        for (let d = 0; cur && cur.nodeType === 1 && d < 4; d++) {
                            if (cur.id) { parts.unshift('#' + CSS.escape(cur.id)); break; }
                            let seg = cur.localName;
                            const cls = clsOf(cur).slice(0, 2);
                            if (cls.length) seg += '.' + cls.map(c => CSS.escape(c)).join('.');
                            else if (cur.getAttribute?.('role')) seg += '[role="' + cur.getAttribute('role') + '"]';
                            if (cur.parentElement) {
                                const same = Array.from(cur.parentElement.children).filter(c => c.localName === cur.localName);
                                if (same.length > 1) seg += ':nth-of-type(' + (same.indexOf(cur) + 1) + ')';
                            }
                            parts.unshift(seg);
                            cur = cur.parentElement;
                        }
                        selector = parts.join(' > ').slice(0, 240);
                    }
                    const text = clean(el.innerText || el.getAttribute?.('aria-label') || el.getAttribute?.('placeholder') || el.getAttribute?.('alt') || el.value || '', 120);
                    const nearby = [];
                    const push = s => { const t = clean(s, 60); if (t && t !== text && !nearby.includes(t)) nearby.push(t); };
                    if (el.parentElement) {
                        for (const sib of el.parentElement.children) {
                            if (sib !== el) push(sib.innerText || sib.getAttribute?.('aria-label') || '');
                            if (nearby.length >= 4) break;
                        }
                    }
                    const r = el.getBoundingClientRect();
                    const w = Math.max(1, innerWidth), h = Math.max(1, innerHeight);
                    return {
                        pin_selector: pinPath.join(' > ').slice(0, 1024),
                        selector,
                        tag: el.localName || 'div',
                        role: clean(el.getAttribute?.('role') || '', 40) || null,
                        text: text || null,
                        classes: clsOf(el),
                        nearby_text: nearby.length ? nearby.join(' · ').slice(0, 180) : null,
                        rect: [Math.max(0, r.left / w), Math.max(0, r.top / h), Math.max(0, r.width / w), Math.max(0, r.height / h)]
                    };
                })"#;
                let value = page.evaluate(&format!("{js}({x},{y})")).await?;
                if let Ok(mut pick) = serde_json::from_value::<ElementPick>(value)
                    && !pick.pin_selector.is_empty()
                {
                    pick.line = source_line(page, &pick.selector);
                    selection = Some(pick);
                }
            } else {
                for kind in ["mousePressed", "mouseReleased"] {
                    page.call(
                        "Input.dispatchMouseEvent",
                        json!({"type":kind,"x":x,"y":y,"button":"left","clickCount":1}),
                    )
                    .await?;
                }
            }
        }
        Input::Scroll(delta) => {
            page.evaluate(&format!("window.scrollBy(0,{delta})"))
                .await?;
        }
        Input::Type(text) => {
            page.call("Input.insertText", json!({"text":text})).await?;
        }
        Input::Backspace => {
            for kind in ["rawKeyDown", "keyUp"] {
                page.call("Input.dispatchKeyEvent", json!({"type":kind,"key":"Backspace","code":"Backspace","windowsVirtualKeyCode":8})).await?;
            }
        }
        Input::Enter => {
            for kind in ["rawKeyDown", "keyUp"] {
                page.call("Input.dispatchKeyEvent", json!({"type":kind,"key":"Enter","code":"Enter","windowsVirtualKeyCode":13,"text":"\r"})).await?;
            }
        }
        Input::Tab => {
            for kind in ["rawKeyDown", "keyUp"] {
                page.call(
                    "Input.dispatchKeyEvent",
                    json!({"type":kind,"key":"Tab","code":"Tab","windowsVirtualKeyCode":9}),
                )
                .await?;
            }
        }
        Input::Reload => {
            page.call("Page.reload", json!({"ignoreCache":true}))
                .await?;
            // Pump Fetch during navigation; the old JS context may disappear.
            for _ in 0..80 {
                sleep(Duration::from_millis(50)).await;
                if page
                    .evaluate("document.readyState === 'complete'")
                    .await
                    .is_ok_and(|v| v == true)
                {
                    break;
                }
            }
        }
        Input::Refresh => {}
    }
    Ok(selection)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_live_frames_and_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("index.html");
        std::fs::write(&path,"<!doctype html><body style='height:2000px'><div id='item' style='margin-top:500px'>Test</div>").unwrap();
        let (session, frames) =
            start(tmp.path().to_owned(), "index.html", Viewport::Desktop).unwrap();
        session
            .overlay
            .send_modify(|state| state.pins.push((1, "#item".into())));
        let next = || async {
            tokio::time::timeout(Duration::from_secs(10), frames.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        };
        let first = next().await;
        session.input.send(Input::Scroll(300)).await.unwrap();
        let second = next().await;
        assert!(first.geometry.pins[0].2 > second.geometry.pins[0].2);
        std::fs::write(path, "<!doctype html><body style='background:red'>Updated").unwrap();
        session.input.send(Input::Reload).await.unwrap();
        let updated = next().await;
        assert!(updated.geometry.pins.is_empty());
        assert_ne!(updated.jpeg, second.jpeg);
    }

    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_embedded_session() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("index.html"),r#"<!doctype html><input id="who" style="position:fixed;inset:0;width:100%;height:100%">"#).unwrap();
        let url = super::super::super::resolve(&root, "index.html").unwrap();
        let (mut page, _chrome, _profile) = launch(root, url).await.unwrap();
        page.navigate(Viewport::Desktop).await.unwrap();
        let pick = interact(&mut page, Input::Inspect(0.5, 0.5))
            .await
            .unwrap()
            .expect("element pick");
        assert_eq!(pick.selector, "#who");
        assert_eq!(pick.line, Some(1));
        assert_eq!(pick.tag, "input");
        let geometry = locate(
            &mut page,
            &Overlay {
                hover: Some((0.5, 0.5)),
                pins: vec![(1, "#who".into()), (2, "[".into())],
            },
        )
        .await
        .unwrap();
        assert!(geometry.hover.is_some());
        assert_eq!(geometry.pins.len(), 1);
        let jpeg = page.frame().await.unwrap();
        assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 1280);
        interact(&mut page, Input::Click(0.5, 0.5)).await.unwrap();
        interact(&mut page, Input::Type("Demo!".into()))
            .await
            .unwrap();
        interact(&mut page, Input::Backspace).await.unwrap();
        assert_eq!(
            page.evaluate("document.querySelector('#who').value")
                .await
                .unwrap(),
            "Demo"
        );
    }
}
