use super::*;
use crate::presentation::{DeckOutput, DeckTheme, SlideLayout, SlideSpec};

impl Desktop {
    pub(super) fn presentation_controls(
        &self,
        chat: &Chat,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        column()
            .gap_1()
            .child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(MUTED)).mr_1().child("Theme"))
                    .children(DeckTheme::ALL.into_iter().map(|theme| {
                        let selected = theme == chat.deck_theme;
                        let (_, _, _, _, _, accent) = theme.ui_colors();
                        row()
                            .id(SharedString::from(format!("deck-theme-{}", theme.label())))
                            .cursor_pointer()
                            .gap_1()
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
                            .child(div().size_2().rounded_full().bg(rgb(accent)))
                            .child(theme.label())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.chats[view.active].deck_theme = theme;
                                view.save(cx);
                            }))
                    })),
            )
            .when(self.provider.profile().is_none(), |panel| {
                panel.child(div().text_xs().text_color(rgb(MUTED)).child(
                    "Configure a model with tool calling to generate PowerPoint decks by prompt.",
                ))
            })
    }

    pub(super) fn presentation_card(
        &self,
        deck: &DeckOutput,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = deck.id;
        let total = deck.slides.len();
        let current = self
            .deck_slide
            .get(&id)
            .copied()
            .unwrap_or(0)
            .min(total.saturating_sub(1));
        let slide = deck.slides.get(current);
        let export = deck.clone();
        let meta = format!(
            "{} · {} {} · 16:9 · .pptx",
            deck.theme.label(),
            total,
            if total == 1 { "slide" } else { "slides" }
        );

        column()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .child(icon("presentation", ACCENT, 16.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(deck.name.clone()),
                            ),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child(meta)),
            )
            .when_some(slide, |card, slide| {
                card.child(render_slide_preview(
                    slide,
                    &deck.title,
                    deck.theme,
                    current + 1,
                    total,
                    self.narrow_window,
                ))
                .when_some(
                    slide
                        .notes
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    |card, notes| {
                        card.child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0xf6f6fa))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("Speaker notes: {notes}")),
                        )
                    },
                )
            })
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(row().flex_wrap().gap_1().when(total > 1, |bar| {
                        bar.child(
                            Button::new(format!("deck-prev-{id}"))
                                .ghost()
                                .label("← Prev")
                                .disabled(current == 0)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let idx = view
                                        .deck_slide
                                        .get(&id)
                                        .copied()
                                        .unwrap_or(0)
                                        .saturating_sub(1);
                                    view.deck_slide.insert(id, idx);
                                    cx.notify();
                                })),
                        )
                        .children((0..total.min(10)).map(|idx| {
                            let active = idx == current;
                            div()
                                .id(SharedString::from(format!("deck-dot-{id}-{idx}")))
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
                                        .hover(|h| h.bg(rgb(0xf0f0f5)))
                                })
                                .child(format!("{}", idx + 1))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.deck_slide.insert(id, idx);
                                    cx.notify();
                                }))
                        }))
                        .child(
                            Button::new(format!("deck-next-{id}"))
                                .ghost()
                                .label("Next →")
                                .disabled(current + 1 >= total)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let next = (view.deck_slide.get(&id).copied().unwrap_or(0) + 1)
                                        .min(total.saturating_sub(1));
                                    view.deck_slide.insert(id, next);
                                    cx.notify();
                                })),
                        )
                    }))
                    .child(
                        Button::new(format!("deck-save-{id}"))
                            .primary()
                            .label("Save .pptx as…")
                            .disabled(self.exporting)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.export_file(
                                    images::Export::Presentation(export.clone()),
                                    window,
                                    cx,
                                )
                            })),
                    ),
            )
    }
}

