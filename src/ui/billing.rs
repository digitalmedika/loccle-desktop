use std::time::Duration;

use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    prelude::FluentBuilder as _,
    *,
};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::{ACCENT, Desktop, INK, LINE, MUTED, PALE, SettingsTab, column, icon, row};
use crate::{
    auth,
    billing::{
        self, BillingStatus, CloudModel, QrImageHandle, QrisOrder, TopUpConfig,
        estimate_credit_usd, format_idr,
    },
    provider::{Profile, Provider},
};

pub(super) struct ActiveQrisOrder {
    pub order: QrisOrder,
    pub qr_image: Option<QrImageHandle>,
    pub paid: bool,
}

pub(super) struct BillingState {
    pub validating_session: bool,
    pub loading_status: bool,
    pub activating_cloud: bool,
    pub creating_order: bool,
    pub checking_order: bool,
    pub regenerating_qr: bool,
    pub prefer_local: bool,
    pub status: Option<BillingStatus>,
    pub cloud_models: Vec<CloudModel>,
    pub amount_input: Entity<InputState>,
    pub active_order: Option<ActiveQrisOrder>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub poll_guard: Option<DropGuard>,
}

impl BillingState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let amount_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("50000")
                .default_value("50000")
        });
        Self {
            validating_session: false,
            loading_status: false,
            activating_cloud: false,
            creating_order: false,
            checking_order: false,
            regenerating_qr: false,
            prefer_local: false,
            status: None,
            cloud_models: Vec::new(),
            amount_input,
            active_order: None,
            notice: None,
            error: None,
            poll_guard: None,
        }
    }

    pub fn topup_config(&self) -> TopUpConfig {
        self.status
            .as_ref()
            .map(|s| s.topup_config.clone())
            .unwrap_or_default()
    }

    pub fn stop_polling(&mut self) {
        self.poll_guard = None;
    }

    pub fn clear_on_logout(&mut self) {
        self.stop_polling();
        self.validating_session = false;
        self.loading_status = false;
        self.activating_cloud = false;
        self.creating_order = false;
        self.checking_order = false;
        self.regenerating_qr = false;
        self.prefer_local = false;
        self.status = None;
        self.cloud_models.clear();
        self.active_order = None;
        self.notice = None;
        self.error = None;
    }

    pub fn is_connecting_cloud(&self) -> bool {
        self.validating_session || self.loading_status || self.activating_cloud
    }
}

