use super::*;
use crate::office::{Input as Document, Output};

impl Desktop {
    pub(super) fn pick_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.storage.as_ref().map(Storage::office) else {
            self.error = Some("Office needs workspace storage.".into());
            cx.notify();
            return;
        };
        let id = self.active;
        let excel = self.chats[id].skill == Skill::Excel;
        self.importing = Some(id);
        self.error = None;
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Attach document".into()),
        });
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = match choice.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    cx.background_executor()
                        .spawn(async move {
                            store
                                .import(&paths[0], excel)
                                .map(Some)
                                .map_err(|e| e.to_string())
                        })
                        .await
                }
                Ok(Err(e)) => Err(e.to_string()),
                _ => Ok(None),
            };
            let _ = view.update_in(cx, |view, _, cx| {
                view.importing = None;
                let chat = &mut view.chats[id];
                match result {
                    Ok(Some(doc)) => {
                        chat.document = Some(doc);
                        chat.artifact_notice = None;
                        view.save(cx);
                    }
                    Ok(None) => {}
                    Err(error) => chat.artifact_notice = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn office_controls(
        &self,
        chat: &Chat,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let excel = chat.skill == Skill::Excel;
        let input = chat.document.as_ref().filter(|i| i.excel == excel);
        let configured = self.provider.is_configured();
        let destination = self.provider.destination().to_owned();
        if input.is_none() && configured {
            return None;
        }
        Some(
            column()
                .gap_1()
                .when_some(input, |panel, input| {
                    let doc_icon = if excel {
                        "file-spreadsheet"
                    } else {
                        "file-text"
                    };
                    panel.child(
                        row()
                            .px_2()
                            .py_1()
                            .rounded_lg()
                            .bg(rgb(0xf6f6fa))
                            .border_1()
                            .border_color(rgb(LINE))
                            .text_xs()
                            .child(icon(doc_icon, ACCENT, 14.))
                            .child(div().truncate().flex_1().child(input.name.clone()))
                            .child(
                                div()
                                    .id("remove-document")
                                    .cursor_pointer()
                                    .p_1()
                                    .rounded_md()
                                    .hover(|e| e.bg(rgb(0xe8e8f0)))
                                    .child(icon("x", MUTED, 13.))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.chats[view.active].document = None;
                                        view.save(cx);
                                    })),
                            ),
                    )
                })
                .when(configured, |panel| {
                    let warning = if destination.starts_with("http:") {
                        " (unencrypted HTTP)"
                    } else {
                        ""
                    };
                    panel.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("Destination · {destination}{warning}")),
                    )
                })
                .when(!configured, |panel| {
                    panel.child(
                        div().text_xs().text_color(rgb(MUTED)).child(
                            "Configure a model with tool calling to inspect or edit documents.",
                        ),
                    )
                })
                .when_some(input, |panel, input| {
                    let text = if let Some(summary) = input.preview["summary"].as_str() {
                        summary.to_owned()
                    } else {
                        input.preview["rows"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|r| {
                                format!(
                                    "{}   {}{}",
                                    r[0].as_str().unwrap_or_default(),
                                    r[1].as_str().unwrap_or_default(),
                                    if r[2] == false { "  (read only)" } else { "" }
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    panel
                        .when(input.preview["truncated"] == true, |panel| {
                            panel.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("Partial preview · remaining content excluded"),
                            )
                        })
                        .child(
                            div()
                                .id(("office-preview", self.active))
                                .max_h(px(105.))
                                .overflow_y_scroll()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(LINE))
                                .bg(rgb(0xf6f6fa))
                                .p_2()
                                .text_xs()
                                .child(text),
                        )
                }),
        )
    }

    pub(super) fn report_button(&self, index: usize, cx: &Context<Self>) -> impl IntoElement {
        Button::new(format!("report-{index}"))
            .ghost()
            .label("Use answer in Word")
            .disabled(self.run.is_some() || self.importing.is_some())
            .on_click(cx.listener(move |view, _, _, cx| {
                let chat = &mut view.chats[view.active];
                let answer = chat.turns[index].answer();
                if answer.chars().count() > 10000 {
                    view.error = Some("Ask Excel for a shorter summary first.".into());
                    cx.notify();
                    return;
                }
                chat.skill = Skill::Word;
                chat.document = Some(Document::report(answer));
                chat.artifact_notice = None;
                view.error = None;
                view.save(cx);
            }))
    }

    pub(super) fn document_card(&self, file: &Output, cx: &Context<Self>) -> impl IntoElement {
        let id = file.id;
        let ext = file.extension();
        column()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .child(format!(
                "Verified copy · .{ext} · {} changes",
                file.diff.len()
            ))
            .children(file.diff.iter().map(|(key, old, new)| {
                column()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(key.clone()),
                    )
                    .child(div().bg(rgb(0xffeeee)).p_1().child(format!("− {old}")))
                    .child(div().bg(rgb(0xeaf8f2)).p_1().child(format!("+ {new}")))
            }))
            .child(
                Button::new(format!("office-save-{id}"))
                    .primary()
                    .label("Save copy as…")
                    .disabled(self.exporting)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.export_file(images::Export::Office(id, ext), window, cx)
                    })),
            )
    }
}