fn render_slide_preview(
    slide: &SlideSpec,
    deck_title: &str,
    theme: DeckTheme,
    slide_num: usize,
    total_slides: usize,
    narrow: bool,
) -> impl IntoElement {
    let (bg, card_bg, border, ink, muted, accent) = theme.ui_colors();
    let is_section = slide.layout == SlideLayout::Section;
    let canvas_bg = if is_section { accent } else { bg };
    let title_color = if is_section { 0xffffff } else { ink };
    let sub_color = if is_section { 0xeae8ff } else { muted };

    let mut canvas = column()
        .w_full()
        .min_h(px(210.))
        .rounded_lg()
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(canvas_bg))
        .overflow_hidden();

    if !is_section {
        canvas = canvas.child(div().w_full().h(px(5.)).bg(rgb(accent)));
    }

    let mut content = column().flex_1().p_4().gap_2();

    match slide.layout {
        SlideLayout::Title | SlideLayout::Section => {
            content = content
                .justify_center()
                .child(
                    div()
                        .w(px(36.))
                        .h(px(4.))
                        .rounded_full()
                        .bg(rgb(if is_section { 0xffffff } else { accent })),
                )
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(title_color))
                        .child(slide.title.clone()),
                )
                .when_some(
                    slide
                        .subtitle
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    |el, sub| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(rgb(sub_color))
                                .child(sub.to_owned()),
                        )
                    },
                )
                .when_some(
                    slide
                        .footer
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    |el, foot| {
                        el.child(
                            div()
                                .mt_2()
                                .text_xs()
                                .text_color(rgb(sub_color))
                                .child(foot.to_owned()),
                        )
                    },
                );
        }
        SlideLayout::Bullets => {
            content = content
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(title_color))
                        .child(slide.title.clone()),
                )
                .when_some(
                    slide
                        .subtitle
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    |el, sub| {
                        el.child(div().text_xs().text_color(rgb(muted)).child(sub.to_owned()))
                    },
                )
                .child(
                    column()
                        .gap_1()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(card_bg))
                        .border_1()
                        .border_color(rgb(border))
                        .children(slide.bullets.iter().map(|item| {
                            row()
                                .items_start()
                                .gap_2()
                                .text_xs()
                                .child(div().text_color(rgb(accent)).child("•"))
                                .child(div().flex_1().text_color(rgb(ink)).child(item.clone()))
                        })),
                );
        }
        SlideLayout::TwoColumn => {
            let col_card = |heading: Option<&str>, items: &[String]| {
                column()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(card_bg))
                    .border_1()
                    .border_color(rgb(border))
                    .when_some(heading.map(str::trim).filter(|s| !s.is_empty()), |c, h| {
                        c.child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(accent))
                                .child(h.to_owned()),
                        )
                    })
                    .children(items.iter().map(|item| {
                        row()
                            .items_start()
                            .gap_1()
                            .text_xs()
                            .child(div().text_color(rgb(accent)).child("•"))
                            .child(div().flex_1().text_color(rgb(ink)).child(item.clone()))
                    }))
            };
            let left = col_card(slide.left_heading.as_deref(), &slide.left_bullets);
            let right = col_card(slide.right_heading.as_deref(), &slide.right_bullets);
            content = content
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(title_color))
                        .child(slide.title.clone()),
                )
                .child(if narrow {
                    column().gap_2().child(left).child(right)
                } else {
                    row().items_start().gap_2().child(left).child(right)
                });
        }
        SlideLayout::Summary => {
            let metrics_row = if narrow {
                column().gap_2()
            } else {
                row().items_stretch().gap_2()
            };
            content = content
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(title_color))
                        .child(slide.title.clone()),
                )
                .when(!slide.metrics.is_empty(), |col| {
                    col.child(metrics_row.children(slide.metrics.iter().map(|m| {
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(card_bg))
                            .border_1()
                            .border_color(rgb(border))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(muted))
                                    .child(m.label.clone()),
                            )
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(accent))
                                    .child(m.value.clone()),
                            )
                            .when_some(
                                m.note.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                                |c, note| {
                                    c.child(
                                        div().text_xs().text_color(rgb(ink)).child(note.to_owned()),
                                    )
                                },
                            )
                    })))
                })
                .when(!slide.bullets.is_empty(), |col| {
                    col.child(
                        column()
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(card_bg))
                            .border_1()
                            .border_color(rgb(border))
                            .children(slide.bullets.iter().map(|item| {
                                row()
                                    .items_start()
                                    .gap_1()
                                    .text_xs()
                                    .child(div().text_color(rgb(accent)).child("•"))
                                    .child(div().flex_1().text_color(rgb(ink)).child(item.clone()))
                            })),
                    )
                });
        }
    }

    canvas.child(content).child(
        row()
            .px_4()
            .pb_2()
            .justify_between()
            .text_xs()
            .text_color(rgb(sub_color))
            .child(div().truncate().child(deck_title.to_owned()))
            .child(format!(
                "{} · {slide_num} / {total_slides}",
                slide.layout.label()
            )),
    )
}
