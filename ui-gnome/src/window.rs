//! Top-level Libadwaita application window, navigation shell, dialogs, and actions.

use crate::pages::about::{AboutCallbacks, AboutPage, present_about_dialog};
use crate::pages::account::{AccountCallbacks, AccountPage};
use crate::pages::logs::LogsPage;
use crate::pages::settings::{SettingsCallbacks, SettingsPage};
use crate::state::{
    AppState, Worker, WorkerCmd, WorkerEvent, current_root, set_ingest_folder, set_photos_folder,
};
use adw::prelude::*;
use gtk::{gio, glib};
use kpdrive::i18n::{fill, t};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

/// Shared controller holding references to the window widgets, state, and worker.
#[derive(Clone)]
struct Controller {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    login_toast: Rc<RefCell<Option<adw::Toast>>>,
    split_view: adw::NavigationSplitView,
    content_page: adw::NavigationPage,
    stack: gtk::Stack,
    busy_spinner: adw::Spinner,
    update_banner: adw::Banner,
    about_update_dot: gtk::Box,
    account_bar: gtk::Box,
    account_dropdown: gtk::DropDown,
    rendered_accounts: Rc<RefCell<Vec<String>>>,
    add_account_btn: gtk::Button,
    syncing_sidebar: Rc<Cell<bool>>,
    account_page: AccountPage,
    settings_page: SettingsPage,
    logs_page: LogsPage,
    about_page: AboutPage,
    state: Rc<RefCell<AppState>>,
    worker: Worker,
}

