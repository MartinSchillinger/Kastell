// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use kastell_desktop::state::AppState;

fn main() {
    let state = match AppState::load() {
        Ok(state) => state,
        Err(error) => {
            eprintln!("Kastell could not start: {error}");
            std::process::exit(1);
        }
    };
    gpui_kit::application().with_assets(kastell_desktop::assets::KastellAssets).run(move |cx| {
        kastell_desktop::init(cx, state);
        kastell_desktop::open_main_window(cx);
    });
}
