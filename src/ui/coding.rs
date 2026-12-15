use super::*;
use crate::coding::{ApprovalPreview, CheckpointRecord, CodingActivity, FileDiffPreview};

const DIFF_ADD_BG: u32 = 0xeaf8f2;
const DIFF_ADD_FG: u32 = 0x166534;
const DIFF_DEL_BG: u32 = 0xffeeee;
const DIFF_DEL_FG: u32 = 0x991b1b;
const DIFF_HUNK_BG: u32 = 0xf0effa;

fn render_diff_files(
    id_prefix: String,
    diffs: &[FileDiffPreview],
    max_height: f32,
) -> impl IntoElement {
    div()
        .id(SharedString::from(id_prefix))
        .max_h(px(max_height))
        .overflow_y_scroll()
        .bg(white())
        .rounded_md()
        .border_1()
        .border_color(rgb(LINE))
        .p_2()
        .child(column().gap_3().children(diffs.iter().map(|file| {
            column()
                .gap_1()
                .child(
                    row()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            div()
                                .px_1()
                                .rounded_sm()
                                .bg(rgb(PALE))
                                .text_color(rgb(ACCENT))
                                .child(file.action.tag()),
                        )
                        .child(div().flex_1().truncate().child(file.path.clone()))
                        .child(
                            div()
                                .text_color(rgb(DIFF_ADD_FG))
                                .child(format!("+{}", file.added)),
                        )
                        .child(
                            div()
                                .text_color(rgb(DIFF_DEL_FG))
                                .child(format!("-{}", file.removed)),
                        ),
                )
                .child(
                    column()
                        .text_xs()
                        .children(file.unified_diff.lines().take(200).map(|line| {
                            let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") {
                                (Some(DIFF_ADD_BG), DIFF_ADD_FG)
                            } else if line.starts_with('-') && !line.starts_with("---") {
                                (Some(DIFF_DEL_BG), DIFF_DEL_FG)
                            } else if line.starts_with("@@") {
                                (Some(DIFF_HUNK_BG), ACCENT)
                            } else {
                                (None, INK)
                            };
                            div()
                                .px_1()
                                .when_some(bg, |el, color| el.bg(rgb(color)))
                                .text_color(rgb(fg))
                                .child(line.to_owned())
                        })),
                )
        })))
}

