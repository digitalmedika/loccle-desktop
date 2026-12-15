use super::*;
use crate::{
    artifacts::PendingImage,
    motion::{MAX_MOTION_IMAGES, MotionClip},
};

pub(super) enum MotionImageSource {
    Picker,
    Files(Vec<PathBuf>),
    Clipboard(Vec<u8>),
}

impl Desktop {
    pub(super) fn attach_motion_images(
        &mut self,
        source: MotionImageSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.importing.is_some() {
            return;
        }
        let Some(store) = self.storage.as_ref().map(Storage::artifacts) else {
            self.error = Some("Motion attachments need local workspace storage.".into());
            cx.notify();
            return;
        };
        let chat_id = self.active;
        let remaining = MAX_MOTION_IMAGES.saturating_sub(self.chats[chat_id].motion_images.len());
        if remaining == 0 {
            self.chats[chat_id].artifact_notice = Some(format!(
                "Attach at most {MAX_MOTION_IMAGES} images for Motion."
            ));
            cx.notify();
            return;
        }
        self.importing = Some(chat_id);
        cx.notify();

        let paths = matches!(source, MotionImageSource::Picker).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Attach images for Motion".into()),
            })
        });

        cx.spawn_in(window, async move |view, cx| {
            let resolved = match paths {
                Some(paths) => match paths.await {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => Ok(Some(MotionImageSource::Files(paths))),
                    Ok(Err(error)) => Err(error.to_string()),
                    _ => Ok(None),
                },
                None => Ok(Some(source)),
            };

            let result = match resolved {
                Ok(Some(source)) => {
                    cx.background_executor()
                        .spawn(async move {
                            let mut imported = Vec::new();
                            match source {
                                MotionImageSource::Files(paths) => {
                                    if paths.len() > remaining {
                                        return Err(format!(
                                            "You can add at most {remaining} more image(s) (limit {MAX_MOTION_IMAGES})."
                                        ));
                                    }
                                    for path in paths {
                                        let file = store.import(&path).map_err(|e| e.to_string())?;
                                        imported.push(PendingImage::new(store.clone(), file));
                                    }
                                }
                                MotionImageSource::Clipboard(bytes) => {
                                    let file = store
                                        .import_clipboard(bytes)
                                        .map_err(|e| e.to_string())?;
                                    imported.push(PendingImage::new(store, file));
                                }
                                MotionImageSource::Picker => {
                                    unreachable!("picker resolved before import")
                                }
                            }
                            Ok(Some(imported))
                        })
                        .await
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };

            let _ = view.update_in(cx, |view, _, cx| {
                view.importing = None;
                let chat = &mut view.chats[chat_id];
                match result {
                    Ok(Some(images)) => {
                        for image in images {
                            chat.motion_images.push(image.keep());
                        }
                        chat.artifact_notice = None;
                        view.save(cx);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        chat.artifact_notice = Some(format!("Could not attach image. {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn motion_controls(
        &self,
        chat: &Chat,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let count = chat.motion_images.len();
        let ffmpeg = crate::motion::ffmpeg_status();
        let missing_model = self.provider.profile().is_none();
        if count == 0 && ffmpeg.is_ok() && !missing_model {
            return None;
        }
        Some(
            column()
                .gap_1()
                .when(count > 1, |panel| {
                    panel.child(
                        row()
                            .justify_between()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("Attached images ({count}/{MAX_MOTION_IMAGES})"))
                            .child(
                                div()
                                    .id("clear-motion-images")
                                    .cursor_pointer()
                                    .text_color(rgb(ACCENT))
                                    .hover(|h| h.underline())
                                    .child("Clear all")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.chats[view.active].motion_images.clear();
                                        view.save(cx);
                                    })),
                            ),
                    )
                })
                .children(chat.motion_images.iter().enumerate().map(|(idx, image)| {
                    row()
                        .px_2()
                        .py_1()
                        .rounded_lg()
                        .bg(rgb(0xf6f6fa))
                        .border_1()
                        .border_color(rgb(LINE))
                        .text_xs()
                        .child(
                            div()
                                .px_1()
                                .rounded_sm()
                                .bg(rgb(PALE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(ACCENT))
                                .child(format!("img-{}", idx + 1)),
                        )
                        .child(div().flex_1().truncate().child(format!(
                            "{} · {} × {}",
                            image.name, image.width, image.height
                        )))
                        .when(idx > 0, |line| {
                            line.child(
                                div()
                                    .id(SharedString::from(format!("motion-up-{idx}")))
                                    .cursor_pointer()
                                    .px_1()
                                    .rounded_sm()
                                    .text_color(rgb(MUTED))
                                    .hover(|h| h.bg(rgb(0xe8e8f0)))
                                    .child("↑")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.chats[view.active].motion_images.swap(idx - 1, idx);
                                        view.save(cx);
                                    })),
                            )
                        })
                        .when(idx + 1 < count, |line| {
                            line.child(
                                div()
                                    .id(SharedString::from(format!("motion-down-{idx}")))
                                    .cursor_pointer()
                                    .px_1()
                                    .rounded_sm()
                                    .text_color(rgb(MUTED))
                                    .hover(|h| h.bg(rgb(0xe8e8f0)))
                                    .child("↓")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.chats[view.active].motion_images.swap(idx, idx + 1);
                                        view.save(cx);
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id(SharedString::from(format!("motion-remove-{idx}")))
                                .cursor_pointer()
                                .p_1()
                                .rounded_sm()
                                .hover(|h| h.bg(rgb(0xe8e8f0)))
                                .child(icon("x", MUTED, 13.))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.chats[view.active].motion_images.remove(idx);
                                    view.save(cx);
                                })),
                        )
                }))
                .when_some(ffmpeg.err(), |panel, error| {
                    panel.child(div().text_xs().text_color(rgb(0xac3640)).child(error))
                })
                .when(missing_model, |panel| {
                    panel.child(div().text_xs().text_color(rgb(MUTED)).child(
                        "Configure a model with tool calling to render motion clips by prompt.",
                    ))
                }),
        )
    }

    pub(super) fn motion_card(&self, clip: &MotionClip, cx: &Context<Self>) -> impl IntoElement {
        let id = clip.id;
        let playing = self.playing_motion == Some(id);
        let export = clip.clone();
        let duration_secs = f64::from(clip.duration_ms) / 1000.0;
        let meta = format!(
            "{} · {} × {} · {:.1}s · {} fps · {} {}",
            clip.format.label(),
            clip.width,
            clip.height,
            duration_secs,
            clip.fps,
            clip.scenes.len(),
            if clip.scenes.len() == 1 {
                "scene"
            } else {
                "scenes"
            }
        );

        let preview = self.storage.as_ref().map(|storage| {
            let store = storage.motion();
            if playing {
                div()
                    .rounded_md()
                    .bg(rgb(0x161822))
                    .h(px(240.))
                    .overflow_hidden()
                    .child(
                        img(store.preview_path(clip))
                            .id(SharedString::from(format!("motion-playing-{id}")))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
            } else {
                div()
                    .rounded_md()
                    .bg(rgb(0x161822))
                    .h(px(240.))
                    .overflow_hidden()
                    .child(
                        img(store.poster_path(clip))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
            }
        });

        column()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(clip.name.clone()),
            )
            .child(div().text_sm().text_color(rgb(MUTED)).child(meta))
            .when_some(preview, |card, preview| card.child(preview))
            .when(
                !clip.scenes.is_empty() || !clip.overlays.is_empty(),
                |card| {
                    card.child(
                        column()
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(0xf6f6fa))
                            .text_xs()
                            .children(clip.scenes.iter().enumerate().map(|(i, scene)| {
                                let mut parts = vec![format!(
                                    "Scene {} · {:.1}s–{:.1}s",
                                    i + 1,
                                    f64::from(scene.start_ms) / 1000.0,
                                    f64::from(scene.end_ms) / 1000.0
                                )];
                                if let Some(image) = &scene.image {
                                    parts.push(image.clone());
                                }
                                if scene.transition != "cut" {
                                    parts.push(scene.transition.clone());
                                }
                                if let Some(title) = &scene.title {
                                    parts.push(format!("“{title}”"));
                                }
                                div().text_color(rgb(INK)).child(parts.join(" · "))
                            }))
                            .children(clip.overlays.iter().map(|overlay| {
                                div().text_color(rgb(MUTED)).child(format!(
                                    "Overlay · {:.1}s–{:.1}s · “{}”",
                                    f64::from(overlay.start_ms) / 1000.0,
                                    f64::from(overlay.end_ms) / 1000.0,
                                    overlay.text
                                ))
                            })),
                    )
                },
            )
            .child(
                row()
                    .flex_wrap()
                    .child(
                        Button::new(format!("motion-play-{id}"))
                            .ghost()
                            .label(if playing { "Pause" } else { "Play preview" })
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.playing_motion =
                                    (view.playing_motion != Some(id)).then_some(id);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(format!("motion-save-{id}"))
                            .primary()
                            .label("Save as…")
                            .disabled(self.exporting)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.export_file(images::Export::Motion(export.clone()), window, cx)
                            })),
                    ),
            )
    }
}
