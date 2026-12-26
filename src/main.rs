mod artifacts;
mod auth;
mod billing;
mod browser;
mod coding;
mod design_review;
mod diagnostics;
mod media;
mod motion;
mod office;
mod presentation;
mod provider;
mod runtime;
mod skills;
mod storage;
mod ui;

use std::borrow::Cow;

use gpui_kit::{
    component::{Theme, ThemeMode},
    *,
};

pub(crate) struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "loccle.svg" {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../packaging/linux/loccle-desktop.svg"
            ))));
        }
        assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = assets::AllAssets.list(path)?;
        if path.is_empty() || "loccle.svg".starts_with(path) {
            items.push("loccle.svg".into());
        }
        Ok(items)
    }
}

fn handle_cli_args() -> Option<std::process::ExitCode> {
    let mut args = std::env::args().skip(1);
    let first = args.next()?;
    match first.as_str() {
        "--version" | "-V" => {
            println!("loccle-desktop {}", env!("CARGO_PKG_VERSION"));
            Some(std::process::ExitCode::SUCCESS)
        }
        "--check-deps" => {
            print!("{}", diagnostics::format_cli_report());
            Some(std::process::ExitCode::SUCCESS)
        }
        "--help" | "-h" => {
            println!(
                "Loccle Desktop {}\n\nUsage:\n  loccle-desktop              Launch the desktop application\n  loccle-desktop --check-deps Inspect providers and local dependencies\n  loccle-desktop --version    Show version information\n  loccle-desktop --help       Show this help message",
                env!("CARGO_PKG_VERSION")
            );
            Some(std::process::ExitCode::SUCCESS)
        }
        other => {
            eprintln!("Unknown option: {other}\nRun `loccle-desktop --help` for usage.");
            Some(std::process::ExitCode::from(2))
        }
    }
}

fn main() -> std::process::ExitCode {
    if let Some(code) = handle_cli_args() {
        return code;
    }
    gpui_kit::application().with_assets(AppAssets).run(|cx| {
        gpui_kit::init(cx);
        ui::register_keybindings(cx);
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
            window_min_size: Some(size(px(520.), px(440.))),
            app_id: Some("loccle-desktop".into()),
            ..Default::default()
        };
        let window = gpui_kit::open_window(options, cx, |window, cx| {
            window.set_window_title("Loccle");
            cx.new(|cx| ui::Startup::new(window, cx))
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
    std::process::ExitCode::SUCCESS
}
