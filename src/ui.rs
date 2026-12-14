use std::path::PathBuf;

use gpui_kit::{
    component::input::{InputEvent, Textarea, TextareaState},
    prelude::FluentBuilder as _,
    *,
};
use tokio::sync::oneshot;

use crate::provider::Provider;
use crate::runtime::{self, Update};

const INK: u32 = 0x242532;
const MUTED: u32 = 0x6b7081;
const ACCENT: u32 = 0x6155cc;
const PALE: u32 = 0xebe9fc;
const LINE: u32 = 0xe5e6ec;

fn icon(name: &'static str, color: u32, width: f32) -> impl IntoElement {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(width))
        .text_color(rgb(color))
        .flex_none()
}

fn row() -> Div {
    div().flex().items_center().gap_2()
}

fn column() -> Div {
    div().flex().flex_col()
}

struct Turn {
    prompt: String,
    answer: String,
    notice: Option<String>,
}

#[derive(Default)]
struct Chat {
    history: Vec<loccle::AgentMessage>,
    project: Option<PathBuf>,
    turns: Vec<Turn>,
    draft: String,
    scroll: ScrollHandle,
}

impl Chat {
    fn title(&self) -> String {
        self.turns
            .first()
            .map(|t| {
                t.prompt
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(48)
                    .collect()
            })
            .unwrap_or_else(|| "New chat".into())
    }
}

struct Run {
    chat: usize,
    stop: Option<oneshot::Sender<()>>,
}

pub struct Desktop {
    provider: Provider,
    chats: Vec<Chat>,
    active: usize,
    run: Option<Run>,
    input: Entity<TextareaState>,
    error: Option<String>,
}