impl Desktop {
    pub(super) fn start_in_app_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(config) = self.auth_config.clone() else {
            self.billing.error = self.auth_config.as_ref().err().map(|e| (*e).to_owned());
            cx.notify();
            return;
        };
        if self.login_pending.is_some() {
            return;
        }
        self.billing.error = None;
        self.billing.notice = None;
        let cancel = CancellationToken::new();
        let result = auth::start(config, cancel.clone());
        self.login_pending = Some(cancel.drop_guard());
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = result
                .await
                .unwrap_or(Err("Could not start Appwrite sign-in."));
            let _ = view.update_in(cx, |view, window, cx| {
                view.login_pending = None;
                match result {
                    Ok(session) => {
                        if let Ok(cfg) = &view.auth_config {
                            auth::save_session(cfg, &session);
                        }
                        let name = session.display_name().to_owned();
                        window.set_window_title(&format!("Loccle — {name}"));
                        view.session = Some(session);
                        view.billing.prefer_local = false;
                        view.billing.error = None;
                        view.billing.notice = Some(format!("Masuk sebagai {name}."));
                        view.refresh_billing_status(cx);
                    }
                    Err(error) => {
                        view.billing.error = Some(error.to_owned());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn validate_restored_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Ok(auth_config)) = (self.session.clone(), self.auth_config.clone())
        else {
            return;
        };
        self.billing.validating_session = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| auth::SessionValidationError::Network(e.to_string()))?;
                    rt.block_on(session.validate(&auth_config))
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.billing.validating_session = false;
                if view.session.is_none() {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(updated) => {
                        if let Ok(cfg) = &view.auth_config {
                            auth::save_session(cfg, &updated);
                        }
                        let name = updated.display_name().to_owned();
                        if !name.is_empty() {
                            window.set_window_title(&format!("Loccle — {name}"));
                        }
                        view.session = Some(updated);
                        view.refresh_billing_status(cx);
                    }
                    Err(auth::SessionValidationError::Expired) => {
                        if let Ok(cfg) = &view.auth_config {
                            auth::clear_stored_session(cfg);
                        }
                        view.session = None;
                        if view.provider.is_cloud() {
                            view.switch_to_local_provider();
                        }
                        view.billing.clear_on_logout();
                        view.billing.error = Some(
                            "Sesi Appwrite sebelumnya sudah berakhir. Silakan login kembali."
                                .into(),
                        );
                        window.set_window_title("Loccle");
                        cx.notify();
                    }
                    Err(auth::SessionValidationError::Network(_)) => {
                        // Keep stored session when offline; retry balance fetch quietly.
                        view.refresh_billing_status(cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn logout_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.login_pending = None;
        let session = self.session.take();
        let auth_config = self.auth_config.clone().ok();
        if let Some(cfg) = &auth_config {
            auth::clear_stored_session(cfg);
        }
        if self.provider.is_cloud() {
            self.switch_to_local_provider();
        }
        self.billing.clear_on_logout();
        window.set_window_title("Loccle");
        cx.notify();

        if let (Some(session), Some(config)) = (session, auth_config) {
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(session.logout(&config));
                }
            });
        }
    }

    pub(super) fn switch_to_local_provider(&mut self) {
        if let Some(profile) = self.profile.clone() {
            self.provider = self.environment.with_profile(profile, None);
        } else {
            self.provider = self.environment.clone();
        }
    }

    pub(super) fn refresh_billing_status(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Ok(auth_config), Ok(billing_config)) = (
            self.session.clone(),
            self.auth_config.clone(),
            self.billing_config.clone(),
        ) else {
            if let Err(err) = self.billing_config {
                self.billing.error = Some(err.to_owned());
                cx.notify();
            }
            return;
        };
        if self.billing.loading_status {
            return;
        }
        self.billing.loading_status = true;
        cx.notify();

        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    billing::run_blocking(billing::fetch_status(
                        &billing_config,
                        &auth_config,
                        &session,
                    ))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.billing.loading_status = false;
                if view.session.is_none() {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(status) => {
                        let wallet_active = status.wallet.is_active();
                        if !status.models.is_empty() {
                            view.billing.cloud_models = status.models.clone();
                        }
                        view.billing.status = Some(status);
                        view.billing.error = None;
                        view.apply_default_cloud_model(wallet_active, cx);
                    }
                    Err(err) => {
                        view.billing.error = Some(err.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// When Loccle Cloud has models available and the user has not configured a
    /// BYOK provider or explicitly switched back to local mode, default to a
    /// Loccle Cloud model instead of the local Demo model.
    pub(super) fn apply_default_cloud_model(&mut self, wallet_active: bool, cx: &mut Context<Self>) {
        match decide_default_cloud_action(
            self.session.is_some(),
            self.billing.prefer_local,
            &self.provider,
            &self.billing.cloud_models,
            wallet_active,
        ) {
            DefaultCloudAction::None => {}
            DefaultCloudAction::SelectPending(model) => {
                if let Some(pending) = Provider::managed_pending(&model) {
                    self.provider = pending;
                }
            }
            DefaultCloudAction::SelectPendingAndActivate(model) => {
                if let Some(pending) = Provider::managed_pending(&model) {
                    self.provider = pending;
                }
                self.activate_loccle_cloud_internal(None, true, cx);
            }
            DefaultCloudAction::Activate => {
                self.activate_loccle_cloud_internal(None, true, cx);
            }
        }
    }

    pub(super) fn activate_loccle_cloud(&mut self, cx: &mut Context<Self>) {
        self.activate_loccle_cloud_with_model(None, cx);
    }

    pub(super) fn activate_loccle_cloud_with_model(
        &mut self,
        desired_model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.billing.prefer_local = false;
        self.activate_loccle_cloud_internal(desired_model, false, cx);
    }

    fn activate_loccle_cloud_internal(
        &mut self,
        desired_model: Option<String>,
        auto: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(session), Ok(auth_config), Ok(billing_config)) = (
            self.session.clone(),
            self.auth_config.clone(),
            self.billing_config.clone(),
        ) else {
            return;
        };
        if self.billing.activating_cloud || self.run.is_some() {
            return;
        }
        self.billing.activating_cloud = true;
        if !auto {
            self.billing.error = None;
            self.billing.notice = None;
        }
        cx.notify();

        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    billing::run_blocking(async {
                        let creds = billing::fetch_runtime_credentials(
                            &billing_config,
                            &auth_config,
                            &session,
                        )
                        .await?;
                        let models = if !creds.models.is_empty() {
                            creds.models.clone()
                        } else {
                            billing::fetch_available_models(&creds.base_url, &creds.api_key)
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .map(CloudModel::from_id)
                                .collect()
                        };
                        Ok((creds, models))
                    })
                })
                .await;

            let _ = view.update(cx, |view, cx| {
                view.billing.activating_cloud = false;
                if view.session.is_none() {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((creds, models)) => {
                        if let Some(status) = view.billing.status.as_mut() {
                            status.wallet = creds.wallet.clone();
                        }
                        if !models.is_empty() {
                            view.billing.cloud_models = models.clone();
                        }
                        if auto
                            && (view.billing.prefer_local
                                || !(view.provider.is_demo() || view.provider.is_managed_pending()))
                        {
                            cx.notify();
                            return;
                        }
                        let preferred_model = desired_model.or_else(|| {
                            view.provider
                                .is_cloud()
                                .then(|| view.provider.label().to_owned())
                        });
                        let chosen = preferred_model
                            .filter(|m| models.is_empty() || models.iter().any(|cm| cm.id == *m))
                            .or_else(|| models.first().map(|cm| cm.id.clone()));

                        match chosen {
                            Some(model) => {
                                match Provider::managed(&creds.base_url, &model, creds.api_key) {
                                    Ok(provider) => {
                                        view.provider = provider;
                                        view.error = None;
                                        if !auto {
                                            view.billing.notice = Some(format!(
                                                "Loccle Cloud aktif dengan model `{model}`."
                                            ));
                                        }
                                    }
                                    Err(err) => {
                                        if !auto {
                                            view.billing.error = Some(err.to_owned());
                                        }
                                    }
                                }
                            }
                            None => {
                                if !auto {
                                    view.billing.error = Some(
                                        "Saldo Anda aktif, tetapi belum ada model yang tersedia di Loccle Cloud saat ini."
                                            .into(),
                                    );
                                }
                            }
                        }
                    }
                    Err(err) => {
                        if !auto {
                            view.billing.error = Some(err.message);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn select_cloud_model_from_picker(
        &mut self,
        model_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_menu_open = false;
        self.billing.prefer_local = false;
        if let Some(updated) = self.provider.with_managed_model(&model_id) {
            self.provider = updated;
            self.error = None;
            self.input.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
            return;
        }
        let has_balance = self
            .billing
            .status
            .as_ref()
            .is_some_and(|s| s.wallet.is_active());
        if let Some(pending) = Provider::managed_pending(&model_id) {
            self.provider = pending;
        }
        self.error = None;
        if has_balance {
            self.activate_loccle_cloud_with_model(Some(model_id), cx);
            self.input.update(cx, |state, cx| state.focus(window, cx));
        } else {
            self.open_settings(window, cx);
            self.settings_tab = SettingsTab::LoccleCloud;
            self.billing.notice = Some(format!(
                "Top up saldo QRIS terlebih dahulu untuk memakai model `{model_id}` di Loccle Cloud."
            ));
            cx.notify();
        }
    }

    pub(super) fn configured_byok_profiles(&self) -> Vec<(Profile, &'static str)> {
        let mut items = Vec::new();
        if let Some(saved) = &self.profile {
            items.push((saved.clone(), "BYOK · Saved profile"));
        }
        if let Some(env_profile) = self.environment.profile() {
            let duplicate = items
                .iter()
                .any(|(p, _)| p.model == env_profile.model && p.same_endpoint(env_profile));
            if !duplicate {
                items.push((env_profile.clone(), "BYOK · Environment"));
            }
        }
        items
    }

    pub(super) fn select_byok_profile_from_picker(
        &mut self,
        profile: Profile,
        is_environment: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_menu_open = false;
        self.billing.prefer_local = true;
        if is_environment {
            self.provider = self.environment.clone();
        } else {
            let fallback = if self
                .provider
                .profile()
                .is_some_and(|p| p.same_endpoint(&profile))
            {
                &self.provider
            } else {
                &self.environment
            };
            self.provider = fallback.with_profile(profile, None);
        }
        self.error = None;
        self.input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn model_picker_panel(&self, cx: &Context<Self>) -> impl IntoElement {
        let query = self
            .model_search
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let active_model = self.provider.label();
        let is_cloud = self.provider.is_cloud();
        let logged_in = self.session.is_some();

        let cloud_matches: Vec<&CloudModel> = if logged_in {
            self.billing
                .cloud_models
                .iter()
                .filter(|m| {
                    query.is_empty()
                        || m.id.to_ascii_lowercase().contains(&query)
                        || "loccle cloud".contains(&query)
                        || m.mode
                            .as_deref()
                            .is_some_and(|mode| mode.to_ascii_lowercase().contains(&query))
                })
                .collect()
        } else {
            Vec::new()
        };

        let byok_all = self.configured_byok_profiles();
        let byok_matches: Vec<(Profile, &'static str)> = byok_all
            .into_iter()
            .filter(|(p, label)| {
                query.is_empty()
                    || p.model.to_ascii_lowercase().contains(&query)
                    || p.id.to_ascii_lowercase().contains(&query)
                    || p.base_url.to_ascii_lowercase().contains(&query)
                    || label.to_ascii_lowercase().contains(&query)
                    || "byok".contains(&query)
            })
            .collect();

        let mut list = column()
            .id("model-picker-list")
            .px_4()
            .pb_4()
            .max_h(px(380.))
            .overflow_y_scroll()
            .gap_2();

        if logged_in {
            let balance_label = self
                .billing
                .status
                .as_ref()
                .map(|s| format!("USD {:.4}", s.wallet.remaining_usd))
                .unwrap_or_else(|| {
                    if self.billing.loading_status {
                        "Memuat…".into()
                    } else {
                        "USD 0.0000".into()
                    }
                });
            list = list.child(
                row()
                    .justify_between()
                    .px_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(ACCENT))
                            .child("Loccle Cloud"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("Saldo: {balance_label}")),
                    ),
            );

            if cloud_matches.is_empty() {
                let empty_msg = if self.billing.loading_status {
                    "Memuat daftar model Loccle Cloud…"
                } else if self.billing.cloud_models.is_empty() {
                    "Belum ada model aktif di Loccle Cloud."
                } else {
                    "Tidak ada model Loccle Cloud yang cocok."
                };
                list = list.child(div().px_2().py_1().text_xs().text_color(rgb(MUTED)).child(empty_msg));
            } else {
                for model in &cloud_matches {
                    let selected = is_cloud && active_model == model.id;
                    let model_id = model.id.clone();
                    let pricing = model.pricing_summary();
                    list = list.child(
                        row()
                            .id(SharedString::from(format!("pick-cloud-model-{}", model.id)))
                            .cursor_pointer()
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .border_1()
                            .when(selected, |el| el.bg(rgb(PALE)).border_color(rgb(ACCENT)))
                            .when(!selected, |el| {
                                el.bg(rgb(0xfafafd))
                                    .border_color(rgb(LINE))
                                    .hover(|h| h.bg(rgb(0xf3f3f8)).border_color(rgb(0xcbcad8)))
                            })
                            .child(icon("cpu", if selected { ACCENT } else { MUTED }, 15.))
                            .child(
                                column()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if selected { rgb(ACCENT) } else { rgb(INK) })
                                            .truncate()
                                            .child(model.id.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .truncate()
                                            .child(pricing),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(rgb(PALE))
                                    .text_color(rgb(ACCENT))
                                    .child("Cloud"),
                            )
                            .when(selected, |el| el.child(icon("check", ACCENT, 14.)))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.select_cloud_model_from_picker(model_id.clone(), window, cx);
                            })),
                    );
                }
            }
        }

        if !byok_matches.is_empty() {
            list = list.child(
                div()
                    .px_1()
                    .when(logged_in, |el| el.pt_1())
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(MUTED))
                    .child("BYOK"),
            );
            for (idx, (profile, source_label)) in byok_matches.into_iter().enumerate() {
                let selected = !is_cloud
                    && self
                        .provider
                        .profile()
                        .is_some_and(|p| p.model == profile.model && p.same_endpoint(&profile));
                let is_env = source_label.contains("Environment");
                let subtitle = format!("{source_label} · {} · {}", profile.id, profile.base_url);
                let chosen_profile = profile.clone();
                list = list.child(
                    row()
                        .id(SharedString::from(format!(
                            "pick-byok-model-{idx}-{}",
                            profile.model
                        )))
                        .cursor_pointer()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .border_1()
                        .when(selected, |el| el.bg(rgb(PALE)).border_color(rgb(ACCENT)))
                        .when(!selected, |el| {
                            el.bg(rgb(0xfafafd))
                                .border_color(rgb(LINE))
                                .hover(|h| h.bg(rgb(0xf3f3f8)).border_color(rgb(0xcbcad8)))
                        })
                        .child(icon(
                            "sliders-horizontal",
                            if selected { ACCENT } else { MUTED },
                            15.,
                        ))
                        .child(
                            column()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if selected { rgb(ACCENT) } else { rgb(INK) })
                                        .truncate()
                                        .child(profile.model.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .truncate()
                                        .child(subtitle),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .bg(rgb(0xf0f0f5))
                                .text_color(rgb(MUTED))
                                .child("BYOK"),
                        )
                        .when(selected, |el| el.child(icon("check", ACCENT, 14.)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.select_byok_profile_from_picker(
                                chosen_profile.clone(),
                                is_env,
                                window,
                                cx,
                            );
                        })),
                );
            }
        } else if !logged_in {
            list = list.child(
                row()
                    .justify_between()
                    .px_2()
                    .py_2()
                    .child(div().text_xs().text_color(rgb(MUTED)).child(
                        if query.is_empty() {
                            "Belum ada model BYOK terkonfigurasi. Masuk ke Loccle Cloud atau atur BYOK di Settings."
                        } else {
                            "Tidak ada model yang cocok dengan pencarian."
                        },
                    ))
                    .child(
                        Button::new("picker-open-settings")
                            .label("Buka Settings")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.model_menu_open = false;
                                view.open_settings(window, cx);
                            })),
                    ),
            );
        }