pub fn build(app: &adw::Application) -> adw::ApplicationWindow {
    let (worker, mut event_rx) = Worker::spawn();
    let state = Rc::new(RefCell::new(AppState::new()));
    state.borrow_mut().reload_logs("");

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Proton Drive")
        .default_width(880)
        .default_height(620)
        .width_request(360)
        .height_request(420)
        .build();

    let toast_overlay = adw::ToastOverlay::new();
    let split_view = adw::NavigationSplitView::builder()
        .min_sidebar_width(220.0)
        .max_sidebar_width(280.0)
        .build();
    toast_overlay.set_child(Some(&split_view));
    window.set_content(Some(&toast_overlay));

    // Adaptive collapse on narrow screens
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        620.0,
        adw::LengthUnit::Sp,
    ));
    bp.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(bp);

    // ---- Sidebar ----
    let sidebar_header = adw::HeaderBar::new();
    let add_account_btn = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text(t("Add account"))
        .build();
    sidebar_header.pack_end(&add_account_btn);

    let account_dropdown = gtk::DropDown::builder().hexpand(true).build();
    let account_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(8)
        .margin_end(8)
        .visible(false)
        .build();
    account_bar.append(&account_dropdown);

    let nav_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .css_classes(["navigation-sidebar"])
        .build();

    let about_update_dot = gtk::Box::builder()
        .valign(gtk::Align::Center)
        .css_classes(["update-dot"])
        .visible(false)
        .build();

    let nav_entries: [(&str, &str, &str, Option<&gtk::Box>); 4] = [
        ("account", t("Account & activity"), "folder-symbolic", None),
        ("settings", t("Settings"), "preferences-system-symbolic", None),
        ("logs", t("Logs"), "document-open-recent-symbolic", None),
        ("about", t("About"), "help-about-symbolic", Some(&about_update_dot)),
    ];

    for (id, label, icon_name, trailing) in nav_entries {
        let row_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(6)
            .margin_end(6)
            .build();
        let icon = gtk::Image::from_icon_name(icon_name);
        let text = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .hexpand(true)
            .build();
        row_box.append(&icon);
        row_box.append(&text);
        if let Some(dot) = trailing {
            row_box.append(dot);
        }
        let row = gtk::ListBoxRow::builder()
            .name(id)
            .child(&row_box)
            .build();
        nav_list.append(&row);
    }
    if let Some(first) = nav_list.row_at_index(0) {
        nav_list.select_row(Some(&first));
    }

    let sidebar_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    sidebar_box.append(&account_bar);
    sidebar_box.append(&nav_list);

    let sidebar_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&sidebar_box)
        .build();

    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&sidebar_scroll));

    let sidebar_page = adw::NavigationPage::builder()
        .title("Proton Drive")
        .child(&sidebar_toolbar)
        .build();
    split_view.set_sidebar(Some(&sidebar_page));

    // ---- Content pane ----
    let content_header = adw::HeaderBar::new();
    let busy_spinner = adw::Spinner::builder()
        .width_request(16)
        .height_request(16)
        .visible(false)
        .build();
    content_header.pack_end(&busy_spinner);

    let update_banner = adw::Banner::builder()
        .revealed(false)
        .use_markup(false)
        .button_label(t("Update"))
        .build();

    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .hexpand(true)
        .build();

    let content_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    content_box.append(&update_banner);
    content_box.append(&stack);

    let content_toolbar = adw::ToolbarView::new();
    content_toolbar.add_top_bar(&content_header);
    content_toolbar.set_content(Some(&content_box));

    let content_page = adw::NavigationPage::builder()
        .title(t("Account & activity"))
        .child(&content_toolbar)
        .build();
    split_view.set_content(Some(&content_page));

    // Late-bound controller handle for page callbacks
    let ctrl_slot: Rc<RefCell<Option<Controller>>> = Rc::new(RefCell::new(None));
    fn with_ctrl(slot: &Rc<RefCell<Option<Controller>>>, f: impl FnOnce(&Controller)) {
        if let Some(c) = slot.borrow().as_ref() {
            f(c);
        }
    }

    // ---- Build pages ----
    let account_page = AccountPage::new(AccountCallbacks {
        on_login: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::login))
        },
        on_logout: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::logout))
        },
        on_refresh: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::refresh_account))
        },
        on_remove_request: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::confirm_remove_account))
        },
        on_sync_now: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::sync_now))
        },
        on_toggle_pause: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::toggle_pause))
        },
        on_open_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::open_sync_folder))
        },
        on_open_url: {
            let slot = ctrl_slot.clone();
            Box::new(move |url, what| {
                let url = url.to_owned();
                let what = what.to_owned();
                with_ctrl(&slot, |c| c.open_url(&url, &what));
            })
        },
    });

    let settings_page = SettingsPage::new(SettingsCallbacks {
        on_pick_sync_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::pick_sync_folder))
        },
        on_open_ignore_file: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::open_ignore_file))
        },
        on_toggle_sync_photos: {
            let slot = ctrl_slot.clone();
            Box::new(move |on| with_ctrl(&slot, |c| c.change_sync_photos(on)))
        },
        on_pick_photos_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::pick_photos_folder))
        },
        on_enable_ingest_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::pick_ingest_folder))
        },
        on_disable_ingest_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, |c| c.apply_ingest_folder(None)))
        },
        on_pick_ingest_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::pick_ingest_folder))
        },
        on_toggle_ingest_perm_rm: {
            let slot = ctrl_slot.clone();
            Box::new(move |on| with_ctrl(&slot, |c| c.change_ingest_perm_rm(on)))
        },
        on_toggle_network_pause: {
            let slot = ctrl_slot.clone();
            Box::new(move |net, on| with_ctrl(&slot, |c| c.change_network_pause(&net, on)))
        },
        on_toggle_power_pause: {
            let slot = ctrl_slot.clone();
            Box::new(move |power, on| with_ctrl(&slot, |c| c.change_power_pause(&power, on)))
        },
        on_enable_backup: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::pick_backup_folder))
        },
        on_disable_backup: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, |c| c.apply_backup_folder(None)))
        },
        on_pick_backup_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::pick_backup_folder))
        },
        on_change_backup_days: {
            let slot = ctrl_slot.clone();
            Box::new(move |days| with_ctrl(&slot, |c| c.change_backup_days(days)))
        },
        on_backup_now: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::backup_now))
        },
        on_open_backup_folder: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::open_backup_folder))
        },
        on_toggle_autostart: {
            let slot = ctrl_slot.clone();
            Box::new(move |on| with_ctrl(&slot, |c| c.change_autostart(on)))
        },
        on_change_log_retention: {
            let slot = ctrl_slot.clone();
            Box::new(move |days| with_ctrl(&slot, |c| c.change_log_retention(days)))
        },
        on_change_log_level: {
            let slot = ctrl_slot.clone();
            Box::new(move |level| with_ctrl(&slot, |c| c.change_log_level(&level)))
        },
    });

    let logs_page = LogsPage::new({
        let slot = ctrl_slot.clone();
        Box::new(move |term| with_ctrl(&slot, |c| c.search_logs(&term)))
    });

    let about_page = AboutPage::new(AboutCallbacks {
        on_install_update: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::install_update))
        },
        on_open_update_page: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, Controller::open_update_page))
        },
        on_toggle_check_updates: {
            let slot = ctrl_slot.clone();
            Box::new(move |on| with_ctrl(&slot, |c| c.change_check_updates(on)))
        },
        on_open_url: {
            let slot = ctrl_slot.clone();
            Box::new(move |url, what| {
                let url = url.to_owned();
                let what = what.to_owned();
                with_ctrl(&slot, |c| c.open_url(&url, &what));
            })
        },
        on_show_about_dialog: {
            let slot = ctrl_slot.clone();
            Box::new(move || with_ctrl(&slot, |c| present_about_dialog(&c.window)))
        },
    });

    stack.add_named(&account_page.root, Some("account"));
    stack.add_named(&settings_page.root, Some("settings"));
    stack.add_named(&logs_page.root, Some("logs"));
    stack.add_named(&about_page.root, Some("about"));
    stack.set_visible_child_name("account");

    let ctrl = Controller {
        window: window.clone(),
        toast_overlay,
        login_toast: Rc::new(RefCell::new(None)),
        split_view,
        content_page,
        stack,
        busy_spinner,
        update_banner,
        about_update_dot,
        account_bar,
        account_dropdown,
        rendered_accounts: Rc::new(RefCell::new(Vec::new())),
        add_account_btn,
        syncing_sidebar: Rc::new(Cell::new(false)),
        account_page,
        settings_page,
        logs_page,
        about_page,
        state,
        worker,
    };
    *ctrl_slot.borrow_mut() = Some(ctrl.clone());

    // ---- Shell signal wiring ----
    {
        let c = ctrl.clone();
        ctrl.add_account_btn.connect_clicked(move |_| c.login());
    }
    {
        let c = ctrl.clone();
        ctrl.account_dropdown.connect_selected_notify(move |dd| {
            if c.syncing_sidebar.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let picked = c.state.borrow().accounts.get(idx).cloned();
            if let Some(name) = picked {
                c.select_account(&name);
            }
        });
    }
    {
        let c = ctrl.clone();
        nav_list.connect_row_activated(move |_, row| {
            let name = row.widget_name();
            c.switch_page(name.as_str());
        });
    }
    {
        let c = ctrl.clone();
        ctrl.update_banner.connect_button_clicked(move |_| {
            let (installable, updating) = {
                let st = c.state.borrow();
                (st.update_installable, st.updating)
            };
            if updating {
                return;
            }
            if installable {
                c.install_update();
            } else {
                c.open_update_page();
            }
        });
    }

    // ---- Worker event loop on GLib MainContext ----
    {
        let c = ctrl.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Some(ev) = event_rx.recv().await {
                c.handle_event(ev);
            }
        });
    }

    // ---- Periodic daemon status polling (every 3s while visible) ----
    let poll_timer_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let c_weak_win = window.downgrade();
        let worker = ctrl.worker.clone();
        let id = glib::timeout_add_seconds_local(3, move || {
            let Some(win) = c_weak_win.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if win.is_visible() {
                worker.poll_daemon_status();
            }
            glib::ControlFlow::Continue
        });
        *poll_timer_id.borrow_mut() = Some(id);
    }

    // Break reference cycles and stop polling when the window closes.
    {
        let slot = ctrl_slot.clone();
        let timer = poll_timer_id.clone();
        window.connect_close_request(move |_| {
            if let Some(id) = timer.borrow_mut().take() {
                id.remove();
            }
            *slot.borrow_mut() = None;
            glib::Propagation::Proceed
        });
    }

    // Initial render & kick off migration/load + async env probe
    ctrl.render();
    ctrl.worker.reload_env();
    ctrl.worker.poll_daemon_status();
    ctrl.worker.send(WorkerCmd::Migrate);

    window
}

