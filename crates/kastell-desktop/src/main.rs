// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use kastell_desktop::instance::{self, Claim, PendingRequests};
use kastell_desktop::state::AppState;

fn main() {
    // A second start hands its arguments (a `mailto:` link) to the running
    // Kastell and ends here.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data_dir = kastell_core::store::default_path().parent().map(std::path::Path::to_path_buf);
    let requests = match data_dir.map(|dir| instance::claim(&dir, &args)) {
        Some(Ok(Claim::Forwarded)) => return,
        Some(Ok(Claim::First { sender, requests })) => {
            if !args.is_empty() {
                let _ = sender.send(args);
            }
            // macOS hands links to the running app instead of starting it again.
            Some((sender, requests))
        }
        Some(Err(error)) => {
            eprintln!("Kastell runs without single-instance check: {error}");
            None
        }
        None => None,
    };
    let state = match AppState::load() {
        Ok(state) => state,
        Err(error) => {
            eprintln!("Kastell could not start: {error}");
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
    app.run(move |cx| {
        kastell_desktop::init(cx, state);
        cx.set_global(PendingRequests(requests));
        kastell_desktop::start_tray(cx);
        kastell_desktop::open_main_window(cx);
    });
}
