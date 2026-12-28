//! A column's name, which doubles as a switch, as in Meron: it lists the
//! other folders of the same account, and picking one points the column there,
//! where it stands on the board.

use super::at_start::AtStart;
use super::board::Column;
use super::boards::ColumnSpec;
use super::folder_actions::{row_name, same_folder};
use super::i18n::{plain, t};
use super::{FOLDER_FILTER_FROM, FOLDERS, Window, folders, is_feeds, label, str_of, unified_title};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

/// A folder to pick, or a step of a path no folder stands at.
#[derive(Debug, PartialEq)]
struct Line {
    depth: usize,
    icon: &'static str,
    name: String,
    unread: u64,
    /// What the column would show.
    spec: Option<ColumnSpec>,
}

/// How a folder stands to the column it is offered to.
#[derive(Debug, PartialEq)]
enum Stands {
    Shown,
    /// The board has another column of it.
    Taken,
    Free,
}

fn same(one: &ColumnSpec, other: &ColumnSpec) -> bool {
    one.account == other.account
        && one.query == other.query
        && if one.unified() {
            one.folder.eq_ignore_ascii_case(&other.folder)
        } else {
            same_folder(&one.folder, &other.folder)
        }
}

fn stands(offered: &ColumnSpec, column: &ColumnSpec, board: &[ColumnSpec]) -> Stands {
    if same(offered, column) {
        Stands::Shown
    } else if board.iter().any(|other| same(offered, other)) {
        Stands::Taken
    } else {
        Stands::Free
    }
}

/// The folders of the account `column` is of.
fn own_lines(column: &ColumnSpec, listed: &[Value], feeds: bool) -> Vec<Line> {
    let line = |row: folders::TreeRow| {
        let name = row_name(&row, feeds);
        let folder = row.folder.unwrap_or_default();
        let role = str_of(&folder, "role");
        let known = FOLDERS.iter().find(|known| known.role == role);
        let wire = str_of(&folder, "name");
        Line {
            depth: row.depth,
            icon: match known {
                Some(_) if feeds => "application-rss+xml-symbolic",
                Some(known) => known.icon,
                None => "folder-symbolic",
            },
            name,
            unread: folder["unread"].as_u64().unwrap_or(0),
            // A saved search is looked for in the folder picked.
            spec: (!wire.is_empty()).then(|| ColumnSpec {
                folder: wire,
                ..column.clone()
            }),
        }
    };
    folders::tree(listed).into_iter().map(line).collect()
}

/// The folders every account has, for a unified column.
fn unified_lines(column: &ColumnSpec) -> Vec<Line> {
    let line = |icon, name: &str, role: &str| Line {
        depth: 0,
        icon,
        name: name.to_string(),
        unread: 0,
        spec: Some(ColumnSpec {
            folder: role.to_string(),
            ..column.clone()
        }),
    };
    let mut lines: Vec<Line> = FOLDERS
        .iter()
        .map(|folder| line(folder.icon, unified_title(folder), folder.role))
        .collect();
    let starred = t("kanban.columns.unifiedStarred");
    lines.insert(1, line("starred-symbolic", starred, "starred"));
    lines
}

impl Window {
    /// Whether there may be other folders to point the column at. Feeds are
    /// often in none.
    pub(super) fn can_switch(&self, spec: &ColumnSpec) -> bool {
        if spec.of_chats() {
            return false;
        }
        let feeds = self
            .account(&spec.account)
            .is_some_and(|account| is_feeds(&account));
        let listed = self.board.listed.borrow();
        !feeds
            || listed
                .get(&spec.account)
                .is_some_and(|all| all.iter().any(|folder| folder["role"] == "folder"))
    }

