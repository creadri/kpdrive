//! Settings page: Files, Photos, Network, Power, Backup, Startup, and Logs.

use crate::state::AppState;
use adw::prelude::*;
use gtk::glib;
use kpdrive::i18n::{fill, t};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const SPIN_DEBOUNCE_MS: u64 = 500;

pub struct SettingsCallbacks {
    pub on_pick_sync_folder: Box<dyn Fn()>,
    pub on_open_ignore_file: Box<dyn Fn()>,
    pub on_toggle_sync_photos: Box<dyn Fn(bool)>,
    pub on_pick_photos_folder: Box<dyn Fn()>,
    pub on_enable_ingest_folder: Box<dyn Fn()>,
    pub on_disable_ingest_folder: Box<dyn Fn()>,
    pub on_pick_ingest_folder: Box<dyn Fn()>,
    pub on_toggle_ingest_perm_rm: Box<dyn Fn(bool)>,
    pub on_toggle_network_pause: Box<dyn Fn(String, bool)>,
    pub on_toggle_power_pause: Box<dyn Fn(String, bool)>,
    pub on_enable_backup: Box<dyn Fn()>,
    pub on_disable_backup: Box<dyn Fn()>,
    pub on_pick_backup_folder: Box<dyn Fn()>,
    pub on_change_backup_days: Box<dyn Fn(u64)>,
    pub on_backup_now: Box<dyn Fn()>,
    pub on_open_backup_folder: Box<dyn Fn()>,
    pub on_toggle_autostart: Box<dyn Fn(bool)>,
    pub on_change_log_retention: Box<dyn Fn(u64)>,
    pub on_change_log_level: Box<dyn Fn(String)>,
}

#[derive(Clone)]
pub struct SettingsPage {
    pub root: adw::PreferencesPage,
    syncing_ui: Rc<Cell<bool>>,
    files_group: adw::PreferencesGroup,
    sync_folder_row: adw::ActionRow,
    sync_folder_btn: gtk::Button,
    ignore_row: adw::ActionRow,
    photos_switch: adw::SwitchRow,
    photos_folder_row: adw::ActionRow,
    ingest_switch: adw::SwitchRow,
    ingest_folder_row: adw::ActionRow,
    ingest_perm_rm_switch: adw::SwitchRow,
    network_group: adw::PreferencesGroup,
    network_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    rendered_networks: Rc<RefCell<Option<(Vec<String>, Vec<String>, Vec<String>)>>>,
    on_toggle_network_pause: Rc<Box<dyn Fn(String, bool)>>,
    power_ac_switch: adw::SwitchRow,
    power_battery_switch: adw::SwitchRow,
    power_low_switch: adw::SwitchRow,
    backup_switch: adw::SwitchRow,
    backup_folder_row: adw::ActionRow,
    backup_days_row: adw::SpinRow,
    backup_status_row: adw::ActionRow,
    backup_spinner: adw::Spinner,
    backup_now_btn: gtk::Button,
    backup_open_btn: gtk::Button,
    autostart_switch: adw::SwitchRow,
    log_days_row: adw::SpinRow,
    log_level_row: adw::ComboRow,
}