impl Controller {
    fn show_toast(&self, msg: &str) {
        if msg.is_empty() {
            return;
        }
        let toast = adw::Toast::builder()
            .title(msg)
            .use_markup(false)
            .build();
        self.toast_overlay.add_toast(toast);
    }

    fn show_persistent_login_toast(&self, msg: &str) {
        self.dismiss_login_toast();
        let toast = adw::Toast::builder()
            .title(msg)
            .use_markup(false)
            .timeout(0)
            .build();
        self.toast_overlay.add_toast(toast.clone());
        *self.login_toast.borrow_mut() = Some(toast);
    }

    fn dismiss_login_toast(&self) {
        if let Some(toast) = self.login_toast.borrow_mut().take() {
            toast.dismiss();
        }
    }

    fn render_update_indicators(&self, st: &AppState) {
        let has_update = !st.update_version.is_empty();
        self.about_update_dot.set_visible(has_update);
        if has_update {
            let msg = fill(
                t("kpdrive {version} is available"),
                &[("version", &st.update_version)],
            );
            self.update_banner.set_title(&msg);
            let btn_lbl = if st.update_installable {
                if st.updating {
                    t("Updating…")
                } else {
                    t("Update")
                }
            } else {
                t("Download page")
            };
            self.update_banner.set_button_label(Some(btn_lbl));
        }
        self.update_banner.set_revealed(has_update);
    }

    /// Lightweight refresh used by the 3-second daemon poll: updates only sync
    /// status, backup status, and update indicators without touching dropdowns,
    /// switches, spin rows, or the log viewer.
    fn render_daemon_status(&self) {
        let st = self.state.borrow();
        self.render_update_indicators(&st);
        self.account_page.update_sync_status(&st);
        self.settings_page.update_backup_status(&st);
        self.about_page.update(&st);
    }