impl Desktop {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, provider: Provider) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Ask Loccle anything…")
                .auto_grow(2, 6)
                .submit_on_enter(true)
        });
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.send(window, cx);
            }
        })
        .detach();
        input.update(cx, |state, cx| state.focus(window, cx));
        Self {
            provider,
            chats: vec![Chat::default()],
            active: 0,
            run: None,
            input,
            error: None,
        }
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.chats[self.active].draft = self.input.read(cx).value().to_string();
        self.active = index;
        self.error = None;
        let draft = std::mem::take(&mut self.chats[index].draft);
        self.input.update(cx, |input, cx| {
            input.set_value(draft, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn new_chat(&mut self, project: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.chats.push(Chat {
            project,
            ..Default::default()
        });
        self.select(self.chats.len() - 1, window, cx);
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add Folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    let path = paths[0].clone();
                    cx.background_executor()
                        .spawn(async move {
                            path.canonicalize()
                                .and_then(|p| std::fs::read_dir(&p).map(|_| p))
                                .map_err(|e| e.to_string())
                        })
                        .await
                }
                Ok(Err(e)) => Err(e.to_string()),
                _ => return,
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(root) => {
                    if let Some(id) = this
                        .chats
                        .iter()
                        .rposition(|c| c.project.as_ref() == Some(&root))
                    {
                        this.select(id, window, cx);
                    } else {
                        this.new_chat(Some(root), window, cx);
                    }
                }
                Err(e) => {
                    this.error = Some(format!("Cannot open folder: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.input.read(cx).value().trim().to_owned();
        if prompt.is_empty() || self.run.is_some() {
            return;
        }
        let id = self.active;
        let chat = &mut self.chats[id];
        if chat.project.as_ref().is_some_and(|path| !path.is_dir()) {
            self.error = Some("Project folder unavailable.".into());
            cx.notify();
            return;
        }
        let (stop, events) =
            match runtime::start(self.provider.clone(), chat.history.clone(), prompt.clone()) {
                Ok(pair) => pair,
                Err(e) => {
                    self.error = Some(e.to_string());
                    cx.notify();
                    return;
                }
            };
        self.error = None;
        self.run = Some(Run {
            chat: id,
            stop: Some(stop),
        });
        chat.turns.push(Turn {
            prompt,
            answer: String::new(),
            notice: None,
        });
        chat.scroll.scroll_to_bottom();
        self.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                let event = events
                    .recv()
                    .await
                    .unwrap_or_else(|_| Update::Error("Worker disconnected".into()));
                let done = !matches!(event, Update::Text(_));
                if this
                    .update(cx, |this, cx| {
                        let chat = &mut this.chats[id];
                        let turn = chat.turns.last_mut().unwrap();
                        match event {
                            Update::Text(s) => turn.answer.push_str(&s),
                            Update::Stopped => turn.notice = Some("Stopped".into()),
                            Update::Error(e) => turn.notice = Some(e),
                            Update::Done(history) => chat.history = history,
                        }
                        if done {
                            this.run = None;
                        }
                        chat.scroll.scroll_to_bottom();
                        cx.notify();
                    })
                    .is_err()
                    || done
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn chat_row(&self, id: usize, cx: &Context<Self>) -> impl IntoElement {
        let active = self.active == id;
        row()
            .id(("chat", id))
            .cursor_pointer()
            .px_3()
            .py_2()
            .rounded_md()
            .when(active, |el| el.bg(rgb(PALE)).text_color(rgb(ACCENT)))
            .when(!active, |el| el.hover(|el| el.bg(rgb(0xeeeef3))))
            .child(icon(
                "message-circle",
                if active { ACCENT } else { MUTED },
                15.,
            ))
            .child(div().flex_1().truncate().child(self.chats[id].title()))
            .when(self.run.as_ref().is_some_and(|r| r.chat == id), |el| {
                el.child(div().size_2().rounded_full().bg(rgb(ACCENT)))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx)))
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let section = |name: &'static str| {
            div()
                .px_3()
                .mt_5()
                .mb_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(name)
        };
        let mut list = column()
            .id("sidebar")
            .overflow_y_scroll()
            .flex_1()
            .gap_1()
            .child(section("CHAT"));
        for (i, chat) in self.chats.iter().enumerate().rev() {
            if chat.project.is_none() {
                list = list.child(self.chat_row(i, cx));
            }
        }
        list = list.child(section("PROJECTS")).child(
            row()
                .id("add-folder")
                .cursor_pointer()
                .rounded_md()
                .px_3()
                .py_2()
                .hover(|e| e.bg(rgb(PALE)))
                .child(icon("folder-plus", ACCENT, 16.))
                .child("Add Folder")
                .on_click(cx.listener(|this, _, window, cx| this.add_folder(window, cx))),
        );
        let mut roots = std::collections::HashSet::new();
        for (i, chat) in self.chats.iter().enumerate() {
            let Some(path) = &chat.project else { continue };
            if !roots.insert(path) {
                continue;
            }
            let root = path.clone();
            list = list.child(
                row()
                    .id(("project", i))
                    .cursor_pointer()
                    .rounded_md()
                    .px_3()
                    .py_2()
                    .hover(|el| el.bg(rgb(PALE)))
                    .child(icon("folder", MUTED, 16.))
                    .child(
                        div().flex_1().truncate().child(
                            path.file_name()
                                .unwrap_or(path.as_os_str())
                                .to_string_lossy()
                                .to_string(),
                        ),
                    )
                    .child(icon("plus", MUTED, 15.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.new_chat(Some(root.clone()), window, cx)
                    })),
            );
            for (id, _) in self
                .chats
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, c)| c.project.as_ref() == Some(path))
            {
                list = list.child(div().pl_4().child(self.chat_row(id, cx)));
            }
        }
        column()
            .w(px(242.))
            .h_full()
            .flex_none()
            .bg(rgb(0xf7f7fa))
            .border_r_1()
            .border_color(rgb(LINE))
            .p_3()
            .child(
                row()
                    .px_3()
                    .py_3()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .child(icon("aperture", ACCENT, 26.))
                    .child("Loccle"),
            )
            .child(
                row()
                    .id("new-chat")
                    .cursor_pointer()
                    .mt_3()
                    .bg(gpui_kit::white())
                    .rounded_lg()
                    .px_3()
                    .py_2()
                    .border_1()
                    .border_color(rgb(LINE))
                    .hover(|el| el.border_color(rgb(ACCENT)))
                    .child(icon("square-pen", ACCENT, 16.))
                    .child("New chat")
                    .on_click(cx.listener(|this, _, window, cx| this.new_chat(None, window, cx))),
            )
            .child(list)
            .child(
                row()
                    .p_3()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(icon("monitor", MUTED, 15.))
                    .child("Session history · In memory"),
            )
    }

    fn composer(&self, cx: &Context<Self>) -> impl IntoElement {
        let busy = self.run.is_some();
        let other = self.run.as_ref().is_some_and(|run| run.chat != self.active);
        let action = if other {
            "View active chat"
        } else if busy {
            "Stop"
        } else {
            "Send"
        };
        column()
            .w_full()
            .max_w(px(760.))
            .px_6()
            .pb_5()
            .gap_2()
            .flex_none()
            .when_some(self.error.clone(), |el, e| {
                el.child(div().text_color(rgb(0xac3640)).child(e))
            })
            .child(
                column()
                    .gap_2()
                    .p_3()
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(0xd5d4e3))
                    .bg(white())
                    .shadow_sm()
                    .child(
                        Textarea::new(&self.input)
                            .appearance(false)
                            .aria_label("Message"),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(
                                row()
                                    .text_color(rgb(MUTED))
                                    .text_sm()
                                    .child(icon("sparkles", ACCENT, 16.))
                                    .child("General"),
                            )
                            .child(
                                row()
                                    .id("submit")
                                    .rounded_lg()
                                    .bg(rgb(ACCENT))
                                    .text_color(white())
                                    .px_3()
                                    .py_2()
                                    .cursor_pointer()
                                    .hover(|e| e.bg(rgb(0x5145b8)))
                                    .child(action)
                                    .child(icon(
                                        if busy && !other { "square" } else { "arrow-up" },
                                        0xffffff,
                                        16.,
                                    ))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(run) = &mut this.run {
                                            if run.chat != this.active {
                                                let id = run.chat;
                                                this.select(id, window, cx);
                                            } else if let Some(stop) = run.stop.take() {
                                                let _ = stop.send(());
                                            }
                                        } else {
                                            this.send(window, cx);
                                        }
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .text_center()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Enter to send   ·   Shift + Enter for a new line"),
            )
    }
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chat = &self.chats[self.active];
        let title = chat
            .project
            .as_ref()
            .map(|p| format!("{}  /  {}", p.display(), chat.title()))
            .unwrap_or_else(|| chat.title());
        let mut body = column()
            .id(("history", self.active))
            .overflow_y_scroll()
            .track_scroll(&chat.scroll)
            .flex_1()
            .w_full()
            .items_center()
            .py_6()
            .gap_6();
        if chat.turns.is_empty() {
            body = body
                .justify_center()
                .child(
                    div()
                        .p_4()
                        .rounded_2xl()
                        .bg(rgb(PALE))
                        .child(icon("aperture", ACCENT, 36.)),
                )
                .child(
                    column()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_3xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("How can I help?"),
                        )
                        .child(div().text_color(rgb(MUTED)).child(self.provider.hint())),
                );
        }
        for turn in &chat.turns {
            body = body.child(
                column()
                    .w_full()
                    .max_w(px(760.))
                    .px_6()
                    .gap_4()
                    .flex_none()
                    .text_base()
                    .child(
                        div().flex().justify_end().child(
                            div()
                                .max_w(relative(0.85))
                                .bg(rgb(0xf3f3f8))
                                .rounded_xl()
                                .px_4()
                                .py_3()
                                .child(turn.prompt.clone()),
                        ),
                    )
                    .child(
                        row()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(icon("aperture", ACCENT, 20.))
                            .child("Loccle"),
                    )
                    .child(turn.answer.clone())
                    .when_some(turn.notice.clone(), |e, n| {
                        e.child(div().text_sm().text_color(rgb(MUTED)).child(n))
                    }),
            );
        }
        div()
            .size_full()
            .flex()
            .bg(white())
            .text_color(rgb(INK))
            .text_sm()
            .child(self.sidebar(cx))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .child(
                        row()
                            .w_full()
                            .h_16()
                            .px_6()
                            .justify_between()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .flex_none()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(ACCENT))
                                    .bg(rgb(PALE))
                                    .rounded_full()
                                    .px_3()
                                    .py_1()
                                    .max_w(px(280.))
                                    .truncate()
                                    .child(self.provider.label().to_owned()),
                            ),
                    )
                    .child(body)
                    .child(self.composer(cx)),
            )
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::Desktop;
    use gpui_kit::{AppContext, WindowOptions};
    use std::time::Duration;

    #[test]
    #[ignore = "Requires a Linux desktop session"]
    fn streaming_stays_in_the_original_chat() {
        gpui_kit::application()
            .with_assets(gpui_kit::assets::AllAssets)
            .run(|cx| {
                gpui_kit::init(cx);
                let open = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    cx.new(|cx| Desktop::new(window, cx, crate::provider::Provider::Demo))
                });
                cx.spawn(async move |cx| {
                    let (window, desktop) = open.await.unwrap();
                    window
                        .update(cx, |_, window, cx| {
                            desktop.update(cx, |view, cx| {
                                view.input
                                    .update(cx, |input, cx| input.set_value("Preview", window, cx));
                                view.send(window, cx);
                                view.new_chat(None, window, cx);
                            });
                        })
                        .unwrap();
                    for _ in 0..100 {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        if desktop.read_with(cx, |view, _| view.run.is_none()) {
                            break;
                        }
                    }
                    desktop.read_with(cx, |view, _| {
                        assert!(view.run.is_none());
                        assert_eq!(view.active, 1);
                        assert!(view.chats[1].turns.is_empty());
                        assert!(view.chats[0].turns[0].answer.contains("Preview"));
                    });
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
    }
}
