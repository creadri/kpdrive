//! Account & activity page (three states: initial loading, no accounts, active account).

use crate::state::{AppState, app_icon_texture, format_size};
use adw::prelude::*;
use gtk::glib;
use kpdrive::i18n::{fill, t};

/// Callbacks wired by `window.rs` into the Account page.
pub struct AccountCallbacks {
    pub on_login: Box<dyn Fn()>,
    pub on_logout: Box<dyn Fn()>,
    pub on_refresh: Box<dyn Fn()>,
    pub on_remove_request: Box<dyn Fn()>,
    pub on_sync_now: Box<dyn Fn()>,
    pub on_toggle_pause: Box<dyn Fn()>,
    pub on_open_folder: Box<dyn Fn()>,
    pub on_open_url: Box<dyn Fn(&str, &str)>,
}

#[derive(Clone)]
pub struct AccountPage {
    pub root: gtk::Stack,
    empty_sign_in_btn: gtk::Button,
    account_row: adw::ActionRow,
    auth_btn: gtk::Button,
    refresh_btn: gtk::Button,
    storage_row: adw::ActionRow,
    storage_bar: gtk::ProgressBar,
    remove_row: adw::ButtonRow,
    sync_row: adw::ActionRow,
    sync_icon_stack: gtk::Stack,
    sync_icon: gtk::Image,
    sync_now_btn: gtk::Button,
    pause_btn: gtk::Button,
    open_folder_btn: gtk::Button,
}