impl SettingsPage {
    pub fn new(cb: SettingsCallbacks) -> Self {
        let syncing_ui = Rc::new(Cell::new(false));
        let root = adw::PreferencesPage::new();

        // ---- Files ----
        let files_group = adw::PreferencesGroup::builder()
            .title(t("Files"))
            .build();

        let sync_folder_btn = gtk::Button::builder()
            .label(t("Change…"))
            .valign(gtk::Align::Center)
            .build();
        let sync_folder_row = adw::ActionRow::builder()
            .title(t("Sync folder"))
            .build();
        sync_folder_row.add_suffix(&sync_folder_btn);
        files_group.add(&sync_folder_row);

        let ignore_row = adw::ActionRow::builder()
            .title(t("Ignored paths"))
            .subtitle(t("Ignore file…"))
            .activatable(true)
            .build();
        ignore_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        files_group.add(&ignore_row);

        root.add(&files_group);

        // ---- Photos ----
        let photos_group = adw::PreferencesGroup::builder()
            .title(t("Photos"))
            .build();

        let photos_switch = adw::SwitchRow::builder()
            .title(t("Also download Proton Photos"))
            .subtitle(t(
                "Your timeline is copied here every half hour. Nothing in Proton Photos is changed or deleted by it.",
            ))
            .build();
        photos_group.add(&photos_switch);

        let photos_folder_btn = gtk::Button::builder()
            .label(t("Change…"))
            .valign(gtk::Align::Center)
            .build();
        let photos_folder_row = adw::ActionRow::builder()
            .title(t("Download folder"))
            .build();
        photos_folder_row.add_suffix(&photos_folder_btn);
        photos_group.add(&photos_folder_row);

        let ingest_switch = adw::SwitchRow::builder()
            .title(t("Upload photos from a folder"))
            .subtitle(t(
                "Photos and videos put in this folder go up to Proton Photos within a minute, then leave the folder. Anything that cannot be uploaded stays.",
            ))
            .build();
        photos_group.add(&ingest_switch);

        let ingest_folder_btn = gtk::Button::builder()
            .label(t("Change…"))
            .valign(gtk::Align::Center)
            .build();
        let ingest_folder_row = adw::ActionRow::builder()
            .title(t("Upload folder"))
            .visible(false)
            .build();
        ingest_folder_row.add_suffix(&ingest_folder_btn);
        photos_group.add(&ingest_folder_row);

        let ingest_perm_rm_switch = adw::SwitchRow::builder()
            .title(t("Delete instead of moving to the trash"))
            .visible(false)
            .build();
        photos_group.add(&ingest_perm_rm_switch);

        root.add(&photos_group);

        // ---- Network ----
        let network_group = adw::PreferencesGroup::builder()
            .title(t("Network"))
            .description(t(
                "Syncing pauses while any ticked network is connected, such as a phone's hotspot. A sync already under way finishes first.",
            ))
            .build();
        root.add(&network_group);

        // ---- Power ----
        let power_group = adw::PreferencesGroup::builder()
            .title(t("Power"))
            .description(t(
                "Low battery is the level set in the system's power management settings. A sync already under way finishes first.",
            ))
            .build();

        let power_ac_switch = adw::SwitchRow::builder()
            .title(t("AC power"))
            .build();
        let power_battery_switch = adw::SwitchRow::builder()
            .title(t("Battery"))
            .build();
        let power_low_switch = adw::SwitchRow::builder()
            .title(t("Low battery"))
            .build();
        power_group.add(&power_ac_switch);
        power_group.add(&power_battery_switch);
        power_group.add(&power_low_switch);
        root.add(&power_group);

        // ---- Backup ----
        let backup_group = adw::PreferencesGroup::builder()
            .title(t("Backup"))
            .build();

        let backup_switch = adw::SwitchRow::builder()
            .title(t("Keep a backup of the sync folders"))
            .subtitle(t(
                "Every hour, the files that were changed or deleted since are set aside in the backup folder, where they can be brought back from. Pick a folder outside the sync folders, on another disk if you can.",
            ))
            .build();
        backup_group.add(&backup_switch);

        let backup_folder_btn = gtk::Button::builder()
            .label(t("Change…"))
            .valign(gtk::Align::Center)
            .build();
        let backup_folder_row = adw::ActionRow::builder()
            .title(t("Backup folder"))
            .visible(false)
            .build();
        backup_folder_row.add_suffix(&backup_folder_btn);
        backup_group.add(&backup_folder_row);

        let backup_days_adj = gtk::Adjustment::new(14.0, 1.0, 3650.0, 1.0, 7.0, 0.0);
        let backup_days_row = adw::SpinRow::builder()
            .title(t("Keep old versions for"))
            .subtitle(t("days"))
            .adjustment(&backup_days_adj)
            .numeric(true)
            .update_policy(gtk::SpinButtonUpdatePolicy::IfValid)
            .visible(false)
            .build();
        backup_group.add(&backup_days_row);

        let backup_spinner = adw::Spinner::builder()
            .width_request(16)
            .height_request(16)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let backup_now_btn = gtk::Button::builder()
            .label(t("Back up now"))
            .valign(gtk::Align::Center)
            .build();
        let backup_open_btn = gtk::Button::builder()
            .label(t("Open"))
            .valign(gtk::Align::Center)
            .build();
        let backup_status_row = adw::ActionRow::builder()
            .title(t("This account"))
            .visible(false)
            .build();
        backup_status_row.add_suffix(&backup_spinner);
        backup_status_row.add_suffix(&backup_now_btn);
        backup_status_row.add_suffix(&backup_open_btn);
        backup_group.add(&backup_status_row);

        root.add(&backup_group);

        // ---- Startup ----
        let startup_group = adw::PreferencesGroup::builder()
            .title(t("Startup"))
            .build();
        let autostart_switch = adw::SwitchRow::builder()
            .title(t("Start the sync daemon automatically when you log in"))
            .subtitle(t(
                "Runs kpdrive in the background with a tray icon so your files stay in sync.",
            ))
            .build();
        startup_group.add(&autostart_switch);
        root.add(&startup_group);

        // ---- Logs ----
        let logs_group = adw::PreferencesGroup::builder()
            .title(t("Logs"))
            .build();

        let log_days_adj = gtk::Adjustment::new(30.0, 1.0, 3650.0, 1.0, 7.0, 0.0);
        let log_days_row = adw::SpinRow::builder()
            .title(t("Keep logs for"))
            .subtitle(t("days"))
            .adjustment(&log_days_adj)
            .numeric(true)
            .update_policy(gtk::SpinButtonUpdatePolicy::IfValid)
            .build();
        logs_group.add(&log_days_row);

        let log_levels = gtk::StringList::new(&[
            t("Warnings and errors"),
            t("Everything"),
            t("Errors only"),
        ]);
        let log_level_row = adw::ComboRow::builder()
            .title(t("Store"))
            .model(&log_levels)
            .build();
        logs_group.add(&log_level_row);

        root.add(&logs_group);

        // ---- Signal wiring ----
        {
            let on_pick = cb.on_pick_sync_folder;
            sync_folder_btn.connect_clicked(move |_| on_pick());
        }
        {
            let on_open = cb.on_open_ignore_file;
            ignore_row.connect_activated(move |_| on_open());
        }
        {
            let guard = syncing_ui.clone();
            let on_toggle = cb.on_toggle_sync_photos;
            photos_switch.connect_active_notify(move |row| {
                if !guard.get() {
                    on_toggle(row.is_active());
                }
            });
        }
        {
            let on_pick = cb.on_pick_photos_folder;
            photos_folder_btn.connect_clicked(move |_| on_pick());
        }
        {
            // AdwSwitchRow flips before notify::active fires. When enabling,
            // revert immediately under `guard` and open the folder picker;
            // state refresh sets it active only if a valid folder is chosen.
            let guard = syncing_ui.clone();
            let on_enable = cb.on_enable_ingest_folder;
            let on_disable = cb.on_disable_ingest_folder;
            ingest_switch.connect_active_notify(move |row| {
                if guard.get() {
                    return;
                }
                if row.is_active() {
                    guard.set(true);
                    row.set_active(false);
                    guard.set(false);
                    on_enable();
                } else {
                    on_disable();
                }
            });
        }
        {
            let on_pick = cb.on_pick_ingest_folder;
            ingest_folder_btn.connect_clicked(move |_| on_pick());
        }
        {
            let guard = syncing_ui.clone();
            let on_toggle = cb.on_toggle_ingest_perm_rm;
            ingest_perm_rm_switch.connect_active_notify(move |row| {
                if !guard.get() {
                    on_toggle(row.is_active());
                }
            });
        }
        {
            let on_power = Rc::new(cb.on_toggle_power_pause);
            for (row, key) in [
                (&power_ac_switch, "ac"),
                (&power_battery_switch, "battery"),
                (&power_low_switch, "low_battery"),
            ] {
                let guard = syncing_ui.clone();
                let on_power = on_power.clone();
                let key = key.to_owned();
                row.connect_active_notify(move |r| {
                    if !guard.get() {
                        on_power(key.clone(), r.is_active());
                    }
                });
            }
        }
        {
            let guard = syncing_ui.clone();
            let on_enable = cb.on_enable_backup;
            let on_disable = cb.on_disable_backup;
            backup_switch.connect_active_notify(move |row| {
                if guard.get() {
                    return;
                }
                if row.is_active() {
                    guard.set(true);
                    row.set_active(false);
                    guard.set(false);
                    on_enable();
                } else {
                    on_disable();
                }
            });
        }
        {
            let on_pick = cb.on_pick_backup_folder;
            backup_folder_btn.connect_clicked(move |_| on_pick());
        }
        {
            // Debounced so stepping with +/- doesn't spam config writes.
            let guard = syncing_ui.clone();
            let on_days = Rc::new(cb.on_change_backup_days);
            let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
            backup_days_row.connect_value_notify(move |row| {
                if guard.get() {
                    return;
                }
                if let Some(id) = pending.borrow_mut().take() {
                    id.remove();
                }
                let val = (row.value().round() as u64).clamp(1, 3650);
                let on_days = on_days.clone();
                let pending_inner = pending.clone();
                let id = glib::timeout_add_local_once(
                    Duration::from_millis(SPIN_DEBOUNCE_MS),
                    move || {
                        *pending_inner.borrow_mut() = None;
                        on_days(val);
                    },
                );
                *pending.borrow_mut() = Some(id);
            });
        }
        {
            let on_now = cb.on_backup_now;
            backup_now_btn.connect_clicked(move |_| on_now());
        }
        {
            let on_open = cb.on_open_backup_folder;
            backup_open_btn.connect_clicked(move |_| on_open());
        }
        {
            let guard = syncing_ui.clone();
            let on_autostart = cb.on_toggle_autostart;
            autostart_switch.connect_active_notify(move |row| {
                if !guard.get() {
                    on_autostart(row.is_active());
                }
            });
        }
        {
            // Debounced so stepping down doesn't immediately prune logs mid-edit.
            let guard = syncing_ui.clone();
            let on_retention = Rc::new(cb.on_change_log_retention);
            let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
            log_days_row.connect_value_notify(move |row| {
                if guard.get() {
                    return;
                }
                if let Some(id) = pending.borrow_mut().take() {
                    id.remove();
                }
                let val = (row.value().round() as u64).clamp(1, 3650);
                let on_retention = on_retention.clone();
                let pending_inner = pending.clone();
                let id = glib::timeout_add_local_once(
                    Duration::from_millis(SPIN_DEBOUNCE_MS),
                    move || {
                        *pending_inner.borrow_mut() = None;
                        on_retention(val);
                    },
                );
                *pending.borrow_mut() = Some(id);
            });
        }
        {
            let guard = syncing_ui.clone();
            let on_level = cb.on_change_log_level;
            log_level_row.connect_selected_notify(move |row| {
                if guard.get() {
                    return;
                }
                let level = match row.selected() {
                    1 => "INFO",
                    2 => "ERROR",
                    _ => "WARN",
                };
                on_level(level.to_owned());
            });
        }

        Self {
            root,
            syncing_ui,
            files_group,
            sync_folder_row,
            sync_folder_btn,
            ignore_row,
            photos_switch,
            photos_folder_row,
            ingest_switch,
            ingest_folder_row,
            ingest_perm_rm_switch,
            network_group,
            network_rows: Rc::new(RefCell::new(Vec::new())),
            rendered_networks: Rc::new(RefCell::new(None)),
            on_toggle_network_pause: Rc::new(cb.on_toggle_network_pause),
            power_ac_switch,
            power_battery_switch,
            power_low_switch,
            backup_switch,
            backup_folder_row,
            backup_days_row,
            backup_status_row,
            backup_spinner,
            backup_now_btn,
            backup_open_btn,
            autostart_switch,
            log_days_row,
            log_level_row,
        }
    }

