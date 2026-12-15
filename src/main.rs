mod artifacts;
mod coding;
mod media;
mod motion;
mod office;
mod provider;
mod runtime;
mod skills;
mod storage;
mod ui;

use gpui_kit::{
    component::{Theme, ThemeMode},
    *,
};

fn main() {
    gpui_kit::application()
        .with_assets(assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Light, None, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1080.), px(740.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(740.), px(510.))),
                ..Default::default()
            };
            let window = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Loccle");
                cx.new(|cx| ui::Desktop::new(window, cx, provider::Provider::load()))
            });
            cx.spawn(async move |cx| {
                if let Err(error) = window.await {
                    eprintln!("Could not open Loccle: {error}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });
}
