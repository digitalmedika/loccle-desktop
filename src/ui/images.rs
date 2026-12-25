use super::*;
use crate::artifacts::{ImageFile, PendingImage};

pub(super) enum ImageSource {
    Picker,
    File(PathBuf),
    Clipboard(Vec<u8>),
}

pub(super) enum Export {
    Image(ImageFile),
    Motion(crate::motion::MotionClip),
    Office(uuid::Uuid, &'static str),
    Presentation(crate::presentation::DeckOutput),
}
impl Desktop {
    pub(super) fn attach_image(
        &mut self,
        source: ImageSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.importing.is_some() {
            return;
        }
        let Some(store) = self.storage.as_ref().map(Storage::artifacts) else {
            self.error = Some("Image attachments need local workspace storage.".into());
            cx.notify();
            return;
        };
        let chat_id = self.active;
        self.importing = Some(chat_id);
        cx.notify();
        let paths = matches!(source, ImageSource::Picker).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Attach image".into()),
            })
        });
        cx.spawn_in(window, async move |view, cx| {
            let source = match paths {
                Some(paths) => match paths.await {
                    Ok(Ok(Some(paths))) => Ok(paths.into_iter().next().map(ImageSource::File)),
                    Ok(Err(error)) => Err(error.to_string()),
                    _ => Ok(None),
                },
                None => Ok(Some(source)),
            };
            let result = match source {
                Ok(Some(source)) => {
                    cx.background_executor()
                        .spawn(async move {
                            let file = match source {
                                ImageSource::File(path) => store.import(&path),
                                ImageSource::Clipboard(bytes) => store.import_clipboard(bytes),
                                ImageSource::Picker => {
                                    unreachable!("picker resolved before import")
                                }
                            };
                            file.map(|file| Some(PendingImage::new(store, file)))
                                .map_err(|e| e.to_string())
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
                    Ok(Some(image)) => {
                        chat.attachment = Some(image.keep());
                        chat.artifact_notice = None;
                        view.save(cx);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        chat.artifact_notice = Some(format!("Could not attach the image. {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn export_file(
        &mut self,
        file: Export,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.exporting {
            return;
        }
        let Some(store) = self.storage.as_ref().map(Storage::artifacts) else {
            return;
        };
        let chat_id = self.active;
        let project = self.chats[chat_id].project.clone();
        let directory = project
            .clone()
            .or_else(std::env::home_dir)
            .unwrap_or_else(|| ".".into());
        let office = self.storage.as_ref().unwrap().office();
        let presentations = self.storage.as_ref().unwrap().presentations();
        let motion = self.storage.as_ref().unwrap().motion();
        let name = match &file {
            Export::Image(image) => image.name.clone(),
            Export::Motion(clip) => clip.name.clone(),
            Export::Office(_, ext) => format!("edited.{ext}"),
            Export::Presentation(deck) => deck.name.clone(),
        };
        let choice = cx.prompt_for_new_path(&directory, Some(&name));
        self.exporting = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = match choice.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            match file {
                                Export::Image(image) => {
                                    store.export(&image, &path, project.as_deref())
                                }
                                Export::Motion(clip) => {
                                    motion.export(&clip, &path, project.as_deref())
                                }
                                Export::Office(id, ext) => crate::artifacts::export_copy(
                                    &office.path(id),
                                    ext,
                                    &path,
                                    project.as_deref(),
                                ),
                                Export::Presentation(deck) => {
                                    presentations.export(&deck, &path, project.as_deref())
                                }
                            }
                            .map(|()| Some(format!("Saved {}", path.display())))
                            .map_err(|error| error.to_string())
                        })
                        .await
                }
                Ok(Err(error)) => Err(error.to_string()),
                _ => Ok(None),
            };
            let _ = view.update_in(cx, |view, _, cx| {
                view.exporting = false;
                match result {
                    Ok(Some(message)) => view.chats[chat_id].artifact_notice = Some(message),
                    Ok(None) => {}
                    Err(error) => {
                        view.chats[chat_id].artifact_notice =
                            Some(format!("Could not save the copy. {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn attachment_controls(
        &self,
        chat: &Chat,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let missing_model = chat.skill == Skill::EditImage && !self.provider.is_configured();
        if chat.attachment.is_none() && !missing_model {
            return None;
        }
        let thumb_path = chat
            .attachment
            .as_ref()
            .and_then(|image| self.storage.as_ref().map(|s| s.artifacts().path(image)));
        Some(
            column()
                .gap_1()
                .when_some(chat.attachment.as_ref(), |panel, image| {
                    panel.child(
                        row()
                            .px_2()
                            .py_1()
                            .rounded_lg()
                            .bg(rgb(0xf6f6fa))
                            .border_1()
                            .border_color(rgb(LINE))
                            .text_xs()
                            .when_some(thumb_path.clone(), |r, path| {
                                r.child(
                                    div()
                                        .size(px(32.))
                                        .rounded_md()
                                        .overflow_hidden()
                                        .bg(rgb(0xe8e8f0))
                                        .flex_none()
                                        .child(img(path).size_full().object_fit(ObjectFit::Cover)),
                                )
                            })
                            .when(thumb_path.is_none(), |r| {
                                r.child(icon("image", ACCENT, 14.))
                            })
                            .child(div().flex_1().truncate().child(format!(
                                "{} · {} × {}",
                                image.name, image.width, image.height
                            )))
                            .child(
                                div()
                                    .id("remove-attachment")
                                    .cursor_pointer()
                                    .p_1()
                                    .rounded_md()
                                    .hover(|e| e.bg(rgb(0xe8e8f0)))
                                    .child(icon("x", MUTED, 13.))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.chats[view.active].attachment = None;
                                        view.save(cx);
                                    })),
                            ),
                    )
                })
                .when(missing_model, |panel| {
                    panel.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Configure a model with tool calling to edit by prompt."),
                    )
                }),
        )
    }

    pub(super) fn media_controls(&self, chat: &Chat, cx: &Context<Self>) -> impl IntoElement {
        let mut controls = column().gap_1();
        match &self.image_provider {
            Ok(provider) => {
                let transfer = match chat.skill {
                    Skill::AiImageEdit => "Sends prompt & attachment to",
                    _ => "Sends prompt to",
                };
                controls = controls
                    .child(
                        row()
                            .flex_wrap()
                            .gap_1()
                            .child(div().text_xs().text_color(rgb(MUTED)).mr_1().child("Size"))
                            .children(ImageSize::ALL.into_iter().map(|size| {
                                let selected = size == chat.image_size;
                                div()
                                    .id(SharedString::from(format!("img-size-{}", size.label())))
                                    .cursor_pointer()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .text_xs()
                                    .border_1()
                                    .when(selected, |el| {
                                        el.bg(rgb(PALE))
                                            .border_color(rgb(ACCENT))
                                            .text_color(rgb(ACCENT))
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!selected, |el| {
                                        el.bg(rgb(0xfafafd))
                                            .border_color(rgb(LINE))
                                            .text_color(rgb(MUTED))
                                            .hover(|h| h.bg(rgb(0xf2f2f7)))
                                    })
                                    .child(size.label())
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.chats[view.active].image_size = size;
                                        view.save(cx);
                                    }))
                            })),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                        "{transfer} {} · {}",
                        provider.destination(),
                        provider.model()
                    )));
            }
            Err(error) => {
                controls = controls.child(div().text_xs().text_color(rgb(MUTED)).child(*error));
            }
        }
        controls
    }

    pub(super) fn image_card(
        &self,
        output: &ImageFile,
        source: Option<&ImageFile>,
        remote_image: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = output.id().to_string();
        let shown = self.preview == Some(output.id());
        let export = output.clone();
        let reuse = output.clone();
        let to_motion = output.clone();
        let preview_id = output.id();
        let side_by_side = source.is_some() && !self.narrow_window;
        let show_image = |label: &'static str, image: &ImageFile, path: PathBuf| {
            let ratio = image.width.max(1) as f32 / image.height.max(1) as f32;
            column()
                .when(side_by_side, |panel| panel.flex_1())
                .when(!side_by_side, |panel| panel.w_full())
                .min_w_0()
                .gap_1()
                .child(div().text_xs().text_color(rgb(MUTED)).child(label))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .max_w(px(420. * ratio))
                        .aspect_ratio(ratio)
                        .self_center()
                        .rounded_md()
                        .bg(rgb(0xf0f0f5))
                        .overflow_hidden()
                        .child(
                            img(path)
                                .absolute()
                                .inset_0()
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                )
        };
        let output_label = if source.is_some() { "After" } else { "Preview" };
        column()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(output.name.clone()),
            )
            .child(
                div()
                    .text_sm()
                    .child(format!("{} × {} pixels", output.width, output.height)),
            )
            .when(shown, |card| match self.storage.as_ref() {
                Some(storage) => {
                    let store = storage.artifacts();
                    let compare = if side_by_side {
                        row().items_start()
                    } else {
                        column().gap_2()
                    };
                    card.child(
                        compare
                            .when_some(source, |layout, source| {
                                layout.child(show_image("Before", source, store.path(source)))
                            })
                            .child(show_image(output_label, output, store.path(output))),
                    )
                }
                None => card,
            })
            .child(
                row()
                    .flex_wrap()
                    .child(
                        Button::new(format!("compare-{id}"))
                            .ghost()
                            .label(if shown {
                                "Hide preview"
                            } else if source.is_some() {
                                "Compare"
                            } else {
                                "Show preview"
                            })
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.preview =
                                    (view.preview != Some(preview_id)).then_some(preview_id);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(format!("save-{id}"))
                            .primary()
                            .label("Save as…")
                            .disabled(self.exporting)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.export_file(Export::Image(export.clone()), window, cx)
                            })),
                    )
                    .child(
                        Button::new(format!("reuse-{id}"))
                            .ghost()
                            .label("Use as input")
                            .disabled(self.run.is_some() || self.importing.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let chat = &mut view.chats[view.active];
                                chat.attachment = Some(reuse.clone());
                                chat.skill = if remote_image {
                                    Skill::AiImageEdit
                                } else {
                                    Skill::EditImage
                                };
                                chat.artifact_notice = None;
                                view.input.update(cx, |state, cx| state.focus(window, cx));
                                view.save(cx);
                            })),
                    )
                    .child(
                        Button::new(format!("to-motion-{id}"))
                            .ghost()
                            .label("Add to Motion")
                            .disabled(
                                self.run.is_some()
                                    || self.importing.is_some()
                                    || self.chats[self.active].motion_images.len()
                                        >= crate::motion::MAX_MOTION_IMAGES,
                            )
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let chat = &mut view.chats[view.active];
                                if chat.motion_images.len() < crate::motion::MAX_MOTION_IMAGES {
                                    chat.motion_images.push(to_motion.clone());
                                    chat.skill = Skill::Motion;
                                    chat.artifact_notice = None;
                                    view.input.update(cx, |state, cx| state.focus(window, cx));
                                    view.save(cx);
                                }
                            })),
                    ),
            )
    }
}