    /// `title`, to press for the other folders. The button, and what holds
    /// it in the column's head.
    pub(super) fn folder_switch(
        self: &Rc<Self>,
        spec: &ColumnSpec,
        title: &gtk::Label,
    ) -> (gtk::MenuButton, AtStart) {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        content.append(title);
        content.append(&gtk::Image::from_icon_name("pan-down-symbolic"));

        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        list.add_css_class("folder-list");
        let filter = gtk::SearchEntry::builder()
            .placeholder_text(t("folders.searchPlaceholder"))
            .visible(false)
            .build();
        filter.add_css_class("folder-filter");
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height(420)
            .child(&list)
            .build();
        let choices = gtk::Box::new(gtk::Orientation::Vertical, 6);
        choices.append(&filter);
        choices.append(&scroll);
        let popover = gtk::Popover::builder().child(&choices).build();
        let button = gtk::MenuButton::builder()
            .child(&content)
            .popover(&popover)
            .tooltip_text(t("kanban.actions.switchFolder"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "column-title"])
            .build();

        let lines: Rc<RefCell<Vec<Line>>> = Rc::default();
        let (shown, needle) = (lines.clone(), filter.downgrade());
        list.set_filter_func(move |row| {
            let shown = shown.borrow();
            let keys: Vec<(usize, &str, bool)> = shown
                .iter()
                .map(|line| (line.depth, line.name.as_str(), line.spec.is_some()))
                .collect();
            let typed = needle.upgrade().map(|needle| needle.text());
            folders::filtered(&keys, &typed.unwrap_or_default())
                .get(row.index() as usize)
                .copied()
                .unwrap_or(true)
        });
        let filtering = list.downgrade();
        filter.connect_search_changed(move |_| {
            if let Some(list) = filtering.upgrade() {
                list.invalidate_filter();
            }
        });

        let (w, of) = (Rc::downgrade(self), spec.clone());
        let (filled, filling, searching) = (lines.clone(), list.downgrade(), filter.downgrade());
        let fill = Rc::new(move || {
            let (Some(w), Some(list), Some(filter)) =
                (w.upgrade(), filling.upgrade(), searching.upgrade())
            else {
                return;
            };
            let now = w.lines_for(&of);
            if *filled.borrow() == now && list.first_child().is_some() {
                return;
            }
            filter.set_visible(now.len() > FOLDER_FILTER_FROM);
            // Set first, as each row is filtered on its way in.
            let board = w.columns_shown();
            filled.replace(now);
            list.remove_all();
            let rows: Vec<gtk::ListBoxRow> = filled
                .borrow()
                .iter()
                .map(|line| switch_row(line, &of, &board))
                .collect();
            for row in &rows {
                list.append(row);
            }
            if rows.is_empty() {
                list.set_placeholder(Some(&label(t("folders.loading"), &["dim-label"])));
            }
        });
        let (w, account, filter_shown) = (
            Rc::downgrade(self),
            spec.account.clone(),
            filter.downgrade(),
        );
        let (redrawn, listing) = (lines.clone(), list.downgrade());
        let unified = spec.unified();
        popover.connect_show(move |_| {
            // The board may have other columns by now.
            redrawn.borrow_mut().clear();
            if let Some(list) = listing.upgrade() {
                list.remove_all();
            }
            fill();
            if let Some(filter) = filter_shown.upgrade().filter(|filter| filter.is_visible()) {
                filter.grab_focus();
            }
            let Some(w) = w.upgrade().filter(|_| !unified) else {
                return;
            };
            // As they are on the server, when it has told.
            let (account, fill) = (account.clone(), fill.clone());
            let listing = listing.clone();
            glib::spawn_future_local(async move {
                let params = json!({ "account": account, "refresh": true });
                match w.core.call("folders.list", params).await {
                    Ok(answer) => {
                        let listed = answer["folders"].as_array().cloned().unwrap_or_default();
                        w.board.listed.borrow_mut().insert(account, listed);
                        fill();
                    }
                    // Those known already can still be picked.
                    Err(err) => w.say(&plain(&err)),
                }
                if let Some(list) = listing.upgrade() {
                    list.set_placeholder(Some(&label(t("folders.noneAvailable"), &["dim-label"])));
                }
            });
        });
        let cleared = filter.downgrade();
        popover.connect_closed(move |_| {
            if let Some(filter) = cleared.upgrade() {
                filter.set_text("");
            }
        });
        let (w, of, popover) = (Rc::downgrade(self), spec.clone(), popover.downgrade());
        list.connect_row_activated(move |_, row| {
            let picked = {
                let lines = lines.borrow();
                lines
                    .get(row.index() as usize)
                    .and_then(|line| line.spec.clone())
            };
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            let (Some(w), Some(picked)) = (w.upgrade(), picked) else {
                return;
            };
            let of = of.clone();
            // The column goes with its menu, once that has closed.
            glib::idle_add_local_once(move || w.switch_column(&of, picked));
        });
        let place = AtStart::of(&button);
        (button, place)
    }

    fn lines_for(&self, spec: &ColumnSpec) -> Vec<Line> {
        if spec.unified() {
            return unified_lines(spec);
        }
        let feeds = self
            .account(&spec.account)
            .is_some_and(|account| is_feeds(&account));
        let listed = self.board.listed.borrow();
        let own = listed
            .get(&spec.account)
            .map(Vec::as_slice)
            .unwrap_or_default();
        own_lines(spec, own, feeds)
    }