impl Desktop {
    pub(super) fn restore_coding_checkpoint(
        &mut self,
        turn_index: usize,
        event_index: usize,
        record: CheckpointRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.run.is_some() || self.restoring_checkpoint {
            return;
        }
        let chat_id = self.active;
        let Some(root) = self.chats[chat_id].project.clone() else {
            return;
        };
        self.restoring_checkpoint = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let short = record.short_ref.clone();
            let result = cx
                .background_executor()
                .spawn(async move { crate::coding::restore_checkpoint(&root, &record) })
                .await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.restoring_checkpoint = false;
                let chat = &mut view.chats[chat_id];
                match result {
                    Ok(()) => {
                        if let Some(turn) = chat.turns.get_mut(turn_index)
                            && let Some(CodingActivity::Checkpoint(ckpt)) =
                                turn.coding_events.get_mut(event_index)
                        {
                            ckpt.restored = true;
                        }
                        chat.artifact_notice =
                            Some(format!("Restored workspace to checkpoint {short}."));
                        view.save(cx);
                    }
                    Err(error) => {
                        chat.artifact_notice =
                            Some(format!("Could not restore checkpoint. {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn coding_controls(&self, chat: &Chat, cx: &Context<Self>) -> impl IntoElement {
        let mut panel = column().gap_1();
        match &chat.project {
            None => {
                panel = panel.child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(0xf6f6fa))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(
                            "Chat mode discusses code without file or shell access. Add a Project folder to edit files and run checks.",
                        ),
                );
            }
            Some(root) => {
                let has_git = crate::coding::is_git_repo(root);
                let pill = |id: &'static str, active: bool, label: &'static str| {
                    div()
                        .id(id)
                        .cursor_pointer()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .text_xs()
                        .border_1()
                        .when(active, |el| {
                            el.bg(rgb(PALE))
                                .border_color(rgb(ACCENT))
                                .text_color(rgb(ACCENT))
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!active, |el| {
                            el.bg(rgb(0xfafafd))
                                .border_color(rgb(LINE))
                                .text_color(rgb(MUTED))
                                .hover(|h| h.bg(rgb(0xf2f2f7)))
                        })
                        .child(label)
                };
                panel = panel
                    .child(
                        row()
                            .flex_wrap()
                            .gap_1()
                            .child(
                                pill(
                                    "coding-auto-read",
                                    chat.coding_auto_read,
                                    if chat.coding_auto_read {
                                        "Auto-read: On"
                                    } else {
                                        "Auto-read: Off"
                                    },
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        let chat = &mut view.chats[view.active];
                                        chat.coding_auto_read = !chat.coding_auto_read;
                                        cx.notify();
                                    },
                                )),
                            )
                            .when(has_git, |line| {
                                line.child(
                                    pill(
                                        "coding-checkpoints",
                                        chat.coding_checkpoints,
                                        if chat.coding_checkpoints {
                                            "Git checkpoints: On"
                                        } else {
                                            "Git checkpoints: Off"
                                        },
                                    )
                                    .on_click(cx.listener(
                                        |view, _, _, cx| {
                                            let chat = &mut view.chats[view.active];
                                            chat.coding_checkpoints = !chat.coding_checkpoints;
                                            view.save(cx);
                                        },
                                    )),
                                )
                            })
                            .when(!has_git, |line| {
                                line.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child("No Git repo · checkpoints unavailable"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Patches and shell commands always require approval."),
                    );
                if self.provider.profile().is_none() {
                    panel =
                        panel.child(div().text_xs().text_color(rgb(MUTED)).child(
                            "Configure a model with tool calling to use project coding tools.",
                        ));
                }
            }
        }
        panel
    }

    pub(super) fn approval_panel(
        &self,
        approval: &Approval,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let root = self.chats[self.active]
            .project
            .as_deref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();

        let (title, approve_label, reject_label) = match &approval.preview {
            ApprovalPreview::ReadFiles { .. } => ("Read project files?", "Allow once", "Deny"),
            ApprovalPreview::SearchCodebase { .. } => {
                ("Search project files?", "Allow once", "Deny")
            }
            ApprovalPreview::ApplyPatch { .. } => {
                ("Apply patch to project?", "Apply patch", "Reject")
            }
            ApprovalPreview::RunCommands { .. } => ("Run shell command?", "Run command", "Reject"),
            ApprovalPreview::Other { .. } => ("Allow tool request?", "Allow once", "Deny"),
        };

        let mut panel = column()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(ACCENT))
            .bg(rgb(PALE))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().text_xs().child(format!("Folder: {root}")));

        match &approval.preview {
            ApprovalPreview::ReadFiles { paths, raw } => {
                panel = panel.child(div().text_xs().child(format!(
                    "The requested contents will be sent to {}.",
                    self.provider.destination()
                )));
                let body = if paths.is_empty() {
                    raw.clone()
                } else {
                    paths.join("\n")
                };
                panel = panel.child(
                    div()
                        .id("tool-arguments")
                        .max_h(px(135.))
                        .overflow_y_scroll()
                        .bg(white())
                        .rounded_md()
                        .p_2()
                        .text_xs()
                        .child(
                            column()
                                .children(body.lines().map(|line| div().child(line.to_owned()))),
                        ),
                );
            }
            ApprovalPreview::SearchCodebase { queries } => {
                panel = panel
                    .child(div().text_xs().child(format!(
                        "Matching snippets will be sent to {}.",
                        self.provider.destination()
                    )))
                    .child(
                        div()
                            .id("search-queries")
                            .max_h(px(120.))
                            .overflow_y_scroll()
                            .bg(white())
                            .rounded_md()
                            .p_2()
                            .text_xs()
                            .child(column().children(
                                queries.iter().map(|q| div().child(format!("Query: {q}"))),
                            )),
                    );
            }
            ApprovalPreview::ApplyPatch {
                diffs,
                outside_cwd,
                raw,
            } => {
                if *outside_cwd {
                    panel = panel.child(div().text_xs().text_color(rgb(0xac3640)).child(
                        "Warning: this patch references a path outside the project folder and will be blocked.",
                    ));
                }
                if diffs.is_empty() {
                    panel = panel.child(
                        div()
                            .id("patch-raw")
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .bg(white())
                            .rounded_md()
                            .p_2()
                            .text_xs()
                            .child(
                                column().children(raw.lines().map(|l| div().child(l.to_owned()))),
                            ),
                    );
                } else {
                    panel = panel.child(render_diff_files("approval-diff".into(), diffs, 240.));
                }
            }
            ApprovalPreview::RunCommands { commands } => {
                panel = panel
                    .child(div().text_xs().text_color(rgb(0x9a3412)).child(
                        "Commands run with your user permissions. The working directory is not an OS sandbox.",
                    ))
                    .child(
                        div()
                            .id("command-preview")
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .bg(white())
                            .rounded_md()
                            .p_2()
                            .text_xs()
                            .child(column().gap_1().children(commands.iter().map(|cmd| {
                                div().child(format!("$ {cmd}"))
                            }))),
                    );
            }
            ApprovalPreview::Other { tool_name, raw } => {
                panel = panel
                    .child(div().text_xs().child(format!("Tool: {tool_name}")))
                    .child(
                        div()
                            .id("tool-arguments")
                            .max_h(px(135.))
                            .overflow_y_scroll()
                            .bg(white())
                            .rounded_md()
                            .p_2()
                            .text_xs()
                            .child(
                                column().children(raw.lines().map(|l| div().child(l.to_owned()))),
                            ),
                    );
            }
        }

        panel.child(
            row()
                .child(
                    Button::new("allow-tool")
                        .primary()
                        .label(approve_label)
                        .on_click(cx.listener(|view, _, _, cx| view.respond_to_approval(true, cx))),
                )
                .child(
                    Button::new("deny-tool").label(reject_label).on_click(
                        cx.listener(|view, _, _, cx| view.respond_to_approval(false, cx)),
                    ),
                ),
        )
    }

    pub(super) fn coding_activity_card(
        &self,
        turn_index: usize,
        event_index: usize,
        activity: &CodingActivity,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        match activity {
            CodingActivity::Checkpoint(record) => {
                let record_clone = record.clone();
                let label = if record.restored {
                    format!("Git checkpoint · {} (restored)", record.short_ref)
                } else {
                    format!("Git checkpoint · {}", record.short_ref)
                };
                row()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0xf6f6fa))
                    .border_1()
                    .border_color(rgb(LINE))
                    .text_xs()
                    .child(div().flex_1().text_color(rgb(MUTED)).child(label))
                    .child(
                        Button::new(format!("restore-ckpt-{turn_index}-{event_index}"))
                            .ghost()
                            .label(if self.restoring_checkpoint {
                                "Restoring…"
                            } else {
                                "Restore checkpoint"
                            })
                            .disabled(self.run.is_some() || self.restoring_checkpoint)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.restore_coding_checkpoint(
                                    turn_index,
                                    event_index,
                                    record_clone.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .into_any_element()
            }
            CodingActivity::PatchApplied { diffs } => {
                let added: usize = diffs.iter().map(|d| d.added).sum();
                let removed: usize = diffs.iter().map(|d| d.removed).sum();
                let key = (turn_index, event_index);
                let expanded = self.expanded_diff == Some(key);
                let summary = format!(
                    "Applied patch · {} {} (+{} -{})",
                    diffs.len(),
                    if diffs.len() == 1 { "file" } else { "files" },
                    added,
                    removed
                );
                column()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(DIFF_ADD_FG))
                                    .child(summary),
                            )
                            .child(
                                Button::new(format!("toggle-diff-{turn_index}-{event_index}"))
                                    .ghost()
                                    .label(if expanded { "Hide diff" } else { "View diff" })
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.expanded_diff =
                                            (view.expanded_diff != Some(key)).then_some(key);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(expanded && !diffs.is_empty(), |card| {
                        card.child(render_diff_files(
                            format!("applied-diff-{turn_index}-{event_index}"),
                            diffs,
                            240.,
                        ))
                    })
                    .into_any_element()
            }
            CodingActivity::PatchRejected { paths } => div()
                .p_2()
                .rounded_md()
                .bg(rgb(0xf6f6fa))
                .border_1()
                .border_color(rgb(LINE))
                .text_xs()
                .text_color(rgb(MUTED))
                .child(if paths.is_empty() {
                    "Patch rejected · workspace files unchanged.".to_owned()
                } else {
                    format!("Patch rejected · files unchanged ({})", paths.join(", "))
                })
                .into_any_element(),
            CodingActivity::PatchFailed { paths, error } => div()
                .p_2()
                .rounded_md()
                .bg(rgb(DIFF_DEL_BG))
                .border_1()
                .border_color(rgb(LINE))
                .text_xs()
                .text_color(rgb(DIFF_DEL_FG))
                .child(format!(
                    "Patch failed{}: {error}",
                    if paths.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", paths.join(", "))
                    }
                ))
                .into_any_element(),
            CodingActivity::CommandRuns(outcomes) => column()
                .gap_2()
                .children(outcomes.iter().enumerate().map(|(i, run)| {
                    let (badge, badge_bg, badge_fg) = if run.success {
                        ("Passed", DIFF_ADD_BG, DIFF_ADD_FG)
                    } else {
                        ("Failed", DIFF_DEL_BG, DIFF_DEL_FG)
                    };
                    let output_text = if !run.output.trim().is_empty() {
                        run.output.clone()
                    } else if let Some(err) = &run.error {
                        err.clone()
                    } else {
                        "(no output)".to_owned()
                    };
                    column()
                        .gap_1()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(
                            row()
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(rgb(badge_bg))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(badge_fg))
                                        .child(badge),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("$ {}", run.command)),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "cmd-out-{turn_index}-{event_index}-{i}"
                                )))
                                .max_h(px(180.))
                                .overflow_y_scroll()
                                .bg(rgb(0xf6f6fa))
                                .rounded_md()
                                .p_2()
                                .text_xs()
                                .child(
                                    column().children(
                                        output_text
                                            .lines()
                                            .take(200)
                                            .map(|line| div().child(line.to_owned())),
                                    ),
                                ),
                        )
                }))
                .into_any_element(),
            CodingActivity::CommandRejected { commands } => div()
                .p_2()
                .rounded_md()
                .bg(rgb(0xf6f6fa))
                .border_1()
                .border_color(rgb(LINE))
                .text_xs()
                .text_color(rgb(MUTED))
                .child(format!("Command rejected: {}", commands.join("; ")))
                .into_any_element(),
        }
    }
}
