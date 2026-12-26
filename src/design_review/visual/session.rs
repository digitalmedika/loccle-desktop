use super::*;
use async_channel::{Receiver, Sender};

pub enum Input {
    Click(f32, f32),
    Inspect(f32, f32),
    Scroll(i32),
    Type(String),
    Refresh,
}

pub type Frame = (Vec<u8>, Option<String>);

pub struct Session {
    pub input: Sender<Input>,
    _stop: tokio_util::sync::DropGuard,
}

pub fn start(
    root: PathBuf,
    target: &str,
    mobile: bool,
) -> Result<(Session, Receiver<Result<Frame>>)> {
    let root = root.canonicalize()?;
    let url = super::super::resolve(&root, target)?;
    let (input, events) = async_channel::bounded(4);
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
                            result = run(root,url,mobile,events,&frames) => result,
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
            _stop: guard,
        },
        output,
    ))
}

async fn run(
    root: PathBuf,
    url: Url,
    mobile: bool,
    events: Receiver<Input>,
    frames: &Sender<Result<Frame>>,
) -> Result<()> {
    let timeout = crate::browser::default_timeout();
    let (mut page, _chrome, _profile) = tokio::time::timeout(timeout, launch(root, url)).await??;
    tokio::time::timeout(
        timeout,
        page.navigate(if mobile {
            Viewport::Mobile
        } else {
            Viewport::Desktop
        }),
    )
    .await??;
    let mut event = Input::Refresh;
    loop {
        let frame = tokio::time::timeout(timeout, interact(&mut page, event)).await??;
        frames.send(Ok(frame)).await.map_err(|_| "Preview closed")?;
        // Pump CDP while idle so Fetch interception does not stall deferred resources.
        event = loop {
            tokio::select! {
                next = events.recv() => break next?,
                _ = sleep(Duration::from_millis(250)) => {
                    tokio::time::timeout(timeout,page.call("Runtime.getHeapUsage",json!({}))).await??;
                }
            }
        };
    }
}

async fn interact(page: &mut Page, event: Input) -> Result<Frame> {
    let mut selector = None;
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
                    let el=document.elementFromPoint(x,y), path=[];
                    while(el){
                        if(el.id && document.querySelectorAll('#'+CSS.escape(el.id)).length===1){
                            path.unshift('#'+CSS.escape(el.id)); break;
                        }
                        const index=el.parentElement ? Array.from(el.parentElement.children).indexOf(el)+1 : 1;
                        path.unshift(CSS.escape(el.localName)+':nth-child('+index+')');
                        el=el.parentElement;
                    }
                    return path.join(' > ');
                })"#;
                let value = page.evaluate(&format!("{js}({x},{y})")).await?;
                selector = value
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() < 1024)
                    .map(str::to_owned);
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
        Input::Refresh => {}
    }
    page.evaluate("new Promise(resolve=>setTimeout(resolve,180))")
        .await?;
    Ok((page.frame().await?, selector))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_embedded_session() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("index.html"),r#"<!doctype html><input id="who" style="position:fixed;inset:0;width:100%;height:100%">"#).unwrap();
        let url = super::super::super::resolve(&root, "index.html").unwrap();
        let (mut page, _chrome, _profile) = launch(root, url).await.unwrap();
        page.navigate(Viewport::Desktop).await.unwrap();
        let (jpeg, selector) = interact(&mut page, Input::Inspect(0.5, 0.5)).await.unwrap();
        assert_eq!(selector.as_deref(), Some("#who"));
        assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 1280);
        interact(&mut page, Input::Click(0.5, 0.5)).await.unwrap();
        interact(&mut page, Input::Type("Demo".into()))
            .await
            .unwrap();
        assert_eq!(
            page.evaluate("document.querySelector('#who').value")
                .await
                .unwrap(),
            "Demo"
        );
    }
}
