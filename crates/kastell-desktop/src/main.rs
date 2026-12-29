// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use kastell_desktop::autostart;
use kastell_desktop::instance::{self, Claim};
use kastell_desktop::logging::{self, LogSettings};
use kastell_desktop::open_files;
use kastell_desktop::settings_file::SettingsFile;
use kastell_desktop::state::AppState;

fn main() {
    let settings = SettingsFile::open(SettingsFile::default_path());
    let log_guard = logging::init(&logging::default_dir(), settings.load::<LogSettings>().verbose);
    // A second start hands its arguments (a `mailto:` link) to the running
    // Kastell and ends here.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let by_system = autostart::is_by_system(&args);
    let data_dir = kastell_core::store::default_path().parent().map(std::path::Path::to_path_buf);
    let requests = match data_dir.map(|dir| instance::claim(&dir, &args)) {
        Some(Ok(Claim::Forwarded)) => return,
        Some(Ok(Claim::First { sender, requests })) => {
            if !args.is_empty() && !by_system {
                let _ = sender.send(args);
            }
            // macOS hands links to the running app instead of starting it again.
            Some((sender, requests))
        }
        Some(Err(error)) => {
            tracing::warn!(%error, "Kastell runs without single-instance check");
            None
        }
        None => None,
    };
    let state = match AppState::load() {
        Ok(state) => state,
        Err(error) => {
            tracing::error!(%error, "Kastell could not start");
            eprintln!("Kastell could not start: {error}");
            // On Windows nobody sees that, so a window says it.
            let app = gpui_kit::application().with_assets(kastell_desktop::assets::KastellAssets);
            app.run(move |cx| kastell_desktop::startup_error::open(error, &settings, cx));
            drop(log_guard);
            std::process::exit(1);
        }
    };
    let (sender, requests) = requests.unzip();
    let app = gpui_kit::application().with_assets(kastell_desktop::assets::KastellAssets);
    if let Some(sender) = sender {
        app.on_open_urls(move |urls| {
            let _ = sender.send(urls);
        });
    }
    // On macOS a click on the icon in the Dock, also while there is no window.
    app.on_reopen(|cx| kastell_desktop::with_main_window(cx, |_, _, _| {}));
    open_files::clean_up();
    #[cfg(windows)]
    kastell_desktop::notification_icon::register();
    app.run(move |cx| {
        kastell_desktop::init(cx, state, &settings);
        kastell_desktop::default_mail::init(cx);
        autostart::init(cx);
        if let Some(requests) = requests {
            kastell_desktop::serve_launches(requests, cx);
        }
        kastell_desktop::launch(by_system, cx);
        kastell_desktop::announce_crashes(cx);
    });
}
