//! The GNOME (GTK 4 / Libadwaita) account and settings window for kpdrive.

mod pages;
mod state;
mod window;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

pub const APP_ID: &str = "be.otterit.kpdrive.gnome";

const CSS: &str = r#"
.update-dot {
    min-width: 8px;
    min-height: 8px;
    border-radius: 9999px;
    background-color: var(--accent-bg-color);
}
.kpdrive-log-view {
    font-family: monospace;
    font-size: 0.92em;
    padding: 12px;
}
.kpdrive-mono-subtitle {
    font-family: monospace;
}
.kpdrive-storage-bar trough {
    min-height: 6px;
}
"#;

fn main() -> glib::ExitCode {
    kpdrive::i18n::init();

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::FLAGS_NONE)
        .build();

    app.connect_startup(|_| {
        load_css();
    });

    app.connect_activate(|app| {
        if let Some(existing) = app.active_window() {
            existing.present();
            return;
        }
        let win = window::build(app);
        win.present();
    });

    app.run()
}

fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}