        div()
            .id("model-picker-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(rgba(0x16182266))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.model_menu_open = false;
                    view.input.update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                }),
            )
            .child(
                column()
                    .w(px(560.))
                    .max_w_full()
                    .overflow_hidden()
                    .rounded_2xl()
                    .border_1()
                    .border_color(rgb(0xd4d4e0))
                    .bg(white())
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        row()
                            .px_4()
                            .py_3()
                            .bg(rgb(0xf6f6fa))
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .justify_between()
                            .child(
                                row()
                                    .gap_2()
                                    .child(icon("cpu", ACCENT, 16.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(INK))
                                            .child("Pilih Model"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("close-model-menu")
                                    .cursor_pointer()
                                    .p_1()
                                    .rounded_md()
                                    .hover(|h| h.bg(rgb(0xeaeaf2)))
                                    .child(icon("x", MUTED, 14.))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.model_menu_open = false;
                                        view.input.update(cx, |state, cx| state.focus(window, cx));
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .px_4()
                            .pt_3()
                            .pb_2()
                            .child(Input::new(&self.model_search).aria_label("Search models")),
                    )
                    .child(list)
                    .child(
                        row()
                            .px_4()
                            .py_2()
                            .bg(rgb(0xf6f6fa))
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("Tekan Esc atau klik di luar untuk menutup"),
                            )
                            .child(
                                div()
                                    .id("model-modal-open-settings")
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(ACCENT))
                                    .hover(|h| h.underline())
                                    .child("Pengaturan & Top Up")
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.model_menu_open = false;
                                        view.open_settings(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    fn create_qris_topup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Ok(auth_config), Ok(billing_config)) = (
            self.session.clone(),
            self.auth_config.clone(),
            self.billing_config.clone(),
        ) else {
            return;
        };
        if self.billing.creating_order {
            return;
        }
        let raw_amount = self
            .billing
            .amount_input
            .read(cx)
            .value()
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect::<String>();
        let Ok(amount_idr) = raw_amount.parse::<i64>() else {
            self.billing.error = Some("Masukkan nominal top-up dalam angka Rupiah.".into());
            cx.notify();
            return;
        };
        let cfg = self.billing.topup_config();
        if amount_idr < cfg.min_topup_idr || amount_idr > cfg.max_topup_idr {
            self.billing.error = Some(format!(
                "Nominal harus antara {} dan {}.",
                format_idr(cfg.min_topup_idr),
                format_idr(cfg.max_topup_idr),
            ));
            cx.notify();
            return;
        }
        if cfg.step_idr > 0 && amount_idr % cfg.step_idr != 0 {
            self.billing.error = Some(format!(
                "Nominal harus kelipatan {}.",
                format_idr(cfg.step_idr)
            ));
            cx.notify();
            return;
        }

        self.billing.creating_order = true;
        self.billing.error = None;
        self.billing.notice = None;
        self.billing.stop_polling();
        cx.notify();

        cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let order = billing::run_blocking(billing::create_qris_order(
                        &billing_config,
                        &auth_config,
                        &session,
                        amount_idr,
                    ))?;
                    let qr_image = order
                        .qr_content
                        .as_deref()
                        .and_then(|qr| billing::write_qris_temp_png(qr).ok());
                    Ok::<_, billing::ApiError>((order, qr_image))
                })
                .await;

            let _ = view.update_in(cx, |view, window, cx| {
                view.billing.creating_order = false;
                match result {
                    Ok((order, qr_image)) => {
                        let order_id = order.order_id.clone();
                        view.billing.active_order = Some(ActiveQrisOrder {
                            order,
                            qr_image,
                            paid: false,
                        });
                        view.start_order_polling(order_id, window, cx);
                    }
                    Err(err) => {
                        view.billing.error = Some(err.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_order_polling(
        &mut self,
        order_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(session), Ok(auth_config), Ok(billing_config)) = (
            self.session.clone(),
            self.auth_config.clone(),
            self.billing_config.clone(),
        ) else {
            return;
        };
        let cancel = CancellationToken::new();
        self.billing.poll_guard = Some(cancel.clone().drop_guard());

        cx.spawn_in(window, async move |view, cx| {
            for _ in 0..180 {
                cx.background_executor().timer(Duration::from_secs(4)).await;
                if cancel.is_cancelled() {
                    return;
                }
                let billing_cfg = billing_config.clone();
                let auth_cfg = auth_config.clone();
                let sess = session.clone();
                let oid = order_id.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        billing::run_blocking(billing::check_order_status(
                            &billing_cfg,
                            &auth_cfg,
                            &sess,
                            &oid,
                        ))
                    })
                    .await;
                if cancel.is_cancelled() {
                    return;
                }
                let mut should_stop = false;
                let updated = view.update_in(cx, |view, _, cx| {
                    if view.settings.is_none() {
                        should_stop = true;
                        return;
                    }
                    if let Ok(check) = result {
                        should_stop = view.apply_order_check_result(check, cx);
                    }
                    cx.notify();
                });
                if updated.is_err() || should_stop {
                    return;
                }
            }
        })
        .detach();
    }

    fn apply_order_check_result(
        &mut self,
        check: billing::OrderCheckResult,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_current = self
            .billing
            .active_order
            .as_ref()
            .is_some_and(|a| a.order.order_id == check.order_id);
        if !is_current {
            return true;
        }
        if check.status == "paid" {
            self.billing.stop_polling();
            if let Some(active) = self.billing.active_order.as_mut() {
                active.order.status = "paid".into();
                active.paid = true;
            }
            if let Some(wallet) = check.wallet
                && let Some(status) = self.billing.status.as_mut()
            {
                status.wallet = wallet;
            }
            self.billing.prefer_local = false;
            self.billing.notice =
                Some("Pembayaran QRIS lunas! Saldo Loccle Cloud Anda sudah diperbarui.".into());
            self.refresh_billing_status(cx);
            return true;
        }
        if check.status == "expired" || check.status == "failed" {
            self.billing.stop_polling();
            if let Some(active) = self.billing.active_order.as_mut() {
                active.order.status = check.status;
            }
            self.billing.error =
                Some("Tagihan QRIS telah kedaluwarsa. Silakan buat order baru.".into());
            return true;
        }
        false
    }

    fn check_active_order_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Ok(auth_config), Ok(billing_config), Some(order_id)) = (
            self.session.clone(),
            self.auth_config.clone(),
            self.billing_config.clone(),
            self.billing
                .active_order
                .as_ref()
                .map(|a| a.order.order_id.clone()),
        ) else {
            return;
        };
        if self.billing.checking_order {
            return;
        }
        self.billing.checking_order = true;
        self.billing.error = None;
        cx.notify();

        cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    billing::run_blocking(billing::check_order_status(
                        &billing_config,
                        &auth_config,
                        &session,
                        &order_id,
                    ))
                })
                .await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.billing.checking_order = false;
                match result {
                    Ok(check) => {
                        let done = view.apply_order_check_result(check, cx);
                        if !done {
                            view.billing.notice = Some(
                                "Pembayaran belum diterima. Coba cek lagi setelah transfer.".into(),
                            );
                        }
                    }
                    Err(err) => {
                        view.billing.error = Some(err.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn regenerate_active_qr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Ok(auth_config), Ok(billing_config), Some(order_id)) = (
            self.session.clone(),
            self.auth_config.clone(),
            self.billing_config.clone(),
            self.billing
                .active_order
                .as_ref()
                .map(|a| a.order.order_id.clone()),
        ) else {
            return;
        };
        if self.billing.regenerating_qr {
            return;
        }
        self.billing.regenerating_qr = true;
        self.billing.error = None;
        cx.notify();

        cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let refreshed = billing::run_blocking(billing::regenerate_qr(
                        &billing_config,
                        &auth_config,
                        &session,
                        &order_id,
                    ))?;
                    let qr_image = refreshed
                        .qr_content
                        .as_deref()
                        .and_then(|qr| billing::write_qris_temp_png(qr).ok());
                    Ok::<_, billing::ApiError>((refreshed, qr_image))
                })
                .await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.billing.regenerating_qr = false;
                match result {
                    Ok((refreshed, qr_image)) => {
                        if let Some(active) = view.billing.active_order.as_mut() {
                            if let Some(qr) = refreshed.qr_content {
                                active.order.qr_content = Some(qr);
                            }
                            if let Some(exp) = refreshed.expires_at {
                                active.order.expires_at = Some(exp);
                            }
                            if qr_image.is_some() {
                                active.qr_image = qr_image;
                            }
                        }
                        view.billing.notice = Some("Kode QRIS berhasil diperbarui.".into());
                    }
                    Err(err) => {
                        view.billing.error = Some(err.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cloud_sub_label(&self) -> String {
        match &self.session {
            None => {
                if self.login_pending.is_some() {
                    "Logging in…".into()
                } else {
                    "Login · QRIS".into()
                }
            }
            Some(_) => self
                .billing
                .status
                .as_ref()
                .map(|s| format!("USD {:.4}", s.wallet.remaining_usd))
                .unwrap_or_else(|| {
                    if self.billing.loading_status {
                        "Memuat saldo…".into()
                    } else {
                        "Saldo & QRIS".into()
                    }
                }),
        }
    }

    pub(super) fn billing_tab_content(&self, cx: &Context<Self>) -> impl IntoElement {
        let cfg = self.billing.topup_config();
        let entered_amount = self
            .billing
            .amount_input
            .read(cx)
            .value()
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<i64>()
            .ok();
        let preview_usd = entered_amount
            .filter(|&a| a >= cfg.min_topup_idr && a <= cfg.max_topup_idr)
            .map(|a| estimate_credit_usd(a, &cfg));

        let mut content = column()
            .id("billing-panel-scroll")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .items_center()
            .py_8()
            .px_6()
            .gap_5();

        if let Some(notice) = &self.billing.notice {
            content = content.child(
                div()
                    .w_full()
                    .max_w(px(620.))
                    .px_4()
                    .py_3()
                    .rounded_xl()
                    .bg(rgb(0xecfdf3))
                    .border_1()
                    .border_color(rgb(0xabefc6))
                    .text_xs()
                    .text_color(rgb(0x067647))
                    .child(notice.clone()),
            );
        }

        if let Some(err) = &self.billing.error {
            content = content.child(
                div()
                    .w_full()
                    .max_w(px(620.))
                    .px_4()
                    .py_3()
                    .rounded_xl()
                    .bg(rgb(0xffeeee))
                    .border_1()
                    .border_color(rgb(0xfecaca))
                    .text_xs()
                    .text_color(rgb(0x991b1b))
                    .child(err.clone()),
            );
        }

        // Card 1: Account & Balance
        let account_card = match &self.session {
            None => {
                let waiting = self.login_pending.is_some();
                column()
                    .w_full()
                    .max_w(px(620.))
                    .bg(white())
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(LINE))
                    .shadow_xs()
                    .p_5()
                    .gap_4()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Masuk untuk Menggunakan Saldo Loccle Cloud"),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child(
                        "Anda tetap bisa memakai Loccle Desktop tanpa login (Demo lokal atau tab BYOK). Untuk top-up saldo QRIS dan memakai semua model di Loccle Cloud, masuk dengan akun Appwrite terlebih dahulu.",
                    ))
                    .child(
                        row()
                            .gap_2()
                            .child(
                                Button::new("billing-login-btn")
                                    .primary()
                                    .disabled(waiting || self.auth_config.is_err())
                                    .label(if waiting {
                                        "Menunggu login di browser…"
                                    } else {
                                        "Masuk dengan Appwrite"
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.start_in_app_login(window, cx)
                                    })),
                            )
                            .child(Button::new("billing-stay-guest").label("Tetap Guest").on_click(
                                cx.listener(|view, _, window, cx| view.close_settings(window, cx)),
                            )),
                    )
            }
            Some(session) => {
                let wallet = self.billing.status.as_ref().map(|s| &s.wallet);
                let remaining_usd = wallet.map_or(0.0, |w| w.remaining_usd);
                let spend_usd = wallet.map_or(0.0, |w| w.spend_usd);
                let total_usd = wallet.map_or(0.0, |w| w.total_credited_usd);
                let is_active = wallet.is_some_and(|w| w.is_active());

                column()
                    .w_full()
                    .max_w(px(620.))
                    .bg(white())
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(LINE))
                    .shadow_xs()
                    .p_5()
                    .gap_4()
                    .child(
                        row()
                            .justify_between()
                            .child(
                                column()
                                    .gap_1()
                                    .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                                        "Akun Appwrite · {}",
                                        session.display_name()
                                    )))
                                    .child(
                                        div()
                                            .text_2xl()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(INK))
                                            .child(format!("USD {remaining_usd:.4}")),
                                    )
                                    .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                                        "Terpakai USD {spend_usd:.4} · Total USD {total_usd:.4}"
                                    ))),
                            )
                            .child(
                                row()
                                    .gap_2()
                                    .child(
                                        Button::new("billing-refresh")
                                            .disabled(self.billing.loading_status)
                                            .label(if self.billing.loading_status {
                                                "Memuat…"
                                            } else {
                                                "Refresh"
                                            })
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.refresh_billing_status(cx)
                                            })),
                                    )
                                    .child(Button::new("billing-logout").label("Logout").on_click(
                                        cx.listener(|view, _, window, cx| {
                                            view.logout_account(window, cx)
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .pt_3()
                            .border_t_1()
                            .border_color(rgb(0xf0f0f5))
                            .flex_wrap()
                            .gap_2()
                            .when(!self.provider.is_managed(), |el| {
                                el.child(
                                    Button::new("activate-cloud-btn")
                                        .primary()
                                        .disabled(!is_active || self.billing.activating_cloud)
                                        .label(if self.billing.activating_cloud {
                                            "Menghubungkan…"
                                        } else {
                                            "Gunakan Loccle Cloud"
                                        })
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.activate_loccle_cloud(cx)
                                        })),
                                )
                            })
                            .when(self.provider.is_managed(), |el| {
                                el.child(
                                    Button::new("reload-cloud-models")
                                        .disabled(self.billing.activating_cloud)
                                        .label("Muat Ulang Model")
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.activate_loccle_cloud(cx)
                                        })),
                                )
                            })
                            .when(self.provider.is_cloud(), |el| {
                                el.child(
                                    Button::new("switch-local-btn")
                                        .label("Kembali ke BYOK / Lokal")
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.billing.prefer_local = true;
                                            view.switch_to_local_provider();
                                            view.billing.notice =
                                                Some("Beralih ke provider lokal / BYOK.".into());
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
            }
        };

        content = content.child(account_card);

        // Card 2: Loccle Cloud Models (when available)
        if self.session.is_some()
            && (!self.billing.cloud_models.is_empty() || self.provider.is_cloud())
        {
            let active_model = self.provider.label().to_owned();
            content = content.child(
                column()
                    .w_full()
                    .max_w(px(620.))
                    .bg(white())
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(LINE))
                    .shadow_xs()
                    .p_5()
                    .gap_3()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Model Loccle Cloud (Semua Model Tersedia)"),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child(
                        "Selama saldo mencukupi, Anda bebas berpindah antar semua model yang aktif di Loccle Cloud.",
                    ))
                    .child(row().flex_wrap().gap_2().children(
                        self.billing.cloud_models.iter().map(|model| {
                            let selected = self.provider.is_cloud() && active_model == model.id;
                            let id = model.id.clone();
                            let pricing = model.pricing_summary();
                            column()
                                .id(SharedString::from(format!("cloud-model-{}", model.id)))
                                .cursor_pointer()
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .border_1()
                                .when(selected, |el| {
                                    el.bg(rgb(PALE))
                                        .border_color(rgb(ACCENT))
                                        .text_color(rgb(ACCENT))
                                })
                                .when(!selected, |el| {
                                    el.bg(rgb(0xfafafd))
                                        .border_color(rgb(LINE))
                                        .text_color(rgb(INK))
                                        .hover(|h| h.bg(rgb(0xf2f2f7)))
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(model.id.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(pricing),
                                )
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.billing.prefer_local = false;
                                    if let Some(updated) = view.provider.with_managed_model(&id) {
                                        view.provider = updated;
                                        view.error = None;
                                        view.billing.notice =
                                            Some(format!("Model aktif diganti ke `{id}`."));
                                        cx.notify();
                                    } else {
                                        let has_balance = view
                                            .billing
                                            .status
                                            .as_ref()
                                            .is_some_and(|s| s.wallet.is_active());
                                        if let Some(pending) = Provider::managed_pending(&id) {
                                            view.provider = pending;
                                        }
                                        view.error = None;
                                        if has_balance {
                                            view.activate_loccle_cloud_with_model(
                                                Some(id.clone()),
                                                cx,
                                            );
                                        } else {
                                            view.billing.notice = Some(format!(
                                                "Model `{id}` dipilih. Top up saldo QRIS terlebih dahulu untuk mulai menggunakan Loccle Cloud."
                                            ));
                                            cx.notify();
                                        }
                                    }
                                }))
                        }),
                    )),
            );
        }

        // Card 3: QRIS Top-Up (when logged in)
        if self.session.is_some() {
            let topup_card = match &self.billing.active_order {
                Some(active) if active.paid => column()
                    .w_full()
                    .max_w(px(620.))
                    .bg(white())
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(0xabefc6))
                    .shadow_xs()
                    .p_5()
                    .gap_4()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0x067647))
                            .child("Pembayaran QRIS Lunas"),
                    )
                    .child(div().text_sm().text_color(rgb(INK)).child(format!(
                        "Order {} (+USD {:.4}) telah dikreditkan ke saldo Anda.",
                        active.order.order_id, active.order.credit_usd
                    )))
                    .child(
                        row()
                            .gap_2()
                            .child(
                                Button::new("use-cloud-after-pay")
                                    .primary()
                                    .label("Gunakan Loccle Cloud Sekarang")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.activate_loccle_cloud(cx)
                                    })),
                            )
                            .child(
                                Button::new("topup-again-btn")
                                    .label("Top Up Lagi")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.billing.active_order = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
                Some(active) => {
                    let hosted_url = active.order.hosted_url.clone();
                    let qr_path = active.qr_image.as_ref().map(|h| h.path.clone());
                    column()
                        .w_full()
                        .max_w(px(620.))
                        .bg(white())
                        .rounded_xl()
                        .border_1()
                        .border_color(rgb(LINE))
                        .shadow_xs()
                        .p_5()
                        .gap_4()
                        .child(
                            row()
                                .justify_between()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Scan QRIS untuk Membayar"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(rgb(PALE))
                                        .text_color(rgb(ACCENT))
                                        .child(active.order.order_id.clone()),
                                ),
                        )
                        .child(
                            column()
                                .items_center()
                                .gap_3()
                                .py_2()
                                .when_some(qr_path, |col, path| {
                                    col.child(
                                        div()
                                            .p_3()
                                            .bg(white())
                                            .rounded_xl()
                                            .border_1()
                                            .border_color(rgb(LINE))
                                            .child(
                                                img(path)
                                                    .size(px(230.))
                                                    .object_fit(ObjectFit::Contain),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xl()
                                        .font_weight(FontWeight::BOLD)
                                        .child(format_idr(active.order.amount_idr)),
                                )
                                .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                                    "Kredit LLM: +USD {:.4} · Menunggu pembayaran (cek otomatis tiap 4 detik)…",
                                    active.order.credit_usd
                                ))),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Button::new("qris-check-now")
                                        .primary()
                                        .disabled(self.billing.checking_order)
                                        .label(if self.billing.checking_order {
                                            "Mengecek…"
                                        } else {
                                            "Cek Status"
                                        })
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.check_active_order_now(window, cx)
                                        })),
                                )
                                .child(
                                    Button::new("qris-regen-btn")
                                        .disabled(self.billing.regenerating_qr)
                                        .label(if self.billing.regenerating_qr {
                                            "Memperbarui…"
                                        } else {
                                            "Perbarui QR"
                                        })
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.regenerate_active_qr(window, cx)
                                        })),
                                )
                                .when_some(hosted_url, |r, url| {
                                    r.child(
                                        Button::new("qris-open-browser")
                                            .label("Buka di Browser")
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                if open::that_detached(&url).is_err() {
                                                    view.billing.error = Some(
                                                        "Tidak bisa membuka halaman pembayaran di browser."
                                                            .into(),
                                                    );
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                })
                                .child(Button::new("qris-cancel-btn").label("Batal").on_click(
                                    cx.listener(|view, _, _, cx| {
                                        view.billing.stop_polling();
                                        view.billing.active_order = None;
                                        cx.notify();
                                    }),
                                )),
                        )
                }
                None => {
                    let amount_input = self.billing.amount_input.clone();
                    column()
                        .w_full()
                        .max_w(px(620.))
                        .bg(white())
                        .rounded_xl()
                        .border_1()
                        .border_color(rgb(LINE))
                        .shadow_xs()
                        .p_5()
                        .gap_4()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Top Up Saldo via QRIS"),
                        )
                        .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                            "Pilih nominal cepat atau masukkan nominal sendiri ({} – {}, kelipatan {}). Saldo tidak hangus dan bisa dipakai untuk semua model.",
                            format_idr(cfg.min_topup_idr),
                            format_idr(cfg.max_topup_idr),
                            format_idr(cfg.step_idr),
                        )))
                        .child(row().flex_wrap().gap_2().children(
                            cfg.presets_idr.iter().copied().map(|preset| {
                                let selected = entered_amount == Some(preset);
                                let input = amount_input.clone();
                                div()
                                    .id(SharedString::from(format!("preset-{preset}")))
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1()
                                    .rounded_lg()
                                    .border_1()
                                    .text_xs()
                                    .when(selected, |el| {
                                        el.bg(rgb(PALE))
                                            .border_color(rgb(ACCENT))
                                            .text_color(rgb(ACCENT))
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!selected, |el| {
                                        el.bg(rgb(0xfafafd))
                                            .border_color(rgb(LINE))
                                            .text_color(rgb(INK))
                                            .hover(|h| h.bg(rgb(0xf2f2f7)))
                                    })
                                    .child(format_idr(preset))
                                    .on_click(cx.listener(move |_, _, window, cx| {
                                        input.update(cx, |state, cx| {
                                            state.set_value(preset.to_string(), window, cx);
                                        });
                                        cx.notify();
                                    }))
                            }),
                        ))
                        .child(
                            column()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Nominal Top Up (IDR)"),
                                )
                                .child(
                                    Input::new(&self.billing.amount_input)
                                        .aria_label("Nominal Top Up IDR"),
                                )
                                .when_some(preview_usd, |col, usd| {
                                    col.child(div().text_xs().text_color(rgb(MUTED)).child(
                                        format!("Estimasi kredit: +USD {usd:.4}"),
                                    ))
                                }),
                        )
                        .child(
                            row().child(
                                Button::new("create-qris-btn")
                                    .primary()
                                    .disabled(self.billing.creating_order)
                                    .label(if self.billing.creating_order {
                                        "Membuat QRIS…"
                                    } else {
                                        "Buat Kode QRIS"
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.create_qris_topup(window, cx)
                                    })),
                            ),
                        )
                }
            };
            content = content.child(topup_card);
        }

        // Card 4: Recent orders
        if let Some(status) = &self.billing.status
            && !status.recent_orders.is_empty()
        {
            content = content.child(
                column()
                    .w_full()
                    .max_w(px(620.))
                    .bg(white())
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(LINE))
                    .shadow_xs()
                    .p_5()
                    .gap_3()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Riwayat Transaksi Terakhir"),
                    )
                    .children(status.recent_orders.iter().map(|ord| {
                        let paid = ord.status == "paid";
                        row()
                            .justify_between()
                            .py_1()
                            .border_t_1()
                            .border_color(rgb(0xf0f0f5))
                            .child(
                                column()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(ord.order_id.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(format!("+USD {:.4}", ord.credit_usd)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .when(paid, |el| el.bg(rgb(0xecfdf3)).text_color(rgb(0x067647)))
                                    .when(!paid, |el| el.bg(rgb(0xf0f0f5)).text_color(rgb(MUTED)))
                                    .child(ord.status.clone()),
                            )
                    })),
            );
        }

        content
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DefaultCloudAction {
    None,
    SelectPending(String),
    SelectPendingAndActivate(String),
    Activate,
}

