use gpui_kit::{
    base::{Disableable, StyledExt as _},
    component::button::{Button, ButtonVariants},
    prelude::FluentBuilder as _,
    *,
};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::{Desktop, INK, LINE, MUTED, brand_logo, column, row};
use crate::{auth, provider::Provider};

pub struct Startup {
    desktop: Option<Entity<Desktop>>,
    config: Result<auth::Config, &'static str>,
    pending: Option<DropGuard>,
    error: Option<&'static str>,
}

impl Startup {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = auth::Config::load();
        let restored = config.as_ref().ok().and_then(auth::load_stored_session);
        let desktop = restored.map(|session| {
            let name = session.display_name().to_owned();
            if !name.is_empty() {
                window.set_window_title(&format!("Loccle — {name}"));
            }
            let auth_config = config.clone();
            cx.new(|cx| Desktop::new(window, cx, Provider::load(), auth_config, Some(session)))
        });
        Self {
            desktop,
            config,
            pending: None,
            error: None,
        }
    }

    fn enter(
        &mut self,
        session: Option<auth::Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending = None;
        let auth_config = self.config.clone();
        self.desktop =
            Some(cx.new(|cx| Desktop::new(window, cx, Provider::load(), auth_config, session)));
        cx.notify();
    }

    fn login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(config) = &self.config else { return };
        if self.pending.is_some() {
            return;
        }
        self.error = None;
        let cancel = CancellationToken::new();
        let result = auth::start(config.clone(), cancel.clone());
        self.pending = Some(cancel.drop_guard());
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = result
                .await
                .unwrap_or(Err("Could not start Appwrite sign-in."));
            let _ = view.update_in(cx, |view, window, cx| {
                if view.desktop.is_some() {
                    return;
                }
                view.pending = None;
                match result {
                    Ok(session) => {
                        if let Ok(cfg) = &view.config {
                            auth::save_session(cfg, &session);
                        }
                        let name = session.display_name().to_owned();
                        if !name.is_empty() {
                            window.set_window_title(&format!("Loccle — {name}"));
                        }
                        view.enter(Some(session), window, cx);
                    }
                    Err(error) => {
                        view.error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

impl Render for Startup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(desktop) = &self.desktop {
            return desktop.clone().into_any_element();
        }
        let waiting = self.pending.is_some();
        let message = self.error.or_else(|| self.config.as_ref().err().copied());
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(white())
            .text_color(rgb(INK))
            .child(
                column()
                    .w(px(380.))
                    .items_center()
                    .gap_4()
                    .p_6()
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded_xl()
                    .child(brand_logo(56.))
                    .child(div().text_xl().font_semibold().child("Welcome to Loccle"))
                    .child(div().text_sm().text_center().text_color(rgb(MUTED)).child(
                        "Sign in with Appwrite in your browser, or skip to use Loccle locally.",
                    ))
                    .child(
                        row()
                            .child(
                                Button::new("startup-login")
                                    .primary()
                                    .disabled(waiting || self.config.is_err())
                                    .label("Login")
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.login(window, cx)),
                                    ),
                            )
                            .child(Button::new("startup-skip").label("Skip").on_click(
                                cx.listener(|view, _, window, cx| view.enter(None, window, cx)),
                            )),
                    )
                    .when(waiting, |el| {
                        el.child(div().text_sm().text_color(rgb(MUTED)).child(
                            "Waiting for your browser. You can still skip and continue locally.",
                        ))
                    })
                    .when_some(message, |el, message| {
                        el.child(div().text_sm().text_color(rgb(MUTED)).child(message))
                    }),
            )
            .into_any_element()
    }
}
