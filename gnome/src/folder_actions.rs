//! Working with an account's own folders: moving a conversation to one, and
//! making, renaming and deleting them from the folder switcher.

use super::i18n::{because, plain, t, tf};
use super::reader::MailThread;
use super::triage::Destination;
use super::{FOLDER_FILTER_FROM, FOLDERS, Load, Mailbox, Shown, Window, folders, label, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Something done with a folder of an account.
type OnFolder = Rc<dyn Fn(&Rc<Window>, &str, &Value)>;

/// The folder's name as the user reads it, with the path it sits under.
fn shown_name(folder: &Value) -> String {
    match str_of(folder, "display_name") {
        name if name.is_empty() => str_of(folder, "name"),
        name => name,
    }
}

/// How many folders sit under `folder`, and go with it.
fn nested(listed: &[Value], folder: &Value) -> usize {
    let delimiter = str_of(folder, "delimiter");
    if delimiter.is_empty() {
        return 0;
    }
    let under = format!("{}{delimiter}", str_of(folder, "name"));
    listed
        .iter()
        .filter(|other| str_of(other, "name").starts_with(&under))
        .count()
}

/// Whether one of the server's special folders sits under `folder`, which then
/// can't be deleted with it.
pub fn holds_special(listed: &[Value], folder: &Value) -> bool {
    let delimiter = str_of(folder, "delimiter");
    let under = format!("{}{delimiter}", str_of(folder, "name"));
    !delimiter.is_empty()
        && listed.iter().any(|other| {
            str_of(other, "name").starts_with(&under) && str_of(other, "role") != "folder"
        })
}

/// Where the folder shown went, given the `[old, new]` pairs of a rename.
fn renamed_to(result: &Value, name: &str) -> Option<String> {
    result["renamed"]
        .as_array()?
        .iter()
        .find(|pair| pair[0].as_str() == Some(name))?[1]
        .as_str()
        .map(str::to_string)
}

impl Window {
    /// The conversation's "Move to Folder".
    pub fn move_button(self: &Rc<Self>, ids: &MailThread) -> gtk::MenuButton {
        let button = gtk::MenuButton::builder()
            .icon_name("go-jump-symbolic")
            .tooltip_text(t("threads.moveConversation"))
            .css_classes(["flat", "circular"])
            .build();
        let (w, of, from) = (Rc::downgrade(self), ids.clone(), button.downgrade());
        let picker = self.folder_picker(&ids.account, Some(&ids.folder), move |to| {
            let (Some(w), Some(from)) = (w.upgrade(), from.upgrade()) else {
                return;
            };
            w.place_thread(&of, &from, to);
        });
        button.set_popover(Some(&picker));
        button
    }

    /// Move or copy a conversation, asked for from the button `from` in it.
    fn place_thread(self: &Rc<Self>, ids: &MailThread, from: &gtk::MenuButton, to: Destination) {
        let params = to.params(&ids.thread_id());
        if !to.copy {
            let done = tf("common.movedTo", &[("place", &to.path)]);
            self.clone()
                .remove_thread(ids, from, "mail.move", params, &done);
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            match w.core.call("mail.copy", params).await {
                // Gone from here meanwhile: there was nothing to copy.
                Ok(done) if done["copied"].as_i64().is_some_and(|n| n <= 0) => {
                    w.say(t("kanban.move.copyFailed"));
                }
                Ok(_) => w.say(&tf("common.copiedTo", &[("place", &to.path)])),
                Err(err) => w.say(&because(t("mail.toast.copyFailed"), &err)),
            }
            w.reload_quiet();
        });
    }

    /// Folders to pick one from, `own`'s account first, read as it opens.
    /// `current`, in that account, is where the mail is already.
    pub fn folder_picker(
        self: &Rc<Self>,
        own: &str,
        current: Option<&str>,
        run: impl Fn(Destination) + 'static,
    ) -> gtk::Popover {
        let popover = gtk::Popover::new();
        let closing = popover.downgrade();
        let (content, filter, fill) = self.folder_choices(own, current, None, move |to| {
            if let Some(popover) = closing.upgrade() {
                popover.popdown();
            }
            run(to);
        });
        popover.set_child(Some(&content));
        popover.connect_show(move |_| fill());
        let clearing = filter.downgrade();
        popover.connect_closed(move |_| {
            if let Some(filter) = clearing.upgrade() {
                filter.set_text("");
            }
        });
        popover
    }

    /// The same as a page of a menu, to move there or to `copy`.
    pub fn folder_page(
        self: &Rc<Self>,
        menu: &gtk::Popover,
        ids: &MailThread,
        copy: bool,
        run: impl Fn(Destination) + 'static,
    ) -> gtk::Widget {
        let closing = menu.downgrade();
        let at = Some(ids.folder.as_str());
        let (content, _, fill) = self.folder_choices(&ids.account, at, Some(copy), move |to| {
            if let Some(menu) = closing.upgrade() {
                menu.popdown();
            }
            run(to);
        });
        // Room for names, before they are read.
        content.set_size_request(240, -1);
        let account = content.first_child().and_downcast::<gtk::DropDown>();
        if let Some(account) = account.filter(|account| account.is_visible()) {
            let (w, of) = (Rc::downgrade(self), account.model());
            let lines = self.account_lines(Some(&account));
            let unfolding = super::menus::unfolds(&account, &lines, move |at| {
                let id = of.as_ref().and_then(|of| of.item(at));
                match (w.upgrade(), id.and_downcast::<gtk::StringObject>()) {
                    (Some(w), Some(id)) => w.account_line(&id.string()).upcast(),
                    _ => gtk::Box::default().upcast(),
                }
            });
            account.set_visible(false);
            content.prepend(&unfolding);
        }
        fill();
        content.upcast()
    }

    /// The folders, what narrows them, and what reads them. Whether the mail
    /// stays where it is too is asked unless `copying` says.
    fn folder_choices(
        self: &Rc<Self>,
        own: &str,
        current: Option<&str>,
        copying: Option<bool>,
        run: impl Fn(Destination) + 'static,
    ) -> (gtk::Box, gtk::SearchEntry, Rc<dyn Fn()>) {
        let (own, current) = (own.to_string(), current.map(str::to_string));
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
        scroll.add_css_class("folder-scroll");
        // The accounts to pick a folder of, its own first.
        let mut accounts: Vec<String> = self
            .accounts
            .borrow()
            .iter()
            .filter(|account| !super::is_feeds(account))
            .map(|account| str_of(account, "id"))
            .collect();
        accounts.sort_by_key(|id| *id != own);
        let ids: Vec<&str> = accounts.iter().map(String::as_str).collect();
        let account = gtk::DropDown::from_strings(&ids);
        account.set_factory(Some(&self.account_lines(None)));
        account.set_list_factory(Some(&self.account_lines(Some(&account))));
        account.set_visible(accounts.len() > 1);
        account.set_tooltip_text(Some(t("settings.account.account")));
        let copy = gtk::CheckButton::with_label(t("folders.keepHere"));
        copy.set_active(copying == Some(true));
        copy.set_visible(copying.is_none());
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.append(&account);
        content.append(&filter);
        content.append(&scroll);
        content.append(&copy);

        // Each row: how deep it is, its path, and the folder it stands for.
        type Row = (usize, String, Option<String>);
        let rows: Rc<RefCell<Vec<Row>>> = Rc::default();
        // The account the rows are of, and the latest asked for: an answer
        // for one picked before is dropped.
        let rows_of: Rc<RefCell<String>> = Rc::default();
        let asked = Rc::new(Cell::new(0u32));
        let (shown, needle) = (rows.clone(), filter.clone());
        list.set_filter_func(move |row| {
            let rows = shown.borrow();
            let keys: Vec<(usize, &str, bool)> = rows
                .iter()
                .map(|(depth, path, name)| (*depth, path.as_str(), name.is_some()))
                .collect();
            folders::filtered(&keys, &needle.text())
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

        let w = self.clone();
        let (filling, filled, searching) = (list.downgrade(), rows.clone(), filter.downgrade());
        let (choosing, listed) = (account.downgrade(), accounts);
        let filled_of = rows_of.clone();
        let fill = Rc::new(move || {
            let (w, own, current, filled) =
                (w.clone(), own.clone(), current.clone(), filled.clone());
            let (filling, searching) = (filling.clone(), searching.clone());
            let picked = choosing
                .upgrade()
                .and_then(|account| listed.get(account.selected() as usize).cloned())
                .unwrap_or_else(|| own.clone());
            let turn = asked.get().wrapping_add(1);
            asked.set(turn);
            // Another account's folders are no place to click meanwhile.
            if *filled_of.borrow() != picked {
                filled.borrow_mut().clear();
                if let Some(list) = filling.upgrade() {
                    list.remove_all();
                }
                filled_of.replace(picked.clone());
            }
            let asked = asked.clone();
            glib::spawn_future_local(async move {
                let params = json!({ "account": picked, "refresh": true });
                let answer = w.core.call("folders.list", params).await;
                if asked.get() != turn {
                    return;
                }
                let listed = match answer {
                    Ok(listed) => listed["folders"].as_array().cloned().unwrap_or_default(),
                    Err(err) => {
                        w.say(&plain(&err));
                        return;
                    }
                };
                let (Some(list), Some(filter)) = (filling.upgrade(), searching.upgrade()) else {
                    return;
                };
                filled.borrow_mut().clear();
                list.remove_all();
                for row in folders::tree(&listed) {
                    let name = row.folder.as_ref().map(|folder| str_of(folder, "name"));
                    // Where it is already is no place to move it to.
                    let name = name.filter(|name| {
                        let current = current.as_ref().filter(|_| picked == own);
                        current.is_none_or(|current| !same_folder(name, current))
                    });
                    let path = row.folder.as_ref().map(shown_name).unwrap_or_default();
                    let role = row
                        .folder
                        .as_ref()
                        .map(|folder| str_of(folder, "role"))
                        .unwrap_or_default();
                    let icon = FOLDERS
                        .iter()
                        .find(|known| known.role == role)
                        .map_or("folder-symbolic", |known| known.icon);
                    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                    line.set_margin_start(row.depth as i32 * 16);
                    line.append(&gtk::Image::from_icon_name(icon));
                    let title = label(
                        &row_name(&row, false),
                        if name.is_some() { &[] } else { &["dim-label"] },
                    );
                    title.set_max_width_chars(28);
                    line.append(&title);
                    list.append(
                        &gtk::ListBoxRow::builder()
                            .child(&line)
                            .activatable(name.is_some())
                            .selectable(false)
                            .tooltip_text(&path)
                            .build(),
                    );
                    filled.borrow_mut().push((row.depth, path, name));
                }
                filter.set_visible(filled.borrow().len() > FOLDER_FILTER_FROM);
                list.invalidate_filter();
            });
        });
        let filling = fill.clone();
        account.connect_selected_notify(move |_| filling());
        list.connect_row_activated(move |_, row| {
            let picked = rows
                .borrow()
                .get(row.index() as usize)
                .and_then(|(_, path, name)| Some((path.clone(), name.clone()?)));
            let Some((path, folder)) = picked else {
                return;
            };
            run(Destination {
                account: rows_of.borrow().clone(),
                folder,
                path,
                copy: copy.is_active(),
            });
        });
        (content, filter, fill)
    }

    /// The account whose own folders the switcher shows.
    fn folder_account(&self) -> Option<String> {
        match &*self.mailbox.borrow() {
            Mailbox::Account { id, .. } => Some(id.clone()),
            _ => None,
        }
    }

    /// Make a folder in the account shown.
    pub fn new_folder(self: &Rc<Self>) {
        let Some(account) = self.folder_account() else {
            return;
        };
        let listed = self.account_folders.borrow().clone();
        let listed = listed.map(|(_, listed)| listed).unwrap_or_default();
        self.make_folder(&account, &listed, |_, _| {});
    }

    /// Make a folder in `account`, which has those `listed`, and go on with
    /// its name on the server.
    pub fn make_folder(
        self: &Rc<Self>,
        account: &str,
        listed: &[Value],
        then: impl FnOnce(&Rc<Window>, &str) + 'static,
    ) {
        let delimiter = listed
            .iter()
            .map(|folder| str_of(folder, "delimiter"))
            .find(|delimiter| !delimiter.is_empty());
        let hint = delimiter
            .map(|d| tf("folders.subfolderHint", &[("delimiter", &d)]))
            .unwrap_or_default();
        let (w, account) = (self.clone(), account.to_string());
        glib::spawn_future_local(async move {
            let Some(name) = w
                .ask_name(
                    t("folders.newFolderOrLabel"),
                    &hint,
                    "",
                    t("settings.calendars.create"),
                )
                .await
            else {
                return;
            };
            let params = json!({ "account": account, "name": name });
            match w.core.call("folders.create", params).await {
                Ok(made) => {
                    let folder = str_of(&made["folders"][0], "name");
                    if !folder.is_empty() {
                        then(&w, &folder);
                    }
                    w.say(t("mobile.status.folderCreated"));
                }
                Err(err) => w.say(&because(t("mobile.status.createFolderFailed"), &err)),
            }
            w.folders_changed();
        });
    }

    /// Read the folders again wherever they show.
    fn folders_changed(self: &Rc<Self>) {
        self.clone().reload_folders();
        self.redraw_columns();
    }

    /// What can be done with one of the account's folders, beside it in the
    /// switcher.
    pub fn folder_menu(self: &Rc<Self>, folder: &Value, feeds: bool) -> gtk::MenuButton {
        let account = self.folder_account().unwrap_or_default();
        let role = str_of(folder, "role");
        let run = |run: OnFolder| -> Rc<dyn Fn()> {
            let (w, folder, account) = (Rc::downgrade(self), folder.clone(), account.clone());
            Rc::new(move || {
                let Some(w) = w.upgrade() else { return };
                // This closes the menu with it.
                w.folder_popover.popdown();
                run(&w, &account, &folder);
            })
        };
        let mut items: Vec<crate::ask::Choice> = vec![(
            "meron-mail-read-symbolic",
            t("threads.actions.markAllAsRead"),
            run(Rc::new(|w, account, folder| w.read_folder(account, folder))),
        )];
        // feature: mail.folder-notify
        // The inbox always tells of new mail; local folders get none.
        if role == "folder"
            && !feeds
            && account != "local"
            && self.core.offers("mail.folderSetNotify")
        {
            let on = folder["notify"] == true;
            items.push((
                if on {
                    "notifications-disabled-symbolic"
                } else {
                    "preferences-system-notifications-symbolic"
                },
                if on {
                    t("folders.notify.disable")
                } else {
                    t("folders.notify.enable")
                },
                run(Rc::new(move |w, account, folder| {
                    w.notify_of_folder(account, folder, !on)
                })),
            ));
        }
        if matches!(role.as_str(), "trash" | "junk") {
            items.push((
                "edit-clear-all-symbolic",
                t("threads.emptyFolder.confirmButton"),
                run(Rc::new(|w, account, folder| {
                    w.empty_folder(account, folder)
                })),
            ));
        }
        if !feeds && self.core.offers("messages.exportUids") {
            items.push((
                "document-save-symbolic",
                t("folders.exportEml"),
                run(Rc::new(|w, account, folder| {
                    let name = match folder["role"].as_str() {
                        Some("inbox") => t("folders.roles.inbox").to_string(),
                        _ => shown_name(folder),
                    };
                    w.export_folder(account, &str_of(folder, "name"), &name)
                })),
            ));
        }
        // The server's special folders stay.
        if role == "folder" {
            items.push((
                "document-edit-symbolic",
                t("folders.rename.confirmButton"),
                run(Rc::new(|w, account, folder| {
                    w.rename_folder(account, folder)
                })),
            ));
            items.push((
                "user-trash-symbolic",
                t("buttons.delete"),
                run(Rc::new(|w, account, folder| {
                    let listed = w.account_folders.borrow().clone();
                    let listed = listed.map(|(_, listed)| listed).unwrap_or_default();
                    w.delete_folder(account, &listed, folder)
                })),
            ));
        }
        crate::ask::menu("view-more-symbolic", t("common.more"), items)
    }

    pub fn rename_folder(self: &Rc<Self>, account: &str, folder: &Value) {
        let account = account.to_string();
        let (w, old, wire) = (self.clone(), shown_name(folder), str_of(folder, "name"));
        glib::spawn_future_local(async move {
            let title = tf("folders.rename.title", &[("folder", &old)]);
            let Some(name) = w
                .ask_name(&title, "", &old, t("folders.rename.confirmButton"))
                .await
            else {
                return;
            };
            if name == old {
                return;
            }
            let params = json!({ "account": account, "folder": wire, "name": name });
            match w.core.call("folders.rename", params).await {
                Ok(result) => {
                    w.follow_renames(&account, &result["renamed"]);
                    let shown = match &*w.folder.borrow() {
                        Shown::Own { name, .. } => Some(name.clone()),
                        _ => None,
                    };
                    // The folder on screen stays there under its new name.
                    let moved = shown
                        .filter(|_| w.folder_account().as_ref() == Some(&account))
                        .and_then(|name| renamed_to(&result, &name));
                    if let Some(name) = moved {
                        let leaf = leaf_of(&result, &name);
                        w.folder.replace(Shown::Own { name, leaf });
                        w.clone().load_threads(Load::Show);
                    }
                    w.say(&tf("folders.rename.done", &[("folder", &name)]));
                }
                Err(err) => w.say(&because(
                    &tf("folders.rename.failed", &[("folder", &old)]),
                    &err,
                )),
            }
            w.folders_changed();
        });
    }

    /// Delete a folder of `account`, which has those `listed`.
    pub fn delete_folder(self: &Rc<Self>, account: &str, listed: &[Value], folder: &Value) {
        let (account, under) = (account.to_string(), nested(listed, folder));
        let (w, shown, wire) = (self.clone(), shown_name(folder), str_of(folder, "name"));
        let feeds = crate::mcp::is_feeds(&account);
        glib::spawn_future_local(async move {
            let body = if feeds {
                tf("folders.delete.feedsConfirmMessage", &[("folder", &shown)])
            } else if account == "local" && under == 0 {
                tf("folders.delete.confirmLocal", &[("folder", &shown)])
            } else if account == "local" {
                tf("folders.delete.confirmLocalNested", &[("folder", &shown)])
            } else if under == 0 {
                tf("folders.delete.confirmMessage", &[("folder", &shown)])
            } else {
                tf(
                    "folders.delete.confirmMessageNested",
                    &[("folder", &shown), ("count", &under)],
                )
            };
            let ask = adw::AlertDialog::new(
                Some(&tf("folders.delete.confirmTitle", &[("folder", &shown)])),
                Some(&body),
            );
            ask.add_responses(&[
                ("cancel", t("buttons.cancel")),
                ("delete", t("buttons.delete")),
            ]);
            ask.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            ask.set_close_response("cancel");
            if ask.choose_future(Some(&w.window)).await != "delete" {
                return;
            }
            let params = json!({ "account": account, "folder": wire });
            match w.core.call("folders.delete", params).await {
                Ok(result) => {
                    w.follow_removals(&account, &result["removed"]);
                    let gone = |name: &str| {
                        result["removed"]
                            .as_array()
                            .is_some_and(|all| all.iter().any(|one| one.as_str() == Some(name)))
                    };
                    let on_screen = w.folder_account().as_ref() == Some(&account)
                        && matches!(&*w.folder.borrow(), Shown::Own { name, .. } if gone(name));
                    if on_screen {
                        w.folder.replace(Shown::Role(&FOLDERS[0]));
                        w.clone().load_threads(Load::Show);
                    }
                    // Some of its folders may have stayed.
                    match result["warning"].as_str() {
                        Some(warning) => w.say(warning),
                        None => w.say(&tf("folders.delete.done", &[("folder", &shown)])),
                    }
                }
                Err(err) => w.say(&because(
                    &tf("folders.delete.failed", &[("folder", &shown)]),
                    &err,
                )),
            }
            w.folders_changed();
        });
    }

    /// Ask for a name, starting from `old`. None when canceled.
    async fn ask_name(&self, title: &str, hint: &str, old: &str, action: &str) -> Option<String> {
        let entry = gtk::Entry::builder()
            .text(old)
            .placeholder_text(t("folders.namePlaceholder"))
            .activates_default(true)
            .build();
        let ask = adw::AlertDialog::new(Some(title), (!hint.is_empty()).then_some(hint));
        ask.set_extra_child(Some(&entry));
        ask.add_responses(&[("cancel", t("buttons.cancel")), ("done", action)]);
        ask.set_response_appearance("done", adw::ResponseAppearance::Suggested);
        ask.set_default_response(Some("done"));
        ask.set_close_response("cancel");
        ask.set_response_enabled("done", !old.is_empty());
        let asking = ask.downgrade();
        entry.connect_changed(move |entry| {
            if let Some(ask) = asking.upgrade() {
                ask.set_response_enabled("done", !entry.text().trim().is_empty());
            }
        });
        ask.set_focus(Some(&entry));
        let done = ask.choose_future(Some(&self.window)).await == "done";
        let name = entry.text().trim().to_string();
        (done && !name.is_empty()).then_some(name)
    }
}

/// The last step of the path of the folder named `name` on the server.
fn leaf_of(result: &Value, name: &str) -> String {
    let listed = result["folders"].as_array().cloned().unwrap_or_default();
    folders::tree(&listed)
        .into_iter()
        .find(|row| {
            row.folder
                .as_ref()
                .is_some_and(|folder| str_of(folder, "name") == name)
        })
        .map_or_else(|| name.to_string(), |row| row.leaf)
}

/// The Inbox is the one folder whose name ignores case.
/// What a row of an account's folders is called. The inbox goes by its name
/// in the app's language; that of a feed account is all its feeds.
pub fn row_name(row: &folders::TreeRow, feeds: bool) -> String {
    let inbox = row
        .folder
        .as_ref()
        .is_some_and(|folder| folder["role"] == "inbox");
    match (inbox, feeds) {
        (false, _) => row.leaf.clone(),
        (true, false) => t("folders.roles.inbox").to_string(),
        (true, true) => t("feeds.allFeeds").to_string(),
    }
}

pub fn same_folder(one: &str, other: &str) -> bool {
    one == other || (one.eq_ignore_ascii_case("inbox") && other.eq_ignore_ascii_case("inbox"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_folders_that_go_along() {
        let folder = |name: &str| json!({ "name": name, "delimiter": "/" });
        let listed = [
            folder("Work"),
            folder("Work/A"),
            folder("Work/A/B"),
            folder("Workshop"),
        ];
        assert_eq!(nested(&listed, &listed[0]), 2);
        assert_eq!(nested(&listed, &listed[3]), 0);
        // Without a delimiter, a "/" is part of the name.
        assert_eq!(nested(&listed, &json!({ "name": "Work" })), 0);
    }

    #[test]
    fn a_folder_around_a_special_one_stays() {
        let folder =
            |name: &str, role: &str| json!({ "name": name, "delimiter": "/", "role": role });
        let listed = [
            folder("Work", "folder"),
            folder("Work/Sent", "sent"),
            folder("Home", "folder"),
            folder("Home/A", "folder"),
        ];
        assert!(holds_special(&listed, &listed[0]));
        assert!(!holds_special(&listed, &listed[2]));
    }

    #[test]
    fn follows_a_renamed_folder() {
        let result = json!({
            "renamed": [["Work", "Jobs"], ["Work/A", "Jobs/A"]],
            "folders": [{ "name": "Jobs", "delimiter": "/" }, { "name": "Jobs/A", "delimiter": "/" }],
        });
        let moved = renamed_to(&result, "Work/A").unwrap();
        assert_eq!(moved, "Jobs/A");
        assert_eq!(leaf_of(&result, &moved), "A");
        assert_eq!(renamed_to(&result, "Other"), None);
    }

    #[test]
    fn only_the_inbox_ignores_case() {
        assert!(same_folder("INBOX", "Inbox"));
        assert!(!same_folder("Work", "work"));
    }
}