impl AccountPage {
    pub fn new(cb: AccountCallbacks) -> Self {
        let root = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();

        // 1. Loading state (prevents flashing "Not signed in" before Migrate/Refresh completes)
        let loading_spinner = adw::Spinner::builder()
            .width_request(32)
            .height_request(32)
            .halign(gtk::Align::Center)
            .build();
        let loading_page = adw::StatusPage::builder()
            .title(t("Starting…"))
            .child(&loading_spinner)
            .build();
        root.add_named(&loading_page, Some("loading"));

        // 2. Empty state (zero configured accounts)
        let empty_sign_in_btn = gtk::Button::builder()
            .label(t("Sign in"))
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let empty_page = adw::StatusPage::builder()
            .title(t("Not signed in"))
            .description(t("Sign in to sync this computer with Proton Drive."))
            .child(&empty_sign_in_btn)
            .build();
        if let Some(tex) = app_icon_texture() {
            empty_page.set_paintable(Some(&tex));
        } else {
            empty_page.set_icon_name(Some("be.otterit.kpdrive"));
        }
        root.add_named(&empty_page, Some("empty"));

        // 3. Account & activity preferences page (both signed-in and signed-out existing accounts)
        let prefs = adw::PreferencesPage::new();

        // ---- Account group ----
        let account_group = adw::PreferencesGroup::builder()
            .title(t("Account"))
            .build();

        let account_row = adw::ActionRow::builder().build();
        let avatar_img = if let Some(tex) = app_icon_texture() {
            gtk::Image::builder()
                .paintable(&tex)
                .pixel_size(36)
                .build()
        } else {
            gtk::Image::builder()
                .icon_name("be.otterit.kpdrive")
                .pixel_size(36)
                .build()
        };
        account_row.add_prefix(&avatar_img);

        let auth_btn = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .build();
        let refresh_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(t("Refresh"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        account_row.add_suffix(&refresh_btn);
        account_row.add_suffix(&auth_btn);
        account_group.add(&account_row);

        let storage_bar = gtk::ProgressBar::builder()
            .valign(gtk::Align::Center)
            .width_request(140)
            .css_classes(["kpdrive-storage-bar"])
            .build();
        let storage_row = adw::ActionRow::builder()
            .title(t("Storage"))
            .build();
        storage_row.add_suffix(&storage_bar);
        account_group.add(&storage_row);

        let remove_row = adw::ButtonRow::builder()
            .title(t("Remove account…"))
            .css_classes(["destructive-action"])
            .build();
        account_group.add(&remove_row);

        prefs.add(&account_group);

        // ---- Activity group ----
        let activity_group = adw::PreferencesGroup::builder()
            .title(t("Activity"))
            .build();

        let sync_icon_stack = gtk::Stack::builder()
            .valign(gtk::Align::Center)
            .build();
        let sync_icon = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .pixel_size(16)
            .build();
        let sync_spinner = adw::Spinner::builder()
            .width_request(16)
            .height_request(16)
            .build();
        sync_icon_stack.add_named(&sync_icon, Some("icon"));
        sync_icon_stack.add_named(&sync_spinner, Some("spinner"));

        let sync_row = adw::ActionRow::builder()
            .title(t("Sync"))
            .build();
        sync_row.add_prefix(&sync_icon_stack);
        activity_group.add(&sync_row);

        // Responsive wrapping button row (Libadwaita 1.7 AdwWrapBox)
        let sync_now_btn = icon_button("view-refresh-symbolic", t("Sync now"));
        let pause_btn = icon_button("media-playback-pause-symbolic", t("Pause"));
        let open_folder_btn = icon_button("folder-open-symbolic", t("Open folder"));

        let actions_wrap = adw::WrapBox::builder()
            .child_spacing(8)
            .line_spacing(8)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        actions_wrap.append(&sync_now_btn);
        actions_wrap.append(&pause_btn);
        actions_wrap.append(&open_folder_btn);

        let actions_row = adw::PreferencesRow::builder()
            .activatable(false)
            .focusable(false)
            .child(&actions_wrap)
            .build();
        activity_group.add(&actions_row);

        prefs.add(&activity_group);

        // ---- On the web group ----
        let web_group = adw::PreferencesGroup::builder()
            .title(t("On the web"))
            .build();

        let drive_web_row = adw::ActionRow::builder()
            .title(t("Drive on the web"))
            .subtitle("drive.proton.me")
            .activatable(true)
            .build();
        drive_web_row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        web_group.add(&drive_web_row);

        let account_web_row = adw::ActionRow::builder()
            .title(t("Proton account"))
            .subtitle("account.proton.me")
            .activatable(true)
            .build();
        account_web_row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        web_group.add(&account_web_row);

        prefs.add(&web_group);

        root.add_named(&prefs, Some("content"));
        root.set_visible_child_name("loading");

        // Wire callbacks
        let on_login = std::rc::Rc::new(cb.on_login);
        let on_logout = std::rc::Rc::new(cb.on_logout);
        let on_open_url = std::rc::Rc::new(cb.on_open_url);

        {
            let on_login = on_login.clone();
            empty_sign_in_btn.connect_clicked(move |_| on_login());
        }
        {
            let on_login = on_login.clone();
            let on_logout = on_logout.clone();
            auth_btn.connect_clicked(move |btn| {
                // Button stores whether it currently acts as "Sign out" via widget name.
                if btn.widget_name() == "logout" {
                    on_logout();
                } else {
                    on_login();
                }
            });
        }
        {
            let on_refresh = cb.on_refresh;
            refresh_btn.connect_clicked(move |_| on_refresh());
        }
        {
            let on_remove = cb.on_remove_request;
            remove_row.connect_activated(move |_| on_remove());
        }
        {
            let on_sync_now = cb.on_sync_now;
            sync_now_btn.connect_clicked(move |_| on_sync_now());
        }
        {
            let on_toggle_pause = cb.on_toggle_pause;
            pause_btn.connect_clicked(move |_| on_toggle_pause());
        }
        {
            let on_open_folder = cb.on_open_folder;
            open_folder_btn.connect_clicked(move |_| on_open_folder());
        }
        {
            let on_open_url = on_open_url.clone();
            drive_web_row.connect_activated(move |_| {
                on_open_url("https://drive.proton.me/", t("Proton Drive in your browser"));
            });
        }
        {
            let on_open_url = on_open_url.clone();
            account_web_row.connect_activated(move |_| {
                on_open_url("https://account.proton.me/", t("your Proton account in your browser"));
            });
        }

        Self {
            root,
            empty_sign_in_btn,
            account_row,
            auth_btn,
            refresh_btn,
            storage_row,
            storage_bar,
            remove_row,
            sync_row,
            sync_icon_stack,
            sync_icon,
            sync_now_btn,
            pause_btn,
            open_folder_btn,
        }
    }

    pub fn update(&self, state: &AppState) {
        if state.accounts.is_empty() {
            if state.initial_loading {
                self.root.set_visible_child_name("loading");
            } else {
                self.root.set_visible_child_name("empty");
                self.empty_sign_in_btn.set_sensitive(!state.busy);
            }
            return;
        }

        self.root.set_visible_child_name("content");

        let display_name = if !state.username.is_empty() {
            state.username.as_str()
        } else {
            state.current_account.as_str()
        };
        self.account_row
            .set_title(&glib::markup_escape_text(display_name));

        let subtitle = if state.logged_in {
            t("Signed in to Proton Drive")
        } else if state.busy {
            t("Checking the account…")
        } else {
            t("Signed out. Sign in again to resume syncing this account.")
        };
        self.account_row
            .set_subtitle(&glib::markup_escape_text(subtitle));

        if state.logged_in {
            self.auth_btn.set_label(t("Sign out"));
            self.auth_btn.set_widget_name("logout");
            self.auth_btn.remove_css_class("suggested-action");
        } else {
            self.auth_btn.set_label(t("Sign in"));
            self.auth_btn.set_widget_name("login");
            self.auth_btn.add_css_class("suggested-action");
        }
        self.auth_btn.set_sensitive(!state.busy);

        self.refresh_btn.set_visible(state.logged_in);
        self.refresh_btn.set_sensitive(!state.busy);
        self.remove_row.set_visible(!state.current_account.is_empty());
        self.remove_row.set_sensitive(!state.busy);

        self.storage_row.set_visible(state.logged_in);
        if state.logged_in {
            let fraction = if state.total_bytes > 0 {
                (state.used_bytes as f64 / state.total_bytes as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.storage_bar.set_fraction(fraction);
            let used = format_size(state.used_bytes);
            let total = format_size(state.total_bytes);
            let label = fill(
                t("{used} of {total} used"),
                &[("used", &used), ("total", &total)],
            );
            self.storage_row.set_subtitle(&glib::markup_escape_text(&label));
        }

        self.update_sync_status(state);
    }

    pub fn update_sync_status(&self, state: &AppState) {
        // Sync status icon / spinner
        self.sync_row
            .set_subtitle(&glib::markup_escape_text(&state.sync_status));
        self.sync_icon.remove_css_class("success");
        self.sync_icon.remove_css_class("warning");
        self.sync_icon.remove_css_class("error");
        if state.sync_paused {
            self.sync_icon.set_icon_name(Some("media-playback-pause-symbolic"));
            self.sync_icon_stack.set_visible_child_name("icon");
        } else if state.sync_failed {
            self.sync_icon.set_icon_name(Some("dialog-error-symbolic"));
            self.sync_icon.add_css_class("error");
            self.sync_icon_stack.set_visible_child_name("icon");
        } else if state.sync_offline || !state.daemon_running {
            self.sync_icon.set_icon_name(Some("dialog-warning-symbolic"));
            self.sync_icon.add_css_class("warning");
            self.sync_icon_stack.set_visible_child_name("icon");
        } else if state.sync_busy {
            self.sync_icon_stack.set_visible_child_name("spinner");
        } else {
            self.sync_icon.set_icon_name(Some("object-select-symbolic"));
            self.sync_icon.add_css_class("success");
            self.sync_icon_stack.set_visible_child_name("icon");
        }

        self.sync_now_btn
            .set_sensitive(state.daemon_running && !state.sync_busy && !state.sync_paused);

        if state.paused_by_hand {
            set_icon_button(&self.pause_btn, "media-playback-start-symbolic", t("Resume"));
        } else {
            set_icon_button(&self.pause_btn, "media-playback-pause-symbolic", t("Pause"));
        }

        self.open_folder_btn
            .set_sensitive(!state.sync_folder.is_empty());
    }
}

fn icon_button(icon_name: &str, label: &str) -> gtk::Button {
    let content = adw::ButtonContent::builder()
        .icon_name(icon_name)
        .label(label)
        .build();
    gtk::Button::builder().child(&content).build()
}

fn set_icon_button(button: &gtk::Button, icon_name: &str, label: &str) {
    if let Some(content) = button.child().and_downcast::<adw::ButtonContent>() {
        content.set_icon_name(icon_name);
        content.set_label(label);
    }
}