fn decide_default_cloud_action(
    logged_in: bool,
    prefer_local: bool,
    provider: &Provider,
    cloud_models: &[CloudModel],
    wallet_active: bool,
) -> DefaultCloudAction {
    if !logged_in || prefer_local {
        return DefaultCloudAction::None;
    }
    match provider {
        Provider::Demo => {
            if let Some(first) = cloud_models.iter().find(|m| !m.id.trim().is_empty()) {
                if wallet_active {
                    DefaultCloudAction::SelectPendingAndActivate(first.id.clone())
                } else {
                    DefaultCloudAction::SelectPending(first.id.clone())
                }
            } else if wallet_active {
                DefaultCloudAction::Activate
            } else {
                DefaultCloudAction::None
            }
        }
        Provider::ManagedPending(_) if wallet_active => DefaultCloudAction::Activate,
        _ => DefaultCloudAction::None,
    }
}

#[cfg(test)]
mod tests {
    use super::{CloudModel, DefaultCloudAction, Profile, Provider, decide_default_cloud_action};

    fn sample_models() -> Vec<CloudModel> {
        vec![
            CloudModel::from_id("deepseek-v4.1-flash:netra".into()),
            CloudModel::from_id("claude-sonnet".into()),
        ]
    }

    #[test]
    fn defaults_to_cloud_model_instead_of_demo_when_cloud_has_models() {
        let models = sample_models();
        assert_eq!(
            decide_default_cloud_action(true, false, &Provider::Demo, &models, true),
            DefaultCloudAction::SelectPendingAndActivate("deepseek-v4.1-flash:netra".into())
        );
        assert_eq!(
            decide_default_cloud_action(true, false, &Provider::Demo, &models, false),
            DefaultCloudAction::SelectPending("deepseek-v4.1-flash:netra".into())
        );
    }

