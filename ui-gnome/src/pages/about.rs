//! About page with update status/controls, project links, and native AdwAboutDialog.

use crate::state::{AppState, app_icon_texture};
use adw::prelude::*;
use gtk::glib;
use kpdrive::i18n::{fill, t};
use std::cell::Cell;
use std::rc::Rc;

pub struct AboutCallbacks {
    pub on_install_update: Box<dyn Fn()>,
    pub on_open_update_page: Box<dyn Fn()>,
    pub on_toggle_check_updates: Box<dyn Fn(bool)>,
    pub on_open_url: Box<dyn Fn(&str, &str)>,
    pub on_show_about_dialog: Box<dyn Fn()>,
}

#[derive(Clone)]
pub struct AboutPage {
    pub root: adw::PreferencesPage,
    syncing_ui: Rc<Cell<bool>>,
    update_row: adw::ActionRow,
    update_install_btn: gtk::Button,
    update_download_btn: gtk::Button,
    check_updates_switch: adw::SwitchRow,
}

impl AboutPage {
    pub fn new(cb: AboutCallbacks) -> Self {
        let syncing_ui = Rc::new(Cell::new(false));
        let root = adw::PreferencesPage::new();

        // ---- App header ----
        let header_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Center)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(8)
            .build();

        let icon = if let Some(tex) = app_icon_texture() {
            gtk::Image::builder()
                .paintable(&tex)
                .pixel_size(96)
                .build()
        } else {
            gtk::Image::builder()
                .icon_name("be.otterit.kpdrive")
                .pixel_size(96)
                .build()
        };
        let title = gtk::Label::builder()
            .label("kpdrive")
            .css_classes(["title-1"])
            .build();
        let subtitle = gtk::Label::builder()
            .label(t("Proton Drive sync client"))
            .css_classes(["dim-label"])
            .build();
        let version_lbl = gtk::Label::builder()
            .label(env!("CARGO_PKG_VERSION"))
            .css_classes(["caption", "dim-label"])
            .build();

        header_box.append(&icon);
        header_box.append(&title);
        header_box.append(&subtitle);
        header_box.append(&version_lbl);

        let header_group = adw::PreferencesGroup::new();
        header_group.add(&header_box);
        root.add(&header_group);

        // ---- Updates group ----
        let updates_group = adw::PreferencesGroup::builder()
            .title(t("Update"))
            .build();

        let update_dot = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .css_classes(["update-dot"])
            .build();
        let update_install_btn = gtk::Button::builder()
            .label(t("Update"))
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .visible(false)
            .build();
        let update_download_btn = gtk::Button::builder()
            .label(t("Download page"))
            .valign(gtk::Align::Center)
            .visible(false)
            .build();

        let update_row = adw::ActionRow::builder().visible(false).build();
        update_row.add_prefix(&update_dot);
        update_row.add_suffix(&update_install_btn);
        update_row.add_suffix(&update_download_btn);
        updates_group.add(&update_row);

        let check_updates_switch = adw::SwitchRow::builder()
            .title(t("Check for updates once a day"))
            .build();
        updates_group.add(&check_updates_switch);

        root.add(&updates_group);

        // ---- Project group ----
        let project_group = adw::PreferencesGroup::builder()
            .title(t("Project"))
            .build();

        let licence_row = adw::ActionRow::builder()
            .title(t("Licence"))
            .subtitle("GNU GPL v3 or later")
            .activatable(true)
            .build();
        licence_row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        project_group.add(&licence_row);

        let source_row = adw::ActionRow::builder()
            .title(t("Source code"))
            .subtitle("github.com/creadri/kpdrive")
            .activatable(true)
            .build();
        source_row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        project_group.add(&source_row);

        let bug_row = adw::ActionRow::builder()
            .title(t("Report a bug"))
            .subtitle("github.com/creadri/kpdrive/issues")
            .activatable(true)
            .build();
        bug_row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        project_group.add(&bug_row);

        let details_row = adw::ActionRow::builder()
            .title(t("About"))
            .subtitle(env!("CARGO_PKG_VERSION"))
            .activatable(true)
            .build();
        details_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        project_group.add(&details_row);

        root.add(&project_group);

        // ---- Wire callbacks ----
        let on_open_url = Rc::new(cb.on_open_url);
        {
            let on_install = cb.on_install_update;
            update_install_btn.connect_clicked(move |_| on_install());
        }
        {
            let on_dl = cb.on_open_update_page;
            update_download_btn.connect_clicked(move |_| on_dl());
        }
        {
            let guard = syncing_ui.clone();
            let on_toggle = cb.on_toggle_check_updates;
            check_updates_switch.connect_active_notify(move |row| {
                if !guard.get() {
                    on_toggle(row.is_active());
                }
            });
        }
        {
            let on_url = on_open_url.clone();
            licence_row.connect_activated(move |_| {
                on_url("https://www.gnu.org/licenses/gpl-3.0.html", t("the licence"));
            });
        }
        {
            let on_url = on_open_url.clone();
            source_row.connect_activated(move |_| {
                on_url("https://github.com/creadri/kpdrive", t("the project page"));
            });
        }
        {
            let on_url = on_open_url.clone();
            bug_row.connect_activated(move |_| {
                on_url(
                    "https://github.com/creadri/kpdrive/issues",
                    t("the issue tracker"),
                );
            });
        }
        {
            let on_dialog = cb.on_show_about_dialog;
            details_row.connect_activated(move |_| on_dialog());
        }

        Self {
            root,
            syncing_ui,
            update_row,
            update_install_btn,
            update_download_btn,
            check_updates_switch,
        }
    }

    pub fn update(&self, state: &AppState) {
        self.syncing_ui.set(true);

        let has_update = !state.update_version.is_empty();
        self.update_row.set_visible(has_update);
        if has_update {
            let msg = fill(
                t("kpdrive {version} is available"),
                &[("version", &state.update_version)],
            );
            self.update_row.set_title(&glib::markup_escape_text(&msg));
            self.update_install_btn.set_visible(state.update_installable);
            self.update_install_btn.set_sensitive(!state.updating);
            self.update_install_btn.set_label(if state.updating {
                t("Updating…")
            } else {
                t("Update")
            });
            self.update_download_btn
                .set_visible(!state.update_installable);
        }

        self.check_updates_switch.set_active(state.check_updates);
        self.syncing_ui.set(false);
    }
}

/// Presents the native Libadwaita About dialog.
pub fn present_about_dialog(parent: &adw::ApplicationWindow) {
    let dialog = adw::AboutDialog::builder()
        .application_name("kpdrive")
        .application_icon("be.otterit.kpdrive")
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("Adrien Nelis")
        .website("https://github.com/creadri/kpdrive")
        .issue_url("https://github.com/creadri/kpdrive/issues")
        .license_type(gtk::License::Gpl30)
        .comments(t("Proton Drive sync client"))
        .build();
    dialog.present(Some(parent));
}