    fn render(&self) {
        let st = self.state.borrow();
        self.busy_spinner.set_visible(st.busy);
        self.add_account_btn.set_sensitive(!st.busy);

        // Sidebar account dropdown (only rebuild model when the list changes)
        self.syncing_sidebar.set(true);
        self.account_bar.set_visible(!st.accounts.is_empty());
        if *self.rendered_accounts.borrow() != st.accounts {
            let refs: Vec<&str> = st.accounts.iter().map(String::as_str).collect();
            let model = gtk::StringList::new(&refs);
            self.account_dropdown.set_model(Some(&model));
            *self.rendered_accounts.borrow_mut() = st.accounts.clone();
        }
        if let Some(idx) = st.accounts.iter().position(|a| a == &st.current_account)
            && self.account_dropdown.selected() != idx as u32
        {
            self.account_dropdown.set_selected(idx as u32);
        }
        self.syncing_sidebar.set(false);

        self.render_update_indicators(&st);

        self.account_page.update(&st);
        self.settings_page.update(&st);
        self.logs_page.update(&st);
        self.about_page.update(&st);
    }

    fn switch_page(&self, id: &str) {
        let title = match id {
            "settings" => {
                self.worker.reload_env();
                t("Settings")
            }
            "logs" => {
                {
                    let mut st = self.state.borrow_mut();
                    let term = st.log_search.clone();
                    st.reload_logs(&term);
                }
                self.render();
                t("Logs")
            }
            "about" => t("About"),
            _ => t("Account & activity"),
        };
        self.content_page.set_title(title);
        self.stack.set_visible_child_name(id);
        self.split_view.set_show_content(true);
    }

