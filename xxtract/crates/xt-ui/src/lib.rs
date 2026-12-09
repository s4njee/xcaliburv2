//! xxtract desktop views.

pub mod assets;
pub mod bb;
mod browser;
mod browser_state;
mod browser_view;
mod chooser;
mod convert_ui;
mod convert_view;
mod create_extra_view;
mod create_ui;
mod create_view;
mod csd;
mod desktop_flow;
mod desktop_jobs;
mod extract_ui;
mod extract_view;
mod gallery;
mod info_ui;
mod info_view;
mod job_ui;
mod keyring;
mod member_drag_ui;
mod member_ui;
mod password_input;
mod password_ui;
mod scale;
pub mod theme;
mod thumbnail;
pub mod widgets;
mod window;
mod window_activation;

pub use desktop_flow::DesktopAction;
pub use window::open_desktop_window;
pub use window::{APP_ID, open_compress_window, open_window};

pub fn init(cx: &mut gpui::App) {
    scale::init();
    assets::load_fonts(cx);
    theme::apply(cx);
    window::bind_keys(cx);
    extract_ui::bind_keys(cx);
    create_view::bind_keys(cx);
}

#[cfg(test)]
mod browser_tests;