    #[test]
    fn probes_cloud_models_when_wallet_active_even_if_status_list_empty() {
        assert_eq!(
            decide_default_cloud_action(true, false, &Provider::Demo, &[], true),
            DefaultCloudAction::Activate
        );
        assert_eq!(
            decide_default_cloud_action(true, false, &Provider::Demo, &[], false),
            DefaultCloudAction::None
        );
    }

    #[test]
    fn upgrades_pending_cloud_model_once_wallet_becomes_active() {
        let pending = Provider::managed_pending("deepseek-v4.1-flash:netra").unwrap();
        assert_eq!(
            decide_default_cloud_action(true, false, &pending, &sample_models(), true),
            DefaultCloudAction::Activate
        );
        assert_eq!(
            decide_default_cloud_action(true, false, &pending, &sample_models(), false),
            DefaultCloudAction::None
        );
    }

    #[test]
    fn respects_guest_mode_byok_and_explicit_local_choice() {
        let models = sample_models();
        assert_eq!(
            decide_default_cloud_action(false, false, &Provider::Demo, &models, true),
            DefaultCloudAction::None
        );
        assert_eq!(
            decide_default_cloud_action(true, true, &Provider::Demo, &models, true),
            DefaultCloudAction::None
        );
        let byok = Provider::Demo.with_profile(
            Profile::new("openai-compatible", "local-qwen", "http://127.0.0.1:8000/v1").unwrap(),
            None,
        );
        assert_eq!(
            decide_default_cloud_action(true, false, &byok, &models, true),
            DefaultCloudAction::None
        );
        let managed = Provider::managed(
            "https://api.loccle.com/v1",
            "claude-sonnet",
            "sk-virt-123".into(),
        )
        .unwrap();
        assert_eq!(
            decide_default_cloud_action(true, false, &managed, &models, true),
            DefaultCloudAction::None
        );
    }
}