    /// Point the column at another folder, as the same column otherwise.
    pub(super) fn switch_column(self: &Rc<Self>, from: &ColumnSpec, to: ColumnSpec) {
        let board = self.columns_shown();
        if stands(&to, from, &board) != Stands::Free || !board.contains(from) {
            return;
        }
        // Left from when the board had it before.
        if self.is_minimized(&to) {
            self.save_minimized(&to, false);
        }
        self.change_columns(|columns| {
            if let Some(at) = columns.iter().position(|other| other == from) {
                columns[at] = to.clone();
            }
        });
        self.move_own_filters(&[(from.clone(), to.clone())]);
        self.redraw_switched(from, &to);
    }
}

fn switch_row(line: &Line, column: &ColumnSpec, board: &[ColumnSpec]) -> gtk::ListBoxRow {
    let stands = line.spec.as_ref().map(|spec| stands(spec, column, board));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.set_margin_start(line.depth as i32 * 16);
    let current = stands == Some(Stands::Shown);
    content.append(&gtk::Image::from_icon_name(if current {
        "object-select-symbolic"
    } else {
        line.icon
    }));
    let classes: &[&str] = match stands {
        Some(Stands::Shown) => &["heading", "accent"],
        None => &["dim-label"],
        _ => &[],
    };
    let name = label(&line.name, classes);
    name.set_hexpand(true);
    name.set_max_width_chars(28);
    content.append(&name);
    if line.unread > 0 {
        content.append(&label(&line.unread.to_string(), &["caption", "dim-label"]));
    }
    let row = gtk::ListBoxRow::builder()
        .child(&content)
        .activatable(stands == Some(Stands::Free))
        .selectable(false)
        .build();
    if stands == Some(Stands::Taken) {
        row.set_sensitive(false);
        row.set_tooltip_text(Some(t("kanban.columns.alreadyThere")));
    }
    row
}

/// Whether the button has other folders to offer; without, it is a name.
pub fn offer(column: &Column, can: bool) {
    let Some(button) = &column.switch else { return };
    button.set_can_target(can);
    button.set_focusable(can);
    if let Some(arrow) = column.title.next_sibling() {
        arrow.set_visible(can);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn searching(account: &str, folder: &str, query: &str) -> ColumnSpec {
        ColumnSpec {
            query: Some(query.to_string()),
            ..ColumnSpec::new(account, folder)
        }
    }

    #[test]
    fn a_folder_with_a_column_already_is_not_offered() {
        let column = ColumnSpec::new("a", "INBOX");
        let board = [
            column.clone(),
            ColumnSpec::new("a", "Done"),
            ColumnSpec::new("b", "To do"),
            searching("a", "Later", "from:bob"),
        ];
        let offered = |folder: &str| stands(&ColumnSpec::new("a", folder), &column, &board);
        assert_eq!(offered("Inbox"), Stands::Shown);
        assert_eq!(offered("Done"), Stands::Taken);
        assert_eq!(offered("To do"), Stands::Free);
        // A saved search is only in the way of the same one.
        assert_eq!(offered("Later"), Stands::Free);
        let search = searching("a", "INBOX", "from:bob");
        let offered = |folder: &str| stands(&searching("a", folder, "from:bob"), &search, &board);
        assert_eq!(offered("Later"), Stands::Taken);
        assert_eq!(offered("Done"), Stands::Free);
    }

    #[test]
    fn a_saved_search_keeps_its_words_in_another_folder() {
        let listed = [
            json!({ "name": "INBOX", "display_name": "INBOX", "role": "inbox", "unread": 2 }),
            json!({ "name": "Work/Now", "display_name": "Work/Now", "delimiter": "/",
                "role": "folder" }),
        ];
        let column = searching("a", "INBOX", "from:bob");
        let lines = own_lines(&column, &listed, false);
        let seen: Vec<(usize, &str, Option<&ColumnSpec>)> = lines
            .iter()
            .map(|line| (line.depth, line.name.as_str(), line.spec.as_ref()))
            .collect();
        let now = searching("a", "Work/Now", "from:bob");
        assert_eq!(
            seen,
            [
                (0, "Inbox", Some(&column)),
                (0, "Work", None),
                (1, "Now", Some(&now)),
            ]
        );
        assert_eq!(lines[0].unread, 2);
    }
}
