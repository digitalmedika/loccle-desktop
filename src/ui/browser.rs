use super::*;
use crate::browser::{BrowserActivity, BrowserStepStatus, action_label};

const STEP_OK_BG: u32 = 0xeaf8f2;
const STEP_OK_FG: u32 = 0x166534;
const STEP_ERR_BG: u32 = 0xffeeee;
const STEP_ERR_FG: u32 = 0x991b1b;

impl Desktop {
    pub(super) fn browser_controls(
        &self,
        _chat: &Chat,
        _cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.provider.is_configured() {
            return Some(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0xf6f6fa))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Configure a model with tool calling to use Browser."),
            );
        }
        if let Err(err) = crate::browser::detect_chrome() {
            return Some(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0xfff7ed))
                    .border_1()
                    .border_color(rgb(0xfed7aa))
                    .text_xs()
                    .text_color(rgb(0x9a3412))
                    .child(err),
            );
        }
        None
    }

    pub(super) fn browser_activity_group(
        &self,
        turn_index: usize,
        events: &[BrowserActivity],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut rejected = 0usize;
        let mut last_url: Option<&str> = None;

        for event in events {
            match event {
                BrowserActivity::Step(step) => {
                    match step.status {
                        BrowserStepStatus::Completed => completed += 1,
                        BrowserStepStatus::Failed => failed += 1,
                    }
                    if let Some(url) = step.url.as_deref() {
                        last_url = Some(url);
                    }
                }
                BrowserActivity::Rejected { .. } => rejected += 1,
            }
        }

        let mut parts = Vec::new();
        if completed > 0 {
            parts.push(format!(
                "{completed} browser {}",
                if completed == 1 { "step" } else { "steps" }
            ));
        }
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        if rejected > 0 {
            parts.push(format!("{rejected} rejected"));
        }
        if let Some(url) = last_url {
            let host_or_url = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| url.to_owned());
            parts.push(host_or_url);
        }
        let summary = if parts.is_empty() {
            format!("{} browser actions", events.len())
        } else {
            parts.join(" · ")
        };
        let has_failure = failed > 0;
        let expanded = self.expanded_browser_activity.contains(&turn_index);

        column()
            .gap_2()
            .child(
                row()
                    .id(SharedString::from(format!(
                        "toggle-browser-activity-{}-{turn_index}",
                        self.active
                    )))
                    .cursor_pointer()
                    .px_3()
                    .py_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(if expanded { rgb(ACCENT) } else { rgb(LINE) })
                    .bg(if expanded {
                        rgb(0xf6f5fe)
                    } else {
                        rgb(0xfafafd)
                    })
                    .hover(|h| h.bg(rgb(0xf2f2f8)))
                    .gap_2()
                    .text_xs()
                    .child(icon(
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        MUTED,
                        14.,
                    ))
                    .child(icon(
                        "globe",
                        if has_failure { STEP_ERR_FG } else { ACCENT },
                        13.,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if has_failure {
                                rgb(STEP_ERR_FG)
                            } else {
                                rgb(INK)
                            })
                            .child(summary),
                    )
                    .child(div().text_color(rgb(MUTED)).child(if expanded {
                        "Hide"
                    } else {
                        "Details"
                    }))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.expanded_browser_activity.remove(&turn_index) {
                            view.expanded_browser_activity.insert(turn_index);
                        }
                        cx.notify();
                    })),
            )
            .when(expanded, |group| {
                group.child(
                    column()
                        .gap_2()
                        .pl_3()
                        .border_l_2()
                        .border_color(rgb(LINE))
                        .children(events.iter().enumerate().map(|(ev_idx, activity)| {
                            self.browser_activity_card(turn_index, ev_idx, activity)
                        })),
                )
            })
    }

    fn browser_activity_card(
        &self,
        _turn_index: usize,
        _event_index: usize,
        activity: &BrowserActivity,
    ) -> impl IntoElement {
        match activity {
            BrowserActivity::Rejected { action, detail } => row()
                .p_2()
                .rounded_md()
                .bg(rgb(0xf6f6fa))
                .border_1()
                .border_color(rgb(LINE))
                .text_xs()
                .gap_2()
                .child(
                    div()
                        .px_1()
                        .rounded_sm()
                        .bg(rgb(0xe5e6ec))
                        .text_color(rgb(MUTED))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(action_label(action)),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(rgb(MUTED))
                        .child(format!("Rejected · {detail}")),
                )
                .into_any_element(),
            BrowserActivity::Step(step) => {
                let (badge_bg, badge_fg) = match step.status {
                    BrowserStepStatus::Completed => (STEP_OK_BG, STEP_OK_FG),
                    BrowserStepStatus::Failed => (STEP_ERR_BG, STEP_ERR_FG),
                };
                let screenshot_path = step
                    .screenshot
                    .as_ref()
                    .and_then(|file| self.storage.as_ref().map(|s| s.artifacts().path(file)));
                column()
                    .gap_1()
                    .p_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(white())
                    .text_xs()
                    .child(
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
                                    .child(action_label(&step.action)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(INK))
                                    .child(step.detail.clone()),
                            ),
                    )
                    .when_some(step.url.as_ref(), |card, url| {
                        let meta = match step.title.as_deref() {
                            Some(title) if !title.is_empty() => format!("{title} — {url}"),
                            _ => url.clone(),
                        };
                        card.child(
                            div()
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(meta),
                        )
                    })
                    .when_some(step.error.as_ref(), |card, err| {
                        card.child(
                            div()
                                .p_1p5()
                                .rounded_md()
                                .bg(rgb(STEP_ERR_BG))
                                .text_color(rgb(STEP_ERR_FG))
                                .child(err.clone()),
                        )
                    })
                    .when_some(screenshot_path, |card, path| {
                        card.child(
                            div()
                                .mt_1()
                                .w(px(320.))
                                .h(px(200.))
                                .rounded_md()
                                .overflow_hidden()
                                .border_1()
                                .border_color(rgb(LINE))
                                .bg(rgb(0xf3f3f8))
                                .child(img(path).size_full().object_fit(ObjectFit::Contain)),
                        )
                    })
                    .into_any_element()
            }
        }
    }
}