    pub fn update(&self, state: &AppState) {
        self.syncing_ui.set(true);

        // Multi-account context header
        if state.accounts.len() > 1 && !state.current_account.is_empty() {
            let desc = format!("{} {}", t("Account:"), state.current_account);
            self.files_group
                .set_description(Some(&glib::markup_escape_text(&desc)));
        } else {
            self.files_group.set_description(None);
        }

        // Files
        let has_account = !state.current_account.is_empty();
        let sync_text = if state.sync_folder.is_empty() {
            t("nowhere yet")
        } else {
            state.sync_folder.as_str()
        };
        self.sync_folder_row
            .set_subtitle(&glib::markup_escape_text(sync_text));
        self.sync_folder_btn.set_sensitive(has_account);
        self.ignore_row.set_sensitive(has_account);

        // Photos
        self.photos_switch.set_sensitive(has_account);
        self.photos_switch.set_active(state.sync_photos);
        let photos_text = if state.photos_folder.is_empty() {
            t("your Pictures folder")
        } else {
            state.photos_folder.as_str()
        };
        self.photos_folder_row
            .set_subtitle(&glib::markup_escape_text(photos_text));
        self.photos_folder_row.set_sensitive(has_account);

        let has_ingest = !state.ingest_folder.is_empty();
        self.ingest_switch.set_sensitive(has_account);
        self.ingest_switch.set_active(has_ingest);
        self.ingest_folder_row.set_visible(has_ingest);
        self.ingest_folder_row
            .set_subtitle(&glib::markup_escape_text(&state.ingest_folder));
        self.ingest_perm_rm_switch.set_visible(has_ingest);
        self.ingest_perm_rm_switch.set_active(state.ingest_perm_rm);

        // Network list
        self.rebuild_networks(state);

        // Power
        let battery_covered = state.pause_power.iter().any(|p| p == "battery");
        let label_power = |key: &str, base: &str| {
            if state.power_now == key {
                fill(t("{power} (now)"), &[("power", base)])
            } else {
                base.to_owned()
            }
        };
        self.power_ac_switch
            .set_title(&glib::markup_escape_text(&label_power("ac", t("AC power"))));
        self.power_ac_switch
            .set_active(state.pause_power.iter().any(|p| p == "ac"));

        self.power_battery_switch
            .set_title(&glib::markup_escape_text(&label_power("battery", t("Battery"))));
        self.power_battery_switch.set_active(battery_covered);

        self.power_low_switch.set_title(&glib::markup_escape_text(
            &label_power("low_battery", t("Low battery")),
        ));
        self.power_low_switch.set_sensitive(!battery_covered);
        self.power_low_switch.set_active(
            battery_covered || state.pause_power.iter().any(|p| p == "low_battery"),
        );

        // Backup
        let has_backup = !state.backup_folder.is_empty();
        self.backup_switch.set_active(has_backup);
        self.backup_folder_row.set_visible(has_backup);
        self.backup_folder_row
            .set_subtitle(&glib::markup_escape_text(&state.backup_folder));
        self.backup_days_row.set_visible(has_backup);
        if (self.backup_days_row.value() - state.backup_days as f64).abs() > 0.5 {
            self.backup_days_row.set_value(state.backup_days as f64);
        }
        self.update_backup_status(state);

        // Startup
        self.autostart_switch.set_active(state.autostart);

        // Logs
        if (self.log_days_row.value() - state.retention_days as f64).abs() > 0.5 {
            self.log_days_row.set_value(state.retention_days as f64);
        }
        let level_idx = match state.log_level.as_str() {
            "INFO" => 1,
            "ERROR" => 2,
            _ => 0,
        };
        if self.log_level_row.selected() != level_idx {
            self.log_level_row.set_selected(level_idx);
        }

        self.syncing_ui.set(false);
    }