    fn handle_event(&self, event: WorkerEvent) {
        match event {
            WorkerEvent::Migrated => {
                let picked = {
                    let mut st = self.state.borrow_mut();
                    st.initial_loading = false;
                    let pick = st.reload_accounts(None);
                    if pick.is_empty() {
                        st.logged_in = false;
                        st.busy = false;
                    } else {
                        st.busy = true;
                    }
                    pick
                };
                self.render();
                if !picked.is_empty() {
                    self.worker.send(WorkerCmd::Refresh(picked));
                }
            }
            WorkerEvent::AccountLoaded {
                requested,
                username,
                used_bytes,
                total_bytes,
            } => {
                let mut st = self.state.borrow_mut();
                if st.current_account != requested {
                    return;
                }
                st.username = username;
                st.used_bytes = used_bytes;
                st.total_bytes = total_bytes;
                st.logged_in = true;
                st.busy = false;
                drop(st);
                self.render();
            }
            WorkerEvent::AccountError {
                requested,
                signed_out,
                message,
            } => {
                let mut st = self.state.borrow_mut();
                if st.current_account != requested {
                    return;
                }
                if signed_out {
                    st.logged_in = false;
                }
                st.busy = false;
                drop(st);
                self.render();
                if !signed_out && !message.is_empty() {
                    self.show_toast(&message);
                }
            }
            WorkerEvent::LoginPrompt { url, code } => {
                let msg = fill(
                    t("Confirm the code {code} in your browser"),
                    &[("code", &code)],
                );
                self.show_persistent_login_toast(&msg);
                self.launch_uri(&url, t("the browser"), false);
            }
            WorkerEvent::LoginSuccess {
                username,
                ask_autostart,
            } => {
                self.dismiss_login_toast();
                let picked = {
                    let mut st = self.state.borrow_mut();
                    st.initial_loading = false;
                    let pick = st.reload_accounts(Some(&username));
                    st.reload_autostart();
                    st.busy = !pick.is_empty();
                    pick
                };
                self.render();
                if !picked.is_empty() {
                    self.worker.send(WorkerCmd::Refresh(picked));
                }
                if ask_autostart {
                    self.present_autostart_dialog();
                }
            }
            WorkerEvent::LoginFailed(msg) => {
                self.dismiss_login_toast();
                self.state.borrow_mut().busy = false;
                self.render();
                self.show_toast(&msg);
            }
            WorkerEvent::LoggedOut { requested } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.busy = false;
                    if st.current_account == requested {
                        st.logged_in = false;
                        st.used_bytes = 0;
                        st.total_bytes = 0;
                    }
                }
                self.render();
                self.show_toast(t("Signed out"));
            }
            WorkerEvent::Removed { message } => {
                let picked = {
                    let mut st = self.state.borrow_mut();
                    let pick = st.reload_accounts(None);
                    st.logged_in = false;
                    st.busy = !pick.is_empty();
                    pick
                };
                self.render();
                self.show_toast(&message);
                if !picked.is_empty() {
                    self.worker.send(WorkerCmd::Refresh(picked));
                }
            }
            WorkerEvent::Error(msg) => {
                self.state.borrow_mut().busy = false;
                self.render();
                self.show_toast(&msg);
            }
            WorkerEvent::BackupFinished(msg) => {
                self.worker.poll_daemon_status();
                self.show_toast(&msg);
            }
            WorkerEvent::DaemonStatus(report) => {
                self.state.borrow_mut().apply_daemon_report(report);
                self.render_daemon_status();
            }
            WorkerEvent::EnvReloaded {
                networks,
                pause_networks,
                active_networks,
                pause_power,
                power_now,
                autostart,
            } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.networks = networks;
                    st.pause_networks = pause_networks;
                    st.active_networks = active_networks;
                    st.pause_power = pause_power;
                    st.power_now = power_now;
                    st.autostart = autostart;
                }
                self.settings_page.update(&self.state.borrow());
            }
        }
    }

    fn select_account(&self, username: &str) {
        {
            let mut st = self.state.borrow_mut();
            st.select_account_fields(username);
            st.logged_in = false;
            st.busy = !username.is_empty();
        }
        self.render();
        if !username.is_empty() {
            self.worker.send(WorkerCmd::Refresh(username.to_owned()));
        }
    }

    fn refresh_account(&self) {
        let name = self.state.borrow().current_account.clone();
        if name.is_empty() {
            return;
        }
        self.state.borrow_mut().busy = true;
        self.render();
        self.show_toast(t("Checking the account…"));
        self.worker.send(WorkerCmd::Refresh(name));
    }

    fn refresh_daemon_status(&self) {
        self.worker.poll_daemon_status();
    }

    fn login(&self) {
        self.state.borrow_mut().busy = true;
        self.render();
        self.show_toast(t("Opening the browser…"));
        self.worker.send(WorkerCmd::Login);
    }

    fn logout(&self) {
        let name = self.state.borrow().current_account.clone();
        if name.is_empty() {
            return;
        }
        self.state.borrow_mut().busy = true;
        self.render();
        self.show_toast(t("Signing out…"));
        self.worker.send(WorkerCmd::Logout(name));
    }

    fn confirm_remove_account(&self) {
        let (name, folder) = {
            let st = self.state.borrow();
            if st.current_account.is_empty() {
                return;
            }
            let folder = if st.sync_folder.is_empty() {
                t("its folder").to_owned()
            } else {
                st.sync_folder.clone()
            };
            (st.current_account.clone(), folder)
        };

        let heading = fill(t("Remove {account}?"), &[("account", &name)]);
        let body = fill(
            t("kpdrive signs this account out and forgets what it synced. The files in {folder} stay where they are."),
            &[("folder", &folder)],
        );

        let dialog = adw::AlertDialog::builder()
            .heading(&heading)
            .body(&body)
            .default_response("cancel")
            .close_response("cancel")
            .build();
        dialog.add_response("cancel", t("Cancel"));
        dialog.add_response("remove", t("Remove account"));
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);

        let c = self.clone();
        dialog.connect_response(None, move |_, resp| {
            if resp == "remove" {
                c.state.borrow_mut().busy = true;
                c.render();
                c.show_toast(t("Removing the account…"));
                c.worker.send(WorkerCmd::Remove(name.clone()));
            }
        });
        dialog.present(Some(&self.window));
    }

    fn present_autostart_dialog(&self) {
        let dialog = adw::AlertDialog::builder()
            .heading(t("Start Proton Drive automatically?"))
            .body(t(
                "Autostart is not enabled yet. Would you like the sync daemon to start automatically when you log in?",
            ))
            .default_response("enable")
            .close_response("later")
            .build();
        dialog.add_response("later", t("Not now"));
        dialog.add_response("enable", t("Enable autostart"));
        dialog.set_response_appearance("enable", adw::ResponseAppearance::Suggested);

        let c = self.clone();
        dialog.connect_response(None, move |_, resp| {
            if resp == "enable" {
                c.change_autostart(true);
            }
        });
        dialog.present(Some(&self.window));
    }

    fn present_occupied_folder_dialog(&self, folder: PathBuf, question: String) {
        let dialog = adw::AlertDialog::builder()
            .heading(t("The folder is not empty"))
            .body(&question)
            .default_response("cancel")
            .close_response("cancel")
            .build();
        dialog.add_response("cancel", t("Cancel"));
        dialog.add_response("merge", kpdrive::sync::Occupied::Merge.label());
        dialog.add_response("rename", kpdrive::sync::Occupied::Rename.label());

        let c = self.clone();
        dialog.connect_response(None, move |_, resp| match resp {
            "merge" => c.apply_sync_folder(folder.clone(), kpdrive::sync::Occupied::Merge),
            "rename" => c.apply_sync_folder(folder.clone(), kpdrive::sync::Occupied::Rename),
            _ => {}
        });
        dialog.present(Some(&self.window));
    }

    fn sync_now(&self) {
        let account = self.state.borrow().account();
        match account {
            Some(a) => kpdrive::daemon::poke_account(&a.username),
            None => kpdrive::daemon::poke(),
        }
        self.refresh_daemon_status();
    }

    fn toggle_pause(&self) {
        let target = !self.state.borrow().paused_by_hand;
        if let Err(e) = kpdrive::pause::set(target) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            st.paused_by_hand = target;
            st.refresh_daemon_status();
        }
        self.render();
    }

    fn open_sync_folder(&self) {
        let folder = self.state.borrow().sync_folder.clone();
        if folder.is_empty() {
            return;
        }
        self.launch_path(PathBuf::from(folder), t("the sync folder"));
    }

    fn open_backup_folder(&self) {
        let store = self.state.borrow().backup_store.clone();
        if store.is_empty() {
            return;
        }
        self.launch_path(PathBuf::from(store), t("the backup folder"));
    }

    fn open_ignore_file(&self) {
        let root = self.state.borrow().account().and_then(|a| current_root(&a));
        let Some(root) = root else {
            self.show_toast(t("No sync folder yet. Run: kpdrive setup"));
            return;
        };
        if let Err(e) = kpdrive::setup::ignore_template(&root) {
            let msg = fill(
                t("Cannot create the ignore file: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            return;
        }
        let path = root.join(kpdrive::sync::IGNORE_FILE);
        self.launch_path(path, kpdrive::sync::IGNORE_FILE);
    }

    fn pick_folder<F: Fn(PathBuf) + 'static>(&self, title: &str, initial: &str, on_pick: F) {
        let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
        if !initial.is_empty() {
            let f = gio::File::for_path(initial);
            dialog.set_initial_folder(Some(&f));
        }
        dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                on_pick(path);
            }
        });
    }

    fn pick_sync_folder(&self) {
        let current = self.state.borrow().sync_folder.clone();
        let c = self.clone();
        self.pick_folder(t("Choose the Proton Drive folder"), &current, move |path| {
            let state = c
                .state
                .borrow()
                .account()
                .and_then(|a| kpdrive::sync::load_state(&a).ok().flatten())
                .unwrap_or_default();
            if let Some(question) = kpdrive::sync::folder_question(&state, &path) {
                c.present_occupied_folder_dialog(path, question);
            } else {
                c.apply_sync_folder(path, kpdrive::sync::Occupied::Merge);
            }
        });
    }

    fn apply_sync_folder(&self, folder: PathBuf, choice: kpdrive::sync::Occupied) {
        let Some(account) = self.state.borrow().account() else {
            return;
        };
        let res = kpdrive::sync::open_state(&account)
            .and_then(|mut s| kpdrive::sync::set_folder(&account, &mut s, folder, choice));
        match res {
            Ok(note) => {
                kpdrive::daemon::poke();
                self.show_toast(&note);
            }
            Err(e) => {
                let msg = fill(
                    t("Cannot change the folder: {reason}"),
                    &[("reason", &format!("{e:#}"))],
                );
                self.show_toast(&msg);
            }
        }
        {
            let mut st = self.state.borrow_mut();
            let root = st
                .account()
                .and_then(|a| current_root(&a))
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            st.sync_folder = root;
        }
        self.render();
    }

    fn change_sync_photos(&self, on: bool) {
        let Some(account) = self.state.borrow().account() else {
            self.render();
            return;
        };
        if let Err(e) = account.update(|a| a.photos_sync = on) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.render();
            return;
        }
        self.state.borrow_mut().sync_photos = on;
        self.render();
        kpdrive::daemon::poke();
        self.show_toast(if on {
            t("Proton Photos will be downloaded with the next sync")
        } else {
            t("Proton Photos will be left alone")
        });
    }

    fn pick_photos_folder(&self) {
        let current = self.state.borrow().photos_folder.clone();
        let c = self.clone();
        self.pick_folder(
            t("Choose where Proton Photos are downloaded"),
            &current,
            move |path| {
                let Some(account) = c.state.borrow().account() else {
                    return;
                };
                if let Err(e) = set_photos_folder(&account, &path) {
                    c.show_toast(&format!("{e:#}"));
                    return;
                }
                c.state.borrow_mut().photos_folder = path.display().to_string();
                c.render();
                c.show_toast(t(
                    "Photos will be downloaded into that folder from the next pass",
                ));
            },
        );
    }

    fn pick_ingest_folder(&self) {
        let current = self.state.borrow().ingest_folder.clone();
        let c = self.clone();
        self.pick_folder(
            t("Choose the folder to upload photos from"),
            &current,
            move |path| c.apply_ingest_folder(Some(path)),
        );
    }

    fn apply_ingest_folder(&self, folder: Option<PathBuf>) {
        let Some(account) = self.state.borrow().account() else {
            self.render();
            return;
        };
        if let Err(e) = set_ingest_folder(&account, folder.as_deref()) {
            self.show_toast(&format!("{e:#}"));
            self.render();
            return;
        }
        self.state.borrow_mut().ingest_folder = folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.render();
        kpdrive::daemon::poke();
        self.show_toast(if folder.is_some() {
            t("Photos put in that folder will be uploaded to Proton Photos")
        } else {
            t("No longer uploading photos")
        });
    }

    fn change_ingest_perm_rm(&self, on: bool) {
        let Some(account) = self.state.borrow().account() else {
            self.render();
            return;
        };
        if let Err(e) = account.update(|a| a.photos_ingestion_perm_rm = on) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.render();
            return;
        }
        self.state.borrow_mut().ingest_perm_rm = on;
        self.render();
    }

    fn change_network_pause(&self, network: &str, on: bool) {
        let net = network.to_owned();
        if let Err(e) = kpdrive::config::update(|config| {
            config.pause_on_networks.retain(|n| n != &net);
            if on {
                config.pause_on_networks.push(net.clone());
            }
            Ok(())
        }) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.worker.reload_env();
            return;
        }
        kpdrive::daemon::poke();
        self.worker.reload_env();
    }

    fn change_power_pause(&self, power: &str, on: bool) {
        let Some(parsed) = kpdrive::config::Power::parse(power) else {
            return;
        };
        if let Err(e) = kpdrive::config::update(|config| {
            config.pause_on_power.retain(|p| *p != parsed);
            if on {
                config.pause_on_power.push(parsed);
            }
            Ok(())
        }) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.worker.reload_env();
            return;
        }
        kpdrive::daemon::poke();
        self.worker.reload_env();
    }

    fn pick_backup_folder(&self) {
        let current = self.state.borrow().backup_folder.clone();
        let c = self.clone();
        self.pick_folder(t("Choose where backups are kept"), &current, move |path| {
            c.apply_backup_folder(Some(path));
        });
    }

    fn apply_backup_folder(&self, folder: Option<PathBuf>) {
        let told: String = match folder {
            None => {
                let was = kpdrive::backup::folder()
                    .map(|f| f.display().to_string())
                    .unwrap_or_default();
                match kpdrive::backup::unset_folder() {
                    Ok(()) => fill(
                        t("No longer backing up. What is in {folder} stays there."),
                        &[("folder", &was)],
                    ),
                    Err(e) => fill(
                        t("Cannot save the setting: {reason}"),
                        &[("reason", &format!("{e:#}"))],
                    ),
                }
            }
            Some(path) => match kpdrive::backup::set_folder(&path) {
                Ok(_) => t("The sync folders will be backed up there every hour").into(),
                Err(e) => format!("{e:#}"),
            },
        };
        kpdrive::daemon::poke();
        self.state.borrow_mut().refresh_daemon_status();
        self.render();
        self.show_toast(&told);
    }

    fn change_backup_days(&self, days: u64) {
        let days = days.clamp(1, 3650);
        if let Err(e) = kpdrive::config::update(|config| {
            config.backup_retention_days = days;
            Ok(())
        }) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.render();
            return;
        }
        self.state.borrow_mut().backup_days = days;
        self.render();
    }

    fn backup_now(&self) {
        let Some(account) = self.state.borrow().account() else {
            return;
        };
        let (Some(folder), Some(root)) = (kpdrive::backup::folder(), current_root(&account)) else {
            return;
        };
        let store = kpdrive::backup::store(&folder, &account);
        let days = kpdrive::backup::retention();
        {
            let mut st = self.state.borrow_mut();
            st.backing_up = true;
            st.backup_status = t("Backing up…").to_owned();
        }
        self.render();
        self.worker
            .run_backup_now(account.username, root, folder, store, days);
    }

    fn change_autostart(&self, on: bool) {
        if on {
            if let Err(e) = kpdrive::setup::autostart() {
                let msg = fill(
                    t("Cannot save the setting: {reason}"),
                    &[("reason", &format!("{e:#}"))],
                );
                self.state.borrow_mut().reload_autostart();
                self.render();
                self.show_toast(&msg);
                return;
            }
            self.state.borrow_mut().autostart = true;
            let told: String = match kpdrive::daemon::start() {
                Ok(true) => t("Autostart enabled and sync daemon started").into(),
                Ok(false) => t("Autostart enabled").into(),
                Err(e) => fill(
                    t("Autostart enabled, but could not start the sync daemon: {reason}"),
                    &[("reason", &format!("{e:#}"))],
                ),
            };
            self.state.borrow_mut().refresh_daemon_status();
            self.render();
            self.show_toast(&told);
        } else {
            if let Err(e) = kpdrive::setup::disable_autostart() {
                let msg = fill(
                    t("Cannot save the setting: {reason}"),
                    &[("reason", &format!("{e:#}"))],
                );
                self.state.borrow_mut().reload_autostart();
                self.render();
                self.show_toast(&msg);
                return;
            }
            self.state.borrow_mut().autostart = false;
            self.render();
            self.show_toast(t("Autostart disabled"));
        }
    }

    fn change_log_retention(&self, days: u64) {
        let days = days.clamp(1, 3650);
        if let Err(e) = kpdrive::config::update(|config| {
            config.log_retention_days = days;
            Ok(())
        }) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.render();
            return;
        }
        match kpdrive::log::prune(days) {
            Ok(0) => {}
            Ok(n) => {
                let msg = fill(
                    kpdrive::i18n::tn(
                        "removed {n} log file older than {days} days",
                        "removed {n} log files older than {days} days",
                        n as u64,
                    ),
                    &[("n", &n.to_string()), ("days", &days.to_string())],
                );
                self.show_toast(&msg);
            }
            Err(e) => {
                let msg = fill(
                    t("Cannot prune the log: {reason}"),
                    &[("reason", &format!("{e:#}"))],
                );
                self.show_toast(&msg);
            }
        }
        {
            let mut st = self.state.borrow_mut();
            st.retention_days = days;
            let term = st.log_search.clone();
            st.reload_logs(&term);
        }
        self.render();
    }

    fn change_log_level(&self, level: &str) {
        let Some(parsed) = kpdrive::config::LogLevel::parse(level) else {
            return;
        };
        if let Err(e) = kpdrive::config::update(|config| {
            config.log_level = parsed;
            Ok(())
        }) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.render();
            return;
        }
        self.state.borrow_mut().log_level = parsed.name().to_owned();
        self.render();
        self.show_toast(match parsed {
            kpdrive::config::LogLevel::Info => t("Storing everything from now on"),
            kpdrive::config::LogLevel::Warn => t("Storing warnings and errors from now on"),
            kpdrive::config::LogLevel::Error => t("Storing errors from now on"),
        });
    }

    fn search_logs(&self, term: &str) {
        self.state.borrow_mut().reload_logs(term);
        self.render();
    }

    fn install_update(&self) {
        kpdrive::daemon::install_update();
        self.state.borrow_mut().updating = true;
        self.render_daemon_status();
    }

    fn open_update_page(&self) {
        let page = self.state.borrow().update_page.clone();
        if kpdrive::update::is_allowed_release_page(&page) {
            self.open_url(&page, t("the release page"));
        } else if !page.is_empty() {
            let msg = fill(
                t("Could not open {what} ({url})"),
                &[("what", t("the release page")), ("url", &page)],
            );
            self.show_toast(&msg);
        }
    }

    fn change_check_updates(&self, on: bool) {
        if let Err(e) = kpdrive::config::update(|config| {
            config.check_updates = on;
            Ok(())
        }) {
            let msg = fill(
                t("Cannot save the setting: {reason}"),
                &[("reason", &format!("{e:#}"))],
            );
            self.show_toast(&msg);
            self.render();
            return;
        }
        self.state.borrow_mut().check_updates = on;
        self.render();
    }

    fn open_url(&self, url: &str, what: &str) {
        self.launch_uri(url, what, true);
    }

    fn launch_uri(&self, url: &str, what: &str, announce_success: bool) {
        if !url.starts_with("https://") {
            let msg = fill(
                t("Could not open {what} ({url})"),
                &[("what", what), ("url", url)],
            );
            self.show_toast(&msg);
            return;
        }
        let launcher = gtk::UriLauncher::new(url);
        let c = self.clone();
        let url_owned = url.to_owned();
        let what_owned = what.to_owned();
        launcher.launch(Some(&self.window), gio::Cancellable::NONE, move |res| {
            match res {
                Ok(()) if announce_success => {
                    let msg = fill(t("Opened {what}"), &[("what", &what_owned)]);
                    c.show_toast(&msg);
                }
                Ok(()) => {}
                Err(_) => {
                    let msg = fill(
                        t("Could not open {what} ({url})"),
                        &[("what", &what_owned), ("url", &url_owned)],
                    );
                    c.show_toast(&msg);
                }
            }
        });
    }

    fn launch_path(&self, path: PathBuf, what: &str) {
        let file = gio::File::for_path(&path);
        let launcher = gtk::FileLauncher::new(Some(&file));
        let c = self.clone();
        let display = path.display().to_string();
        let what_owned = what.to_owned();
        launcher.launch(Some(&self.window), gio::Cancellable::NONE, move |res| {
            match res {
                Ok(()) => {
                    let msg = fill(t("Opened {what}"), &[("what", &what_owned)]);
                    c.show_toast(&msg);
                }
                Err(_) => {
                    let msg = fill(
                        t("Could not open {what} ({url})"),
                        &[("what", &what_owned), ("url", &display)],
                    );
                    c.show_toast(&msg);
                }
            }
        });
    }
}
