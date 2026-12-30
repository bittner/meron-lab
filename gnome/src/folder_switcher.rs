//! The folder switcher: the folders every account has, or the selected account's
//! own as a tree, and what the mail list shows of the mailbox.

use super::i18n::{Msg, msg, t};
use super::{Mailbox, Window, folder_actions, folders, label, menus, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

/// A line of the folder switcher: how deep it is, its name, icon and unread
/// count, what it shows (none for a heading), and its path.
type FolderLine = (usize, String, &'static str, u64, Option<Shown>, String);

/// More folders than this, and the switcher offers a filter.
pub(super) const FOLDER_FILTER_FROM: usize = 8;

/// A folder every account can have, found by its role in each account (feeds
/// only have an inbox).
#[derive(PartialEq)]
pub(super) struct Folder {
    pub(super) role: &'static str,
    pub(super) label: Msg,
    pub(super) icon: &'static str,
}

pub(super) const FOLDERS: [Folder; 6] = [
    Folder {
        role: "inbox",
        label: msg("folders.roles.inbox"),
        icon: "mail-unread-symbolic",
    },
    Folder {
        role: "sent",
        label: msg("folders.roles.sent"),
        icon: "mail-send-symbolic",
    },
    Folder {
        role: "drafts",
        label: msg("folders.roles.drafts"),
        icon: "document-edit-symbolic",
    },
    Folder {
        role: "archive",
        label: msg("folders.roles.archive"),
        icon: "folder-symbolic",
    },
    Folder {
        role: "junk",
        label: msg("folders.roles.junk"),
        icon: "mail-mark-junk-symbolic",
    },
    Folder {
        role: "trash",
        label: msg("folders.roles.trash"),
        icon: "user-trash-symbolic",
    },
];

/// What the middle pane shows of the mailbox: a folder every account has,
/// by role, or one of the selected account's own.
#[derive(Clone, PartialEq)]
pub(super) enum Shown {
    Role(&'static Folder),
    /// Starred conversations and posts, from every folder.
    Starred,
    Own {
        name: String,
        leaf: String,
    },
}

impl Shown {
    pub(super) fn label(&self) -> &str {
        match self {
            Shown::Role(folder) => folder.label.t(),
            Shown::Starred => t("filters.starred"),
            Shown::Own { leaf, .. } => leaf,
        }
    }

    pub(super) fn icon(&self) -> &'static str {
        match self {
            Shown::Role(folder) => folder.icon,
            Shown::Starred => "starred-symbolic",
            Shown::Own { .. } => "folder-symbolic",
        }
    }

    pub(super) fn is_inbox(&self) -> bool {
        *self == Shown::Role(&FOLDERS[0])
    }
}

/// A row of the folder switcher: what picking it shows (nothing for a
/// heading), and the text the filter matches.
pub(super) struct FolderRow {
    pub(super) shown: Option<Shown>,
    path: String,
    depth: usize,
    /// Left by the filter (see folders::filtered).
    pub(super) visible: bool,
}

impl Window {
    /// Read the shown account's folders again for the switcher, as stored.
    pub(super) fn reload_folders(self: Rc<Self>) {
        let Mailbox::Account { id, .. } = self.mailbox.borrow().clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            let params = json!({ "account": id, "refresh": false });
            let since = self.board.marks.now();
            if let Ok(listed) = self.core.call("folders.list", params).await {
                let listed = listed["folders"].as_array().cloned().unwrap_or_default();
                self.show_account_folders(&id, listed, since);
            }
        });
    }

    /// Keep an account's folders for the switcher, while it is the one shown.
    pub(super) fn show_account_folders(
        self: &Rc<Self>,
        account: &str,
        listed: Vec<Value>,
        since: u64,
    ) {
        let current =
            matches!(&*self.mailbox.borrow(), Mailbox::Account { id, .. } if id == account);
        if !current {
            return;
        }
        let counted = || {
            let mut kept = self.account_folders.borrow().clone();
            if let Some((account, listed)) = &mut kept {
                let (marks, since) = (&self.board.marks, self.folders_at.get());
                marks.count_folders(account, listed, since, &self.accounts.borrow());
            }
            kept
        };
        let before = counted();
        self.account_folders
            .replace(Some((account.to_string(), listed)));
        self.folders_at.set(since);
        if counted() == before {
            return;
        }
        self.render_folders();
    }

    /// Fill the folder switcher: the folders every account has in the unified
    /// view, or the selected account's own as a tree, as in Meron. The folder
    /// shown is the selected row.
    pub(super) fn render_folders(self: &Rc<Self>) {
        let mut rows: Vec<FolderLine> = Vec::new();
        self.new_folder
            .set_visible(matches!(&*self.mailbox.borrow(), Mailbox::Account { .. }));
        let is_view = matches!(&*self.mailbox.borrow(), Mailbox::View { .. });
        if let Some(list) = self
            .folder_list
            .ancestor(gtk::ScrolledWindow::static_type())
        {
            list.set_visible(!is_view);
        }
        while let Some(tool) = self.view_tools.first_child() {
            self.view_tools.remove(&tool);
        }
        match &*self.mailbox.borrow() {
            // It has no folders to switch to: what can be done with it is
            // here instead.
            Mailbox::View { id, .. } => {
                let items = self
                    .view_choices(id)
                    .into_iter()
                    .map(|(icon, text, run)| menus::Item::new(icon, text, move || run()));
                menus::fill(
                    &self.view_tools,
                    &self.folder_popover,
                    &vec![items.collect()],
                );
            }
            Mailbox::Unified => {
                for folder in &FOLDERS {
                    rows.push((
                        0,
                        folder.label.to_string(),
                        folder.icon,
                        0,
                        Some(Shown::Role(folder)),
                        folder.label.to_string(),
                    ));
                }
                rows.insert(1, starred_row());
            }
            Mailbox::Account { id, feeds, .. } => {
                let account_folders = self.account_folders.borrow();
                let mut listed = account_folders
                    .as_ref()
                    .filter(|(account, _)| account == id)
                    .map(|(_, listed)| listed.clone())
                    .unwrap_or_default();
                let (marks, since) = (&self.board.marks, self.folders_at.get());
                marks.count_folders(id, &mut listed, since, &self.accounts.borrow());
                let listed = listed.as_slice();
                for mut row in folders::tree(listed) {
                    row.leaf = folder_actions::row_name(&row, *feeds);
                    let Some(folder) = &row.folder else {
                        rows.push((
                            row.depth,
                            row.leaf,
                            "folder-symbolic",
                            0,
                            None,
                            String::new(),
                        ));
                        continue;
                    };
                    let name = str_of(folder, "name");
                    let role = str_of(folder, "role");
                    // A role's folder is picked as the role, so it stays
                    // chosen going to another account; any other is the
                    // account's own.
                    let by_role = FOLDERS.iter().find(|known| {
                        known.role == role
                            && (role == "inbox"
                                || folders::for_role(listed, &role).as_deref() == Some(&name))
                    });
                    let shown = match by_role {
                        Some(known) => Shown::Role(known),
                        None => Shown::Own {
                            name,
                            leaf: row.leaf.clone(),
                        },
                    };
                    let path = match str_of(folder, "display_name") {
                        path if path.is_empty() || role == "inbox" => row.leaf.clone(),
                        path => path,
                    };
                    rows.push((
                        row.depth,
                        row.leaf,
                        by_role.map_or("folder-symbolic", |known| known.icon),
                        folder["unread"].as_u64().unwrap_or(0),
                        Some(shown),
                        path,
                    ));
                }
                if id != "local" {
                    rows.insert(rows.len().min(1), starred_row());
                }
            }
        }
        let current = self.folder.borrow().clone();
        self.folder_list.remove_all();
        let mut kept = Vec::with_capacity(rows.len());
        for (depth, leaf, icon, unread, shown, path) in rows {
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row_box.set_margin_start(depth as i32 * 16);
            row_box.append(&gtk::Image::from_icon_name(icon));
            let name = label(&leaf, if shown.is_some() { &[] } else { &["dim-label"] });
            name.set_hexpand(true);
            name.set_max_width_chars(28);
            row_box.append(&name);
            if unread > 0 {
                row_box.append(&label(&unread.to_string(), &["caption", "dim-label"]));
            }
            if let Mailbox::Account { feeds, .. } = &*self.mailbox.borrow() {
                let account_folders = self.account_folders.borrow();
                let listed = account_folders
                    .as_ref()
                    .map(|(_, listed)| listed.as_slice())
                    .unwrap_or_default();
                let name = match &shown {
                    Some(Shown::Own { name, .. }) => Some(name.clone()),
                    Some(Shown::Role(known)) => folders::for_role(listed, known.role),
                    _ => None,
                };
                let folder = listed
                    .iter()
                    .find(|folder| Some(str_of(folder, "name")) == name);
                if let Some(folder) = folder {
                    row_box.append(&self.folder_menu(folder, *feeds));
                }
            }
            let row = gtk::ListBoxRow::builder()
                .child(&row_box)
                .activatable(shown.is_some())
                .selectable(shown.is_some())
                .tooltip_text(&path)
                .build();
            self.folder_list.append(&row);
            if shown.as_ref() == Some(&current) {
                self.folder_list.select_row(Some(&row));
            }
            kept.push(FolderRow {
                shown,
                path,
                depth,
                visible: true,
            });
        }
        self.folder_filter
            .set_visible(kept.len() > FOLDER_FILTER_FROM);
        *self.folder_rows.borrow_mut() = kept;
        filter_folders(&self.folder_rows, &self.folder_filter.text());
        self.folder_list.invalidate_filter();
    }
}

/// What the folder is called for every account at once.
pub(super) fn unified_title(folder: &Folder) -> &'static str {
    t(match folder.role {
        "sent" => "kanban.columns.unifiedSent",
        "drafts" => "kanban.columns.unifiedDrafts",
        "archive" => "kanban.columns.unifiedArchive",
        "junk" => "kanban.columns.unifiedJunk",
        "trash" => "kanban.columns.unifiedTrash",
        _ => "kanban.columns.unifiedInbox",
    })
}

/// Apply the switcher's filter to its rows.
pub(super) fn filter_folders(rows: &RefCell<Vec<FolderRow>>, needle: &str) {
    let mut rows = rows.borrow_mut();
    let keys: Vec<(usize, &str, bool)> = rows
        .iter()
        .map(|row| (row.depth, row.path.as_str(), row.shown.is_some()))
        .collect();
    let visible = folders::filtered(&keys, needle);
    for (row, visible) in rows.iter_mut().zip(visible) {
        row.visible = visible;
    }
}

fn starred_row() -> FolderLine {
    (
        0,
        Shown::Starred.label().to_string(),
        Shown::Starred.icon(),
        0,
        Some(Shown::Starred),
        Shown::Starred.label().to_string(),
    )
}