    pub fn update_backup_status(&self, state: &AppState) {
        let has_account = !state.current_account.is_empty();
        let has_backup = !state.backup_folder.is_empty();
        self.backup_status_row
            .set_visible(has_backup && has_account);
        self.backup_status_row
            .set_subtitle(&glib::markup_escape_text(&state.backup_status));
        if state.backup_failed {
            self.backup_status_row.add_css_class("error");
        } else {
            self.backup_status_row.remove_css_class("error");
        }
        self.backup_spinner.set_visible(state.backing_up);
        self.backup_now_btn.set_sensitive(!state.backing_up);
        self.backup_open_btn
            .set_sensitive(!state.backup_store.is_empty());
    }

    fn rebuild_networks(&self, state: &AppState) {
        let snapshot = (
            state.networks.clone(),
            state.active_networks.clone(),
            state.pause_networks.clone(),
        );
        if self.rendered_networks.borrow().as_ref() == Some(&snapshot) {
            return;
        }
        *self.rendered_networks.borrow_mut() = Some(snapshot);

        let mut rows = self.network_rows.borrow_mut();
        for w in rows.drain(..) {
            self.network_group.remove(&w);
        }

        if state.networks.is_empty() {
            let empty_row = adw::ActionRow::builder()
                .title(t("NetworkManager lists no networks to choose from."))
                .sensitive(false)
                .build();
            self.network_group.add(&empty_row);
            rows.push(empty_row.upcast());
            return;
        }

        for net in &state.networks {
            let title = if state.active_networks.contains(net) {
                fill(t("{network} (connected)"), &[("network", net)])
            } else {
                net.clone()
            };
            let row = adw::SwitchRow::builder()
                .title(glib::markup_escape_text(&title))
                .active(state.pause_networks.contains(net))
                .build();

            let guard = self.syncing_ui.clone();
            let cb = self.on_toggle_network_pause.clone();
            let name = net.clone();
            row.connect_active_notify(move |r| {
                if !guard.get() {
                    cb(name.clone(), r.is_active());
                }
            });

            self.network_group.add(&row);
            rows.push(row.upcast());
        }
    }
}
