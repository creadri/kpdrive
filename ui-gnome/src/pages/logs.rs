//! Activity logs page with live search, dynamic light/dark severity tags, and empty state.

use crate::state::AppState;
use adw::prelude::*;
use gtk::glib;
use kpdrive::i18n::{fill, t, tn};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct LogsPage {
    pub root: gtk::Box,
    count_label: gtk::Label,
    content_stack: gtk::Stack,
    scrolled: gtk::ScrolledWindow,
    buffer: gtk::TextBuffer,
    empty_status: adw::StatusPage,
    error_tag: gtk::TextTag,
    warn_tag: gtk::TextTag,
    last_rendered: Rc<RefCell<Option<(String, Vec<String>)>>>,
}

impl LogsPage {
    pub fn new(on_search: Box<dyn Fn(String)>) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .build();

        // Top search bar
        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(t("Search the log"))
            .hexpand(true)
            .build();
        let count_label = gtk::Label::builder()
            .css_classes(["dim-label", "numeric"])
            .build();

        let search_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        search_bar.append(&search_entry);
        search_bar.append(&count_label);

        let clamp = adw::Clamp::builder()
            .maximum_size(900)
            .child(&search_bar)
            .build();
        root.append(&clamp);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        // Log text buffer + dynamic severity tags
        let buffer = gtk::TextBuffer::new(None);
        let error_tag = gtk::TextTag::builder().name("error").build();
        let warn_tag = gtk::TextTag::builder().name("warn").build();
        let table = buffer.tag_table();
        table.add(&error_tag);
        table.add(&warn_tag);

        let style_mgr = adw::StyleManager::default();
        apply_tag_colors(&error_tag, &warn_tag, style_mgr.is_dark());
        {
            let err = error_tag.clone();
            let warn = warn_tag.clone();
            style_mgr.connect_dark_notify(move |mgr| {
                apply_tag_colors(&err, &warn, mgr.is_dark());
            });
        }

        let text_view = gtk::TextView::builder()
            .buffer(&buffer)
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .css_classes(["kpdrive-log-view"])
            .build();

        let scrolled = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&text_view)
            .build();

        let empty_status = adw::StatusPage::builder()
            .icon_name("document-open-recent-symbolic")
            .title(t("Nothing logged yet"))
            .description(t("This shows what has happened since the sync daemon started."))
            .vexpand(true)
            .build();

        let content_stack = gtk::Stack::builder()
            .vexpand(true)
            .hexpand(true)
            .build();
        content_stack.add_named(&scrolled, Some("list"));
        content_stack.add_named(&empty_status, Some("empty"));
        root.append(&content_stack);

        search_entry.connect_search_changed(move |entry| {
            on_search(entry.text().to_string());
        });

        Self {
            root,
            count_label,
            content_stack,
            scrolled,
            buffer,
            empty_status,
            error_tag,
            warn_tag,
            last_rendered: Rc::new(RefCell::new(None)),
        }
    }

    pub fn update(&self, state: &AppState) {
        let snapshot = (state.log_search.clone(), state.log_lines.clone());
        if self.last_rendered.borrow().as_ref() == Some(&snapshot) {
            return;
        }
        *self.last_rendered.borrow_mut() = Some(snapshot);

        let count = state.log_lines.len();
        let count_text = fill(
            tn("{n} line", "{n} lines", count as u64),
            &[("n", &count.to_string())],
        );
        self.count_label.set_text(&count_text);

        if count == 0 {
            if state.log_search.is_empty() {
                self.empty_status
                    .set_icon_name(Some("document-open-recent-symbolic"));
                self.empty_status.set_title(t("Nothing logged yet"));
                self.empty_status.set_description(Some(t(
                    "This shows what has happened since the sync daemon started.",
                )));
            } else {
                self.empty_status
                    .set_icon_name(Some("edit-find-symbolic"));
                self.empty_status.set_title(t("No lines match"));
                let desc = fill(
                    t("No line since the sync daemon started contains “{term}”."),
                    &[("term", &state.log_search)],
                );
                self.empty_status.set_description(Some(&desc));
            }
            self.content_stack.set_visible_child_name("empty");
            return;
        }

        self.buffer.set_text("");
        let mut iter = self.buffer.end_iter();
        for (idx, line) in state.log_lines.iter().enumerate() {
            if idx > 0 {
                self.buffer.insert(&mut iter, "\n");
            }
            if line.contains(" ERROR ") {
                self.buffer
                    .insert_with_tags(&mut iter, line, &[&self.error_tag]);
            } else if line.contains(" WARN ") {
                self.buffer
                    .insert_with_tags(&mut iter, line, &[&self.warn_tag]);
            } else {
                self.buffer.insert(&mut iter, line);
            }
        }

        self.content_stack.set_visible_child_name("list");
        let vadj = self.scrolled.vadjustment();
        glib::idle_add_local_once(move || {
            vadj.set_value(0.0);
        });
    }
}

fn apply_tag_colors(error_tag: &gtk::TextTag, warn_tag: &gtk::TextTag, dark: bool) {
    // Standard GNOME / Adwaita semantic red & amber colors for light & dark themes.
    if dark {
        error_tag.set_foreground(Some("#ff7b63"));
        warn_tag.set_foreground(Some("#f8e45c"));
    } else {
        error_tag.set_foreground(Some("#c01c28"));
        warn_tag.set_foreground(Some("#ae7b03"));
    }
}
