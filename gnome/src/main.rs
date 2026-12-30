//! Meron as a native GNOME app: GTK 4 and libadwaita,
//! driving the same meron-core the desktop app uses.
//!
//! Laid out like Meron: a strip of mailbox icons, the threads, and the reading
//! pane with tabs (the current conversation, others opened on their own, and
//! messages being written). Dressed the way Meron makes mail feel easy: a big
//! search bar, a Compose button you can't miss, lively rows with colorful
//! avatars, and the conversation as cards you read in place. Every widget is a
//! stock GTK or libadwaita one; a little CSS only adjusts spacing and tints.

mod account_look;
mod account_settings;
mod accounts;
mod addressed;
mod app_settings;
mod arrival;
mod ask;
mod assistants;
mod at_start;
mod attachments;
mod avatar;
mod backup;
mod board;
mod boards;
mod browser_sign_in;
mod calendar_accounts;
mod calendars;
mod chat_bubble;
mod chat_compose;
mod chat_dialogs;
mod chat_files;
mod chat_list;
mod chat_media;
mod chat_pane;
mod chat_search;
mod chat_sources;
mod chat_text;
mod chats;
mod chips;
mod column_fold;
mod compose;
mod connection;
mod contact_accounts;
mod contacts;
mod core;
mod dav;
mod details;
mod drafts;
mod events;
mod export;
mod feeds;
mod files;
mod fill;
mod floating;
mod fold;
mod folder_actions;
mod folder_lists;
mod folders;
mod forms;
mod frame;
mod gallery;
mod here;
mod hotkeys;
mod i18n;
mod invites;
mod keyring;
mod keys;
mod launcher;
mod local_folders;
mod lock;
mod logs;
mod mail_actions;
mod mailto;
mod marks;
mod mcp;
mod mcp_uploads;
mod menus;
mod meronpan;
mod message_window;
mod month;
mod more;
mod outbox;
mod palette;
mod panels;
mod people;
mod person_pane;
mod pictures;
mod place;
mod prefs;
mod rail_drag;
mod rail_menus;
mod rail_order;
mod reactions;
mod readable;
mod reader;
mod recipients;
mod reconnect;
mod recorder;
mod recovery;
mod refresh;
mod region;
mod reminders;
mod remote;
mod repeat;
mod reschedule;
mod rich;
mod rules;
mod seals;
mod search;
mod server;
mod server_calls;
mod server_profiles;
mod server_settings;
mod settings;
mod shortcuts;
mod side;
mod sideways;
mod sign_in;
mod signature;
mod stack;
mod startup;
mod style;
mod switch_folder;
mod sync;
mod sync_setup;
mod tabs;
mod task_button;
mod task_editor;
mod task_lists;
mod task_notice;
mod thread_search;
mod translation;
mod tray;
mod triage;
mod trouble;
mod unsent;
mod update_install;
mod updates;
mod views;
mod wake;
mod web_columns;
mod web_fullscreen;
mod web_page;
mod web_profiles;
mod web_settings;
mod week;
mod whats_new;
mod when;
mod window_state;

use adw::prelude::*;
use arrival::Alert;
use core::{Core, Profile};
use gtk::{gio, glib};
use i18n::{Msg, because, date, msg, t, tf, with_keys};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webkit::prelude::*;
use window_state::WindowState;

/// Development builds get an ID and a profile of their own, as in the desktop
/// app, so they run next to the installed app without touching real mail.
const APP_ID: &str = if cfg!(debug_assertions) {
    "jp.nonbili.meron.gnome.Devel"
} else {
    "jp.nonbili.meron.gnome"
};
const PROFILE: &str = if cfg!(debug_assertions) {
    "meron-dev"
} else {
    "meron"
};
/// The app's name where people see it: in notifications, and to the other
/// Meron apps waiting for the accounts.
pub const APP_NAME: &str = "Meron GNOME";
/// Meron's app icon, bundled, and installed into the icon theme with the app:
/// under the app's ID, the only names Flatpak lets the shell see.
const ICON_NAME: &str = "jp.nonbili.meron.gnome";

/// The widest a feed's cards get, for comfortable reading.
const READABLE_WIDTH: i32 = 820;
/// The search field's width at most, centered in the header bar: 36rem, as in
/// Meron.
const SEARCH_WIDTH: i32 = 576;

fn main() -> glib::ExitCode {
    gio::resources_register_include!("meron.gresource").expect("bundled resources register");
    gio::resources_register_include!("wallpapers.gresource").expect("bundled resources register");
    // GNOME Shell takes GTK's own notifications only from apps it finds a
    // desktop entry for; run from a build, there is none, so go through the
    // freedesktop service, which needs no entry.
    if std::env::var_os("GNOTIFICATION_BACKEND").is_none() && !has_desktop_entry() {
        // SAFETY: still single-threaded; nothing else reads the environment yet.
        unsafe { std::env::set_var("GNOTIFICATION_BACKEND", "freedesktop") };
    }
    glib::set_application_name(APP_NAME);
    let profile = || Profile::named(&std::env::var("MERON_PROFILE").unwrap_or(PROFILE.into()));
    i18n::start(&profile().language);
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.connect_startup(|_| {
        i18n::lay_out();
        style::load();
        launcher::install();
    });
    // The app's one window, and what it was asked to open before it could.
    let main: Rc<RefCell<std::rc::Weak<Window>>> = Rc::default();
    let start = {
        let main = main.clone();
        move |app: &adw::Application| -> Option<Rc<Window>> {
            // Started again: the open window comes forward instead of a
            // second one.
            if let Some(w) = main.borrow().upgrade() {
                w.window.present();
                return Some(w);
            }
            // What a start that failed left.
            app.windows().iter().for_each(|window| window.close());
            let bin = core::binary();
            match Core::start(&bin, profile()) {
                Ok(core) => {
                    let w = Window::build(app, core);
                    main.replace(Rc::downgrade(&w));
                    Some(w)
                }
                Err(err) => {
                    eprintln!("meron-gnome: cannot start {}: {err}", bin.display());
                    startup::cannot_start(app, &bin, &err);
                    None
                }
            }
        }
    };
    let reminded = gio::SimpleAction::new("show-reminder", Some(glib::VariantTy::STRING));
    let (showing, weak) = (start.clone(), app.downgrade());
    reminded.connect_activate(move |_, kind| {
        let kind = kind.and_then(|kind| kind.get::<String>());
        if let (Some(app), Some(kind)) = (weak.upgrade(), kind)
            && let Some(w) = showing(&app)
        {
            w.show_reminder(&kind);
        }
    });
    app.add_action(&reminded);
    let mail = gio::SimpleAction::new(arrival::SHOW_MAIL, Some(glib::VariantTy::STRING));
    let (showing, weak) = (start.clone(), app.downgrade());
    mail.connect_activate(move |_, target| {
        let target = target.and_then(|target| target.get::<String>());
        if let (Some(app), Some(target)) = (weak.upgrade(), target)
            && let Some(w) = showing(&app)
        {
            w.show_notified_mail(&target);
        }
    });
    app.add_action(&mail);
    let chat = gio::SimpleAction::new(chats::SHOW_CHAT, Some(glib::VariantTy::STRING));
    let (showing, weak) = (start.clone(), app.downgrade());
    chat.connect_activate(move |_, target| {
        let target = target.and_then(|target| target.get::<String>());
        if let (Some(app), Some(target)) = (weak.upgrade(), target)
            && let Some(w) = showing(&app)
        {
            w.show_notified_chat(&target);
        }
    });
    app.add_action(&chat);
    let page = gio::SimpleAction::new(web_page::SHOW_WEB_COLUMN, Some(glib::VariantTy::STRING));
    let (showing, weak) = (start.clone(), app.downgrade());
    page.connect_activate(move |_, target| {
        let target = target.and_then(|target| target.get::<String>());
        if let (Some(app), Some(target)) = (weak.upgrade(), target)
            && let Some(w) = showing(&app)
        {
            w.show_notified_page(&target);
        }
    });
    app.add_action(&page);
    let opening = start.clone();
    app.connect_activate(move |app| {
        start(app);
    });
    // An .eml file, or a mailto: address, given to the app.
    app.connect_open(move |app, files, _| {
        let Some(w) = opening(app) else { return };
        for file in files {
            w.open_given(file);
        }
    });
    app.run()
}

/// A line of the folder switcher: how deep it is, its name, icon and unread
/// count, what it shows (none for a heading), and its path.
type FolderLine = (usize, String, &'static str, u64, Option<Shown>, String);

/// Which threads the middle pane shows.
#[derive(Clone, PartialEq)]
enum Mailbox {
    Unified,
    /// A smart folder, by its id.
    View {
        id: String,
        name: String,
    },
    /// `feeds` for an RSS account, which has no folders.
    Account {
        id: String,
        name: String,
        feeds: bool,
    },
}

struct Window {
    core: Rc<Core>,
    recovery: recovery::Recovery,
    /// The windows open beside this one.
    beside: message_window::Beside,
    outbox: outbox::Outbox,
    /// "All Folders" among the search's options.
    search_everywhere: gtk::ToggleButton,
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    accounts: RefCell<Vec<Value>>,
    threads: RefCell<Vec<Value>>,
    /// The signature accounts follow unless they have their own, as HTML.
    app_signature: RefCell<String>,
    /// Told as the accounts are read again, while Preferences shows them.
    accounts_changed: RefCell<Option<Rc<dyn Fn()>>>,
    /// Open Settings dialog, if any (for reusing it and routing toasts).
    settings_dialog: RefCell<Option<settings::WeakSettingsDialog>>,
    /// The page Settings was closed on, which it opens on again.
    settings_page: RefCell<String>,
    /// The same for the list of servers.
    servers_changed: RefCell<Option<Rc<dyn Fn()>>>,
    /// Shows the calendar accounts anew, while Preferences is open.
    calendar_accounts_changed: RefCell<Option<Rc<dyn Fn()>>>,
    contact_accounts_changed: RefCell<Option<Rc<dyn Fn()>>>,
    pictures: pictures::Pictures,
    key_watches: keys::Watches,
    /// The conversations open, to draw anew as how they are laid out changes.
    layout_watches: keys::Watches,
    /// The conversations' Tasks buttons, to look again as tasks change.
    task_watches: keys::Watches,
    filing: Rc<task_button::Filing>,
    mail_watches: refresh::Watches,
    syncing: sync::Syncing,
    here: here::Here,
    place: place::Place,
    prefs: prefs::Prefs,
    picks: triage::Picks,
    trouble: trouble::Trouble,
    looks: fill::Looks,
    folder_lists: folder_lists::FolderLists,
    wake: wake::Wake,
    told: arrival::Told,
    reactions: reactions::Reactions,
    /// Holds the views; menus of the lists in them open over it.
    under_views: gtk::Box,
    /// The messages whose remote content is shown, until the app is closed.
    revealed: RefCell<std::collections::HashSet<String>>,
    /// The app's proxy, once read, and what mail loads through, by account.
    mail_proxy: RefCell<Option<Value>>,
    /// Whether passwords are kept in a file with its key beside it, for want
    /// of a system keyring.
    key_file: Cell<bool>,
    mail_sessions: RefCell<std::collections::BTreeMap<String, webkit::NetworkSession>>,
    assistants: mcp::Assistants,
    meronpan: meronpan::Meronpan,
    translations: translation::Translations,
    updates: updates::Updates,
    tray: tray::Tray,
    /// Quitting for good, not only closing the window.
    quitting: Cell<bool>,
    /// The core can't work (see startup.rs), so there is nothing to go on with.
    blocked: Cell<bool>,
    /// New mail is encrypted once everyone it goes to has a key.
    locks_when_possible: Cell<bool>,
    /// What is being written, in the editor and in quick replies.
    writings: RefCell<Vec<drafts::Writing>>,
    /// The drafts shown in open conversations, by Message-ID.
    draft_bubbles: RefCell<Vec<(String, glib::WeakRef<gtk::Box>)>>,
    /// The window waits for drafts to be saved before it closes.
    saving: Cell<bool>,
    /// How many messages are on their way out of an editor.
    sends: Cell<u32>,
    /// How many of those didn't go out after all, and are still open.
    sends_kept: Cell<u32>,
    /// They are saved, or the user let them go: the window may close.
    leaving: Cell<bool>,
    /// Whether it goes once what is being moved has left its folder.
    moving_out: Cell<bool>,
    /// How many times a setting was changed (see `set_pref`).
    pref_writes: Cell<u64>,
    mailbox: RefCell<Mailbox>,
    open_thread_id: RefCell<Option<String>>,
    /// Counts the times Esc closed the pane: a conversation still loading
    /// from before stays closed.
    pane_closes: Cell<u64>,
    /// Counts the steps through a list with the arrow keys.
    row_steps: Cell<u64>,
    /// While one of them is held.
    row_stepping: Cell<bool>,

    mailboxes: gtk::ListBox,
    mailbox_title: gtk::Label,
    /// Subscribes to one more feed, in a feed account.
    add_feed: gtk::Button,
    /// Which conversations the list shows, and whether only those with
    /// files; its button shows that something is left out.
    list_filter: Cell<board::Filter>,
    list_attachments: Cell<bool>,
    filter_button: gtk::MenuButton,
    /// Whether a folder is being exported.
    exporting: Cell<bool>,
    /// What of the mailbox is shown, and the switcher's rows: a folder or,
    /// for a path step no folder stands at, a heading.
    folder: RefCell<Shown>,
    folder_list: gtk::ListBox,
    folder_filter: gtk::SearchEntry,
    folder_popover: gtk::Popover,
    /// Only for an account with folders of its own.
    new_folder: gtk::Button,
    /// What can be done with the smart folder shown.
    view_tools: gtk::Box,
    folder_rows: Rc<RefCell<Vec<FolderRow>>>,
    /// The account whose own folders the switcher lists, and them as the
    /// core last gave them: unchanged, the rows aren't drawn again.
    account_folders: RefCell<Option<(String, Vec<Value>)>>,
    /// When they were asked for, as the board's `marks` have the time.
    folders_at: Cell<u64>,
    search: gtk::SearchEntry,
    thread_stack: gtk::Stack,
    thread_list: gtk::ListBox,
    /// What reads the list on at its end, and the mail in it so far, without
    /// the chats shown among it.
    pager: Rc<more::Pager>,
    listed: RefCell<Vec<Value>>,
    /// `listed` without what is being marked.
    stored: RefCell<marks::Stored>,
    thread_empty: adw::StatusPage,
    inner: adw::NavigationSplitView,
    tabs: adw::TabView,
    /// The tab following the selection in a list, while there is one (see
    /// tabs.rs). Its title is in italics (see mark_preview_tab).
    preview: tabs::Preview<adw::TabPage>,
    tab_bar: adw::TabBar,
    /// The tabs, or a placeholder in the mail view when none is open.
    reader_stack: gtk::Stack,
    views: gtk::Stack,
    reader_view: adw::ToolbarView,
    reader_page: adw::NavigationPage,

    /// The mail search with its options, and whether it looks in every
    /// folder rather than the one shown.
    mail_search: search::SearchField,
    search_all: Cell<bool>,
    board: board::Board,
    chats: chats::Chats,
    people: people::People,
    /// The side panel on the right, and what it shows ("" when closed).
    side: adw::OverlaySplitView,
    panels: panels::Panels,
    panel_action: gio::SimpleAction,
    /// The unread mail the strip shows, by account.
    unreads: RefCell<Value>,
    /// When it was asked for, as the board's `marks` have the time.
    unreads_at: Cell<u64>,
    /// The view the full calendar took the place of.
    before_calendar: RefCell<String>,
    calendar_button: gtk::ToggleButton,
    /// Thread list loads started, and the latest one shown: a load that
    /// comes back after a later one was shown has older mail.
    loads_started: Cell<u64>,
    load_shown: Cell<u64>,
    /// The latest load that asked the servers, and the account and folder
    /// whose first sync the list's spinner waits on.
    fetch_started: Cell<u64>,
    /// The user said to quit without what is typed in forms and notes. Until
    /// that is done, or something else keeps the app open (see `stay`).
    may_lose_typed: Cell<bool>,
    awaiting_sync: RefCell<Option<(String, String)>>,
    /// A redraw for changes in the store is waiting to run.
    redraw_queued: Cell<bool>,
    /// Badge counts asked for, and the latest shown: the list and
    /// `load_badges` both count, and an older count mustn't win.
    badges_started: Cell<u64>,
    badges_shown: Cell<u64>,
}

/// Rows of the icon strip before the account avatars.
const RAIL_MAIL: i32 = 0;

/// More folders than this, and the switcher offers a filter.
const FOLDER_FILTER_FROM: usize = 8;

/// A folder every account can have, found by its role in each account (feeds
/// only have an inbox).
#[derive(PartialEq)]
struct Folder {
    role: &'static str,
    label: Msg,
    icon: &'static str,
}

const FOLDERS: [Folder; 6] = [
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

/// What the folder is called for every account at once.
fn unified_title(folder: &Folder) -> &'static str {
    t(match folder.role {
        "sent" => "kanban.columns.unifiedSent",
        "drafts" => "kanban.columns.unifiedDrafts",
        "archive" => "kanban.columns.unifiedArchive",
        "junk" => "kanban.columns.unifiedJunk",
        "trash" => "kanban.columns.unifiedTrash",
        _ => "kanban.columns.unifiedInbox",
    })
}

/// What the middle pane shows of the mailbox: a folder every account has,
/// by role, or one of the selected account's own.
#[derive(Clone, PartialEq)]
enum Shown {
    Role(&'static Folder),
    /// Starred conversations and posts, from every folder.
    Starred,
    Own {
        name: String,
        leaf: String,
    },
}

impl Shown {
    fn label(&self) -> &str {
        match self {
            Shown::Role(folder) => folder.label.t(),
            Shown::Starred => t("filters.starred"),
            Shown::Own { leaf, .. } => leaf,
        }
    }

    fn icon(&self) -> &'static str {
        match self {
            Shown::Role(folder) => folder.icon,
            Shown::Starred => "starred-symbolic",
            Shown::Own { .. } => "folder-symbolic",
        }
    }

    fn is_inbox(&self) -> bool {
        *self == Shown::Role(&FOLDERS[0])
    }
}

/// A row of the folder switcher: what picking it shows (nothing for a
/// heading), and the text the filter matches.
struct FolderRow {
    shown: Option<Shown>,
    path: String,
    depth: usize,
    /// Left by the filter (see folders::filtered).
    visible: bool,
}

/// Apply the switcher's filter to its rows.
fn filter_folders(rows: &RefCell<Vec<FolderRow>>, needle: &str) {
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

/// Where an opened conversation goes: the "Current" tab, or a tab of its own.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Current,
    NewTab,
}

impl Window {
    fn build(app: &adw::Application, core: Rc<Core>) -> Rc<Window> {
        // Left: a slim strip of icons, as in Meron. Compose on top, then one
        // icon per mailbox (names in tooltips), the calendar at the bottom.
        let compose = gtk::Button::from_icon_name("document-edit-symbolic");
        compose.set_tooltip_text(Some(&with_keys("notify.newMessage", "Ctrl+N")));
        compose.set_action_name(Some("win.compose"));
        compose.set_halign(gtk::Align::Center);
        compose.set_css_classes(&["circular", "suggested-action", "compose"]);
        let mailboxes = gtk::ListBox::new();
        mailboxes.add_css_class("rail-list");
        frame::divide_groups(&mailboxes);
        // More of them than fit are scrolled to, with no scrollbar in the way.
        let mailbox_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::External)
            .vexpand(true)
            .child(&mailboxes)
            .css_classes(["rail-scroll"])
            .build();
        // Mail, the board and the full calendar are one choice: the strip's
        // calendar button stays pressed while the calendar is open.
        let calendar_icon = gtk::Image::from_icon_name("x-office-calendar-symbolic");
        calendar_icon.set_pixel_size(20);
        let calendar = gtk::ToggleButton::builder()
            .child(&frame::rail_item(&frame::tile(&calendar_icon)))
            .tooltip_text(t("calendar.title"))
            .css_classes(["rail-button"])
            .build();
        let outbox = outbox::Outbox::default();
        // The line over the buttons at the bottom goes with the last of them.
        let pinned = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pinned.append(&frame::rail_divider());
        pinned.append(&outbox.button);
        pinned.append(&calendar);
        let any_pinned = {
            let (pinned, outbox, calendar) =
                (pinned.clone(), outbox.button.clone(), calendar.clone());
            move || pinned.set_visible(outbox.get_visible() || calendar.get_visible())
        };
        let shown = any_pinned.clone();
        outbox.button.connect_visible_notify(move |_| shown());
        calendar.connect_visible_notify(move |_| any_pinned());
        let rail = gtk::Box::new(gtk::Orientation::Vertical, 0);
        rail.add_css_class("rail");
        // Not as wide as its tiles, which center their icons, would have it.
        rail.set_hexpand(false);
        rail.append(&compose);
        rail.append(&frame::rail_divider());
        rail.append(&mailbox_scroll);
        rail.append(&pinned);

        // Middle: the mailbox name on top of its threads.
        let mail_search = search::search_field(t("threads.searchMessages"));
        let search = mail_search.entry.clone();
        let thread_list = gtk::ListBox::new();
        thread_list.add_css_class("thread-list");
        thread_list.add_css_class("mailbox-list");
        let thread_empty = adw::StatusPage::builder()
            .icon_name("meron-inbox-symbolic")
            .title(t("empty.nothingHereYet"))
            .build();
        thread_empty.add_css_class("compact");
        let loading = adw::Spinner::new();
        loading.set_size_request(32, 32);
        loading.set_halign(gtk::Align::Center);
        loading.set_valign(gtk::Align::Center);
        let thread_stack = gtk::Stack::new();
        thread_stack.add_css_class("thread-pane");
        thread_stack.add_named(&loading, Some("loading"));
        let pager = more::Pager::new(scrolled(&thread_list));
        thread_stack.add_named(&pager.widget, Some("list"));
        thread_stack.add_named(&thread_empty, Some("empty"));
        // The heading doubles as the folder switcher, as in Meron: "Unified
        // inbox ▾" opens the folders, unified or of the selected account.
        let mailbox_title = label(t("kanban.columns.unifiedInbox"), &["heading"]);
        let folder_list = gtk::ListBox::new();
        folder_list.add_css_class("navigation-sidebar");
        folder_list.add_css_class("folder-list");
        // A long list of folders gets a filter, as in Meron.
        let folder_filter = gtk::SearchEntry::builder()
            .placeholder_text(t("folders.searchPlaceholder"))
            .visible(false)
            .build();
        folder_filter.add_css_class("folder-filter");
        let folder_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height(420)
            .child(&folder_list)
            .build();
        let folder_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        folder_box.append(&folder_filter);
        folder_box.append(&folder_scroll);
        // An account's own folders can be added to.
        let new_folder = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("folder-new-symbolic")
                    .label(t("folders.newFolderOrLabel"))
                    .halign(gtk::Align::Start)
                    .build(),
            )
            .css_classes(["flat"])
            .visible(false)
            .build();
        folder_box.append(&new_folder);
        let view_tools = gtk::Box::new(gtk::Orientation::Vertical, 0);
        folder_box.append(&view_tools);
        let folder_popover = gtk::Popover::builder().child(&folder_box).build();
        let folder_rows: Rc<RefCell<Vec<FolderRow>>> = Rc::default();
        let rows = folder_rows.clone();
        folder_list.set_filter_func(move |row| {
            rows.borrow()
                .get(row.index() as usize)
                .is_some_and(|row| row.visible)
        });
        let rows = folder_rows.clone();
        let filtered = folder_list.clone();
        folder_filter.connect_search_changed(move |entry| {
            filter_folders(&rows, &entry.text());
            filtered.invalidate_filter();
        });
        let cleared = folder_filter.clone();
        folder_popover.connect_closed(move |_| cleared.set_text(""));
        let focused = folder_filter.clone();
        folder_popover.connect_show(move |_| {
            if focused.is_visible() {
                focused.grab_focus();
            }
        });
        let title_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        title_content.append(&mailbox_title);
        title_content.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let folder_button = gtk::MenuButton::builder()
            .child(&title_content)
            .popover(&folder_popover)
            .halign(gtk::Align::Start)
            .tooltip_text(t("kanban.actions.switchFolder"))
            .build();
        folder_button.add_css_class("flat");
        folder_button.add_css_class("mailbox-title");
        folder_button.set_hexpand(true);
        let add_feed = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(t("feeds.actions.addFeed"))
            .action_name("win.add-feed")
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .margin_end(6)
            .visible(false)
            .build();
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        heading.add_css_class("pane-head");
        heading.append(&folder_button);
        heading.append(&add_feed);
        let filter_button = list_filter_button();
        heading.append(&filter_button);
        let thread_column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        thread_column.add_css_class("thread-pane");
        thread_column.append(&heading);
        let trouble = trouble::Trouble::default();
        thread_column.append(&trouble.banner);
        thread_column.append(&thread_stack);
        let thread_page = adw::NavigationPage::builder()
            .title(t("folders.roles.inbox"))
            .child(&thread_column)
            .build();

        // Right: tabs, as in Meron. "Current" shows the conversation picked in
        // the list; other tabs hold conversations opened on their own, full
        // posts, and messages being written, so the app stays usable while
        // composing. Every tab holds something and can be closed; with none
        // open, the mail view shows a placeholder instead.
        let tabs = adw::TabView::new();
        // These go to the start or the end of what is being written.
        tabs.remove_shortcuts(
            adw::TabViewShortcuts::CONTROL_HOME
                | adw::TabViewShortcuts::CONTROL_END
                | adw::TabViewShortcuts::CONTROL_SHIFT_HOME
                | adw::TabViewShortcuts::CONTROL_SHIFT_END,
        );
        let reader_stack = gtk::Stack::new();
        reader_stack.add_named(&tabs, Some("tabs"));
        reader_stack.add_named(&placeholder(), Some("empty"));
        reader_stack.set_visible_child_name("empty");
        // As in other GNOME apps, the tabs fill their own row. Every open tab
        // shows, even a single one, so tabs never appear out of nowhere; with
        // none open, the row goes (see `follow_tabs`).
        let tab_bar = adw::TabBar::builder()
            .view(&tabs)
            .autohide(false)
            .visible(false)
            .build();
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.set_tooltip_text(Some(t("buttons.back")));
        let reader_view = adw::ToolbarView::new();
        reader_view.add_top_bar(&tab_bar);
        reader_view.set_content(Some(&reader_stack));
        let reader_page = adw::NavigationPage::builder()
            .title(t("chats.placeholder"))
            .child(&reader_view)
            .build();

        let inner = adw::NavigationSplitView::builder()
            .sidebar(&thread_page)
            .content(&reader_page)
            .min_sidebar_width(320.0)
            .max_sidebar_width(440.0)
            .sidebar_width_fraction(0.4)
            .build();
        // The back button only shows when the panes are folded into one and
        // the conversation is the one shown.
        let sync_back = {
            let back = back.clone();
            move |split: &adw::NavigationSplitView| {
                back.set_visible(split.is_collapsed() && split.shows_content())
            }
        };
        sync_back(&inner);
        let sync = sync_back.clone();
        inner.connect_collapsed_notify(move |split| sync(split));
        inner.connect_show_content_notify(move |split| sync_back(split));
        let folding = inner.clone();
        back.connect_clicked(move |_| folding.set_show_content(false));

        // The mail view, the kanban board and the full calendar share the
        // space beside the strip, under the one title bar.
        let board = board::Board::new();
        let chats = chats::Chats::new();
        let panels = panels::Panels::new(core.offers("carddav.createContact"));
        // At the top right, as in Meron: Contacts, the calendar and Tasks in
        // the side panel, and the main menu.
        let tools = tools();
        let title_bar = frame::TitleBar::new(
            &[
                ("mail", mail_search.root.upcast_ref(), Some(&back)),
                (
                    "board",
                    board.search_field.root.upcast_ref(),
                    Some(&board.back),
                ),
                (
                    "chats",
                    chats.view.search.upcast_ref(),
                    Some(&chats.view.back),
                ),
            ],
            &tools,
        );
        // Sized by the view on screen only, so a hidden board doesn't keep a
        // narrow window from fitting.
        let views = gtk::Stack::builder()
            .hexpand(true)
            .hhomogeneous(false)
            .build();
        views.add_named(&resizable(&inner, &thread_page), Some("mail"));
        views.add_named(&board.root, Some("board"));
        views.add_named(&chats.view.root, Some("chats"));
        views.add_named(&panels.full, Some("calendar"));

        // The bar for conversations picked together goes below the views.
        let picks = triage::Picks::default();
        let under_views = gtk::Box::new(gtk::Orientation::Vertical, 0);
        views.set_vexpand(true);
        under_views.append(&views);
        under_views.append(&picks.bar);

        // The side panel opens to the right of whatever is shown, as in Meron.
        let side = adw::OverlaySplitView::builder()
            .content(&under_views)
            .sidebar(&panels.stack)
            .sidebar_position(gtk::PackType::End)
            .show_sidebar(false)
            // Open or closed stays as the user left it when the window
            // narrows or widens.
            .pin_sidebar(true)
            .min_sidebar_width(panels::PANEL_WIDTH)
            .max_sidebar_width(panels::PANEL_WIDTH)
            .build();

        // All of it lies on the frame as one surface with round corners.
        let surface = adw::Bin::builder()
            .child(&side)
            .hexpand(true)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["surface"])
            .build();
        let panes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        panes.append(&rail);
        panes.append(&surface);
        frame::offer_menu(&title_bar.root, &panes);
        frame::offer_menu(&rail, &panes);
        let framed = adw::ToolbarView::new();
        framed.add_css_class("window-frame");
        framed.add_top_bar(&title_bar.root);
        framed.set_content(Some(&panes));
        let updates = updates::Updates::new(&framed);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&framed));

        let startup = startup::Startup::new(&toasts, core.clone());

        // Before the window is there, so it never shows in the other colors.
        let here = here::Here::load(core.profile.here());
        let prefs = prefs::Prefs::default();
        adw::StyleManager::default().set_color_scheme(here::color_scheme(&here.get(here::COLORS)));
        let state_path = core.profile.window_state.clone();
        let state = WindowState::load(&state_path);
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Meron")
            .default_width(state.width)
            .default_height(state.height)
            .maximized(state.maximised)
            .width_request(window_state::MIN_WIDTH)
            .height_request(window_state::MIN_HEIGHT)
            // What a web page fills the screen over.
            .content(&gtk::Overlay::builder().child(&startup.notices).build())
            .build();
        window_state::track(&window, state, state_path);
        // Below Meron's width for it, the side panel slides over the rest
        // instead of standing beside it.
        let medium = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            1100.0,
            adw::LengthUnit::Sp,
        ));
        medium.add_setter(&side, "collapsed", Some(&true.to_value()));
        medium.add_setter(&panels.full_side, "visible", Some(&false.to_value()));
        window.add_breakpoint(medium);
        // The full calendar's header has no room there for all its buttons.
        let mid = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            960.0,
            adw::LengthUnit::Sp,
        ));
        mid.add_setter(&side, "collapsed", Some(&true.to_value()));
        mid.add_setter(&panels.full_side, "visible", Some(&false.to_value()));
        // Narrow windows fold the two panes into one navigation stack, as
        // GNOME's own mail and chat apps do; the icon strip stays.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            700.0,
            adw::LengthUnit::Sp,
        ));
        // Where that leaves too little beside the strip, it goes behind a
        // button, and the panels' buttons into the menu (see main_menu).
        let slim = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            480.0,
            adw::LengthUnit::Sp,
        ));
        for narrow in [&narrow, &slim] {
            narrow.add_setter(&inner, "collapsed", Some(&true.to_value()));
            narrow.add_setter(&chats.view.split, "collapsed", Some(&true.to_value()));
            narrow.add_setter(&side, "collapsed", Some(&true.to_value()));
            narrow.add_setter(&panels.full_side, "visible", Some(&false.to_value()));
        }
        slim.add_setter(&title_bar.logo, "visible", Some(&false.to_value()));
        slim.add_setter(&title_bar.navigation, "visible", Some(&true.to_value()));
        if let Some(buttons) = tools.first_child() {
            slim.add_setter(&buttons, "visible", Some(&false.to_value()));
        }
        slim.add_setter(&surface, "margin-start", Some(&4.to_value()));
        let navigation = title_bar.navigation.clone();
        slim.connect_apply({
            let (rail, navigation) = (rail.clone(), navigation.clone());
            move |_| {
                navigation.set_active(false);
                rail.set_visible(false);
            }
        });
        slim.connect_unapply({
            let rail = rail.clone();
            move |_| rail.set_visible(true)
        });
        navigation.connect_toggled({
            let rail = rail.clone();
            move |button| rail.set_visible(button.is_active() || !button.get_visible())
        });
        // Something was chosen in it: that is what there is to see now.
        let chosen = navigation.clone();
        mailboxes.connect_row_activated(move |_, _| chosen.set_active(false));
        for button in [
            &compose,
            outbox.button.upcast_ref::<gtk::Button>(),
            calendar.upcast_ref(),
        ] {
            let chosen = navigation.clone();
            button.connect_clicked(move |_| chosen.set_active(false));
        }
        panels.follow_width([&mid, &narrow, &slim]);
        // Of those that fit, the last one added applies.
        window.add_breakpoint(mid);
        window.add_breakpoint(narrow);
        window.add_breakpoint(slim.clone());
        let slim = slim.downgrade();

        let panel_action = gio::SimpleAction::new_stateful(
            "panel",
            Some(glib::VariantTy::STRING),
            &"".to_variant(),
        );
        let this = Rc::new(Window {
            core,
            recovery: recovery::Recovery::default(),
            window: window.clone(),
            toasts,
            beside: Default::default(),
            outbox,
            prefs,
            revealed: RefCell::default(),
            mail_proxy: RefCell::default(),
            key_file: Cell::new(false),
            mail_sessions: RefCell::default(),
            picks,
            trouble,
            looks: fill::Looks::default(),
            folder_lists: folder_lists::FolderLists::default(),
            wake: wake::Wake::default(),
            told: arrival::Told::default(),
            reactions: reactions::Reactions::default(),
            under_views,
            search_everywhere: gtk::ToggleButton::with_label(t("search.scope.all")),
            accounts: RefCell::default(),
            threads: RefCell::default(),
            app_signature: RefCell::default(),
            accounts_changed: RefCell::default(),
            settings_dialog: RefCell::default(),
            settings_page: RefCell::default(),
            servers_changed: RefCell::default(),
            calendar_accounts_changed: RefCell::default(),
            contact_accounts_changed: RefCell::default(),
            pictures: pictures::Pictures::default(),
            key_watches: keys::Watches::default(),
            layout_watches: keys::Watches::default(),
            task_watches: keys::Watches::default(),
            filing: Rc::default(),
            mail_watches: refresh::Watches::default(),
            syncing: sync::Syncing::default(),
            here,
            place: place::Place::default(),
            assistants: mcp::Assistants::default(),
            meronpan: meronpan::Meronpan::new(),
            translations: translation::Translations::default(),
            updates,
            tray: tray::Tray::default(),
            quitting: Cell::new(false),
            blocked: Cell::new(false),
            locks_when_possible: Cell::new(true),
            writings: RefCell::default(),
            draft_bubbles: RefCell::default(),
            saving: Cell::default(),
            sends: Cell::default(),
            sends_kept: Cell::default(),
            leaving: Cell::default(),
            moving_out: Cell::default(),
            pref_writes: Cell::default(),
            mailbox: RefCell::new(Mailbox::Unified),
            open_thread_id: RefCell::default(),
            pane_closes: Cell::default(),
            row_steps: Cell::default(),
            row_stepping: Cell::default(),
            mailboxes,
            mailbox_title,
            add_feed,
            list_filter: Cell::new(board::Filter::All),
            list_attachments: Cell::new(false),
            filter_button,
            exporting: Cell::new(false),
            folder: RefCell::new(Shown::Role(&FOLDERS[0])),
            folder_list: folder_list.clone(),
            folder_filter,
            folder_popover: folder_popover.clone(),
            new_folder: new_folder.clone(),
            view_tools,
            folder_rows,
            account_folders: RefCell::default(),
            folders_at: Cell::new(0),
            search,
            thread_stack,
            thread_list,
            pager,
            listed: RefCell::default(),
            stored: RefCell::default(),
            thread_empty,
            inner,
            tabs,
            preview: tabs::Preview::default(),
            tab_bar,
            reader_stack,
            views,
            reader_view,
            reader_page,
            mail_search,
            search_all: Cell::new(false),
            board,
            chats,
            people: people::People::default(),
            side,
            panels,
            panel_action,
            before_calendar: RefCell::new("mail".into()),
            unreads: RefCell::new(Value::Null),
            unreads_at: Cell::new(0),
            calendar_button: calendar.clone(),
            loads_started: Cell::new(0),
            fetch_started: Cell::new(0),
            may_lose_typed: Cell::new(false),
            awaiting_sync: RefCell::default(),
            load_shown: Cell::new(0),
            redraw_queued: Cell::new(false),
            badges_started: Cell::new(0),
            badges_shown: Cell::new(0),
        });
        if let Some(slim) = slim.upgrade() {
            for single in [true, false] {
                let w = Rc::downgrade(&this);
                let follow = move |_: &adw::Breakpoint| {
                    if let Some(w) = w.upgrade() {
                        w.board.set_single(single);
                    }
                };
                if single {
                    slim.connect_apply(follow);
                } else {
                    slim.connect_unapply(follow);
                }
            }
        }
        let w = Rc::downgrade(&this);
        this.board.back.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.board.show_reader(false);
            }
        });
        this.chats.files.set_place(unsent::place(&this.core));
        this.chats.files.read(&this.core.profile.chat_files());
        let w = Rc::downgrade(&this);
        window.connect_close_request(move |_| match w.upgrade() {
            Some(w) if w.goes_on() => {
                w.go_to_background();
                glib::Propagation::Stop
            }
            Some(w) if !w.may_quit() => glib::Propagation::Stop,
            Some(w) if w.board.marks.any_leaving() => {
                w.leave();
                glib::Propagation::Stop
            }
            Some(w) => {
                w.end_beside();
                glib::Propagation::Proceed
            }
            _ => glib::Propagation::Proceed,
        });
        this.wire_board();
        this.wire_chats();
        this.wire_mail_search();
        this.wire_panels();
        this.wire_outbox();
        this.add_actions();
        this.wire_updates();
        this.wire_tray();
        this.wire_wake();
        let w = Rc::downgrade(&this);
        this.window.connect_is_active_notify(move |window| {
            if window.is_active()
                && let Some(w) = w.upgrade()
            {
                w.withdraw(w.told.take_all());
            }
        });

        let events = this.core.events.clone();
        let w = Rc::downgrade(&this);
        glib::spawn_future_local(async move {
            while let Ok((event, detail)) = events.recv().await {
                match event.as_str() {
                    "core.migrating" => startup.migrating(),
                    "core.inUse" | "core.newerSchema" | "core.fatal" | core::STOPPED => {
                        match event.as_str() {
                            "core.inUse" => startup.in_use(&detail),
                            "core.newerSchema" => startup.newer(&detail),
                            "core.fatal" => startup.fatal(&detail),
                            _ => {}
                        }
                        if let Some(w) = w.upgrade() {
                            w.blocked.set(true);
                            w.stop_assistants();
                            match event.as_str() {
                                "core.fatal" => w.recovery.gave_up(),
                                core::STOPPED => w.core_stopped(&startup),
                                _ => {}
                            }
                        }
                    }
                    // Another Meron app waits for the accounts, and was told
                    // there to have this one quit.
                    "app.quitRequested" => {
                        if let Some(w) = w.upgrade() {
                            w.quit();
                        }
                    }
                    "ready" => {
                        if let Some(w) = w.upgrade() {
                            // Signed out of the server meanwhile, which the
                            // page in front tells.
                            if w.server().is_some_and(server::Server::is_closed) {
                                continue;
                            }
                            startup.show_app();
                            w.blocked.set(false);
                            w.key_file.set(detail["localKeyring"] == true);
                            w.start_assistants();
                            w.load_chats();
                            if w.recovery.over() {
                                w.core_recovered();
                            }
                        }
                    }
                    "mail.newMessages" => {
                        if let Some(w) = w.upgrade() {
                            w.account_answered(&detail);
                            w.conversations_changed(&detail);
                            w.new_mail(&detail);
                        }
                    }
                    // Flags changed elsewhere (read on another device, a
                    // rule moved mail), messages an open conversation lacked,
                    // or the server's copy of a sent one: redraw from the store.
                    "mail.synced" | "mail.sentCopyCached" => {
                        if let Some(w) = w.upgrade() {
                            // Told after changes made here too, without these.
                            if !detail["synced"].is_null() || detail["folders"] == true {
                                w.account_answered(&detail);
                            }
                            w.conversations_changed(&detail);
                            if detail["folders"] == true {
                                w.folders_answered(&detail);
                            }
                            w.mail_changed();
                        }
                    }
                    "account.needsReconnect" => {
                        if let Some(w) = w.upgrade() {
                            w.account_signed_out(&detail);
                        }
                    }
                    "tasks.changed" => {
                        if let Some(w) = w.upgrade() {
                            w.tasks_changed();
                        }
                    }
                    "calendar.changed" => {
                        if let Some(w) = w.upgrade() {
                            w.calendar_changed();
                        }
                    }
                    "caldav.changed" | "googleTasks.changed" => {
                        if let Some(w) = w.upgrade() {
                            w.dav_changed();
                            w.calendar_changed();
                            w.tasks_changed();
                        }
                    }
                    "carddav.changed" => {
                        if let Some(w) = w.upgrade() {
                            w.dav_changed();
                            w.contacts_changed();
                        }
                    }
                    "sync.status" => {
                        if let Some(w) = w.upgrade() {
                            w.sync_status(&detail);
                        }
                    }
                    "sync.applied" => {
                        if let Some(w) = w.upgrade() {
                            w.sync_applied(detail);
                        }
                    }
                    "scheduled.changed" => {
                        if let Some(w) = w.upgrade() {
                            w.outbox_changed();
                        }
                    }
                    "scheduled.sent" => {
                        if let Some(w) = w.upgrade() {
                            w.scheduled_sent(&detail);
                        }
                    }
                    "chat.changed" => {
                        if let Some(w) = w.upgrade() {
                            w.chat_changed(&detail);
                        }
                    }
                    "chat.arrived" => {
                        if let Some(w) = w.upgrade() {
                            w.chat_arrived(&detail);
                        }
                    }
                    "chat.settled" => {
                        if let Some(w) = w.upgrade() {
                            w.chat_settled(&detail);
                        }
                    }
                    "chat.typing" => {
                        if let Some(w) = w.upgrade() {
                            w.chat_typing(&detail);
                        }
                    }
                    "chat.refused" => {
                        if let Some(w) = w.upgrade() {
                            w.chat_refused(&detail);
                        }
                    }
                    "mail.syncError" => {
                        if let Some(w) = w.upgrade() {
                            w.sync_failed(&detail);
                            w.account_in_trouble(&detail);
                            if detail["folder"].is_null() {
                                w.folders_answered(&detail);
                            }
                        }
                    }
                    server::CLOSED => {
                        if let Some(w) = w.upgrade() {
                            w.server_closed(&startup, &detail);
                        }
                    }
                    _ => {
                        if let Some(w) = w.upgrade() {
                            w.server_event(&event, &detail);
                        }
                    }
                }
            }
        });

        let w = this.clone();
        this.mailboxes.connect_row_activated(move |_, row| {
            let mailbox = match w.rail().into_iter().nth(row.index() as usize) {
                Some(views::Rail::Unified) => Mailbox::Unified,
                Some(views::Rail::View(view)) => Mailbox::View {
                    id: str_of(&view, "id"),
                    name: str_of(&view, "name"),
                },
                Some(views::Rail::Board(board)) => {
                    w.show_board_of(&str_of(&board, "id"));
                    return;
                }
                Some(views::Rail::Account(account)) => Mailbox::Account {
                    id: str_of(&account, "id"),
                    name: str_of(&account, "display_name"),
                    feeds: is_feeds(&account),
                },
                Some(views::Rail::Chats) => return w.show_chats_of(""),
                Some(views::Rail::Chat(account)) => {
                    return w.show_chats_of(&str_of(&account, "id"));
                }
                None => return,
            };
            w.show_mailbox(mailbox);
        });
        this.wire_rail_menus();
        this.wire_rail_drags();

        let w = this.clone();
        folder_list.connect_row_activated(move |_, row| {
            let picked = w
                .folder_rows
                .borrow()
                .get(row.index() as usize)
                .and_then(|row| row.shown.clone());
            let Some(picked) = picked else { return };
            *w.folder.borrow_mut() = picked;
            folder_popover.popdown();
            // A folder not opened before has yet to be fetched.
            w.clone().load_threads(Load::Show);
            w.clone().load_threads(Load::Fetch);
        });
        this.render_folders();
        let w = this.clone();
        new_folder.connect_clicked(move |_| {
            w.folder_popover.popdown();
            w.new_folder();
        });

        let w = this.clone();
        this.thread_list.connect_row_activated(move |_, row| {
            let thread = w.threads.borrow().get(row.index() as usize).cloned();
            if let Some(thread) = thread {
                w.clone().open_thread(thread, Target::Current);
            }
        });
        this.wire_picks();
        this.wire_triage(&this.thread_list);
        let w = Rc::downgrade(&this);
        this.pager.connect(move || {
            if let Some(w) = w.upgrade() {
                w.load_threads(Load::More);
            }
        });
        let w = this.clone();
        on_double_click(&this.thread_list, move |index| {
            let thread = w.threads.borrow().get(index).cloned();
            if let Some(thread) = thread {
                w.keep_thread(&str_of(&thread, "thread_id"));
            }
        });
        let w = this.clone();
        this.tabs
            .connect_page_reordered(move |_, _, _| w.mark_preview_tab());
        // Double-clicking the italic tab keeps it, as in VS Code and as a
        // double click in the list does. Elsewhere on the tab row a double
        // click still maximizes the window, as on any GNOME title bar.
        let w = this.clone();
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let bar = this.tab_bar.clone();
        click.connect_pressed(move |gesture, presses, x, y| {
            if presses != 2 {
                return;
            }
            let mut hit = bar.pick(x, y, gtk::PickFlags::DEFAULT);
            while let Some(widget) = hit {
                if widget.css_name() == "tab" {
                    if widget.has_css_class("preview") {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                        if w.prefs.tabs() {
                            w.keep_current();
                        }
                    }
                    return;
                }
                hit = widget.parent();
            }
        });
        this.tab_bar.add_controller(click);

        // Closing Current also lets go of the conversation picked in the list.
        let w = this.clone();
        this.tabs.connect_close_page(move |_, page| {
            // What is written there is saved first.
            if !w.may_close(page) {
                return glib::Propagation::Stop;
            }
            if w.preview.closed(page) {
                w.drop_pick();
                w.thread_list.unselect_all();
            }
            glib::Propagation::Proceed
        });
        // With the last tab closed, the pane has nothing to show: the mail
        // view shows its placeholder, and on the board the pane closes.
        let w = this.clone();
        this.tabs.connect_n_pages_notify(move |tabs| {
            let empty = tabs.n_pages() == 0;
            w.reader_stack
                .set_visible_child_name(if empty { "empty" } else { "tabs" });
            w.follow_tabs();
            if empty {
                w.inner.set_show_content(false);
                w.board.show_reader(false);
            }
        });

        let w = this.clone();
        this.search.connect_search_changed(move |entry| {
            // Searched for from the full calendar, which gives way to it.
            if w.on_calendar() && !entry.text().is_empty() {
                w.show_board(false);
            }
            w.clone().load_threads(Load::Show);
        });

        // Pressing the calendar again while it is open keeps it open, like
        // picking the mailbox already shown.
        let w = this.clone();
        calendar.connect_clicked(move |button| {
            if button.is_active() {
                w.open_full_calendar();
            } else {
                button.set_active(true);
            }
        });
        let w = this.clone();
        this.views.connect_visible_child_name_notify(move |_| {
            w.clear_picks();
            w.sync_rail();
            title_bar.follow(&w.views.visible_child_name().unwrap_or_default());
        });

        // Esc closes the conversation on the board, as in Meron: a kept one
        // in front, else the one in the preview tab, even behind a draft;
        // never a draft, nor one with a reply still to send. The pane goes
        // with the last tab. Not while typing, where Esc belongs to the field,
        // save in an empty quick reply.
        let esc_key = gtk::ShortcutController::new();
        let w = this.clone();
        esc_key.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Escape"),
            Some(gtk::CallbackAction::new(move |_, _| {
                let typing = gtk::prelude::GtkWindowExt::focus(&w.window).is_some_and(|focus| {
                    focus.is::<gtk::Editable>()
                        || web_page::is_page(&focus)
                        || (focus.is::<gtk::TextView>() && !reader::in_empty_reply(&focus))
                });
                if !w.on_board() || !w.board.shows_reader() || typing {
                    return glib::Propagation::Proceed;
                }
                let preview = w.preview.page();
                let page = w
                    .tabs
                    .selected_page()
                    .filter(|page| {
                        Some(page) != preview.as_ref()
                            && page.keyword().is_some_and(|thread| !thread.is_empty())
                    })
                    .or(preview);
                match page.filter(|page| !reader::has_unsent_reply(&page.child())) {
                    Some(page) => {
                        w.tabs.close_page(&page);
                        // The pane is gone: nothing still loading reopens it.
                        if w.tabs.n_pages() == 0 {
                            w.drop_pick();
                            w.pane_closes.set(w.pane_closes.get() + 1);
                        }
                        glib::Propagation::Stop
                    }
                    None => glib::Propagation::Proceed,
                }
            })),
        ));
        window.add_controller(esc_key);

        // Mail and the board are there from the first frame, mail chosen; the
        // accounts join once the core has listed them.
        this.render_mailboxes(&Value::Null);
        window.present();
        this.clone().load_accounts();
        if this.server().is_some() {
            // It says which are due.
            this.follow_server();
        } else {
            this.start_reminders();
        }
        this
    }

    /// Show a mailbox's list, in place of whatever the window shows.
    fn show_mailbox(self: &Rc<Self>, mailbox: Mailbox) {
        self.show_board(false);
        // One account's own folder means nothing in another: go back to
        // its Inbox. A folder every account has stays chosen.
        if *self.mailbox.borrow() != mailbox {
            let mut folder = self.folder.borrow_mut();
            if matches!(*folder, Shown::Own { .. }) {
                *folder = Shown::Role(&FOLDERS[0]);
            }
        }
        *self.mailbox.borrow_mut() = mailbox;
        self.account_folders.replace(None);
        self.render_folders();
        self.inner.set_show_content(false);
        // What is stored shows at once; new items follow from the servers.
        self.clone().load_threads(Load::Show);
        self.clone().load_threads(Load::Fetch);
        self.select_shown_mailbox();
    }

    fn load_accounts(self: Rc<Self>) {
        glib::spawn_future_local(async move {
            self.read_accounts().await;
            self.show_accounts();
        });
    }

    /// An account's sign-in was refused: the strip marks it. Said again at
    /// every try, so only news is read.
    fn account_signed_out(self: &Rc<Self>, detail: &Value) {
        let known = self.account(&str_of(detail, "account"));
        if known.is_none_or(|account| account["needs_reconnect"] == true) {
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            w.read_accounts().await;
            w.redraw_strip();
        });
    }

    /// Show the accounts just read, and their mail.
    fn show_accounts(self: Rc<Self>) {
        self.outbox_changed();
        self.render_mailboxes(&Value::Null);
        self.select_shown_mailbox();
        self.clone().load_badges();
        // An account it had columns of may be gone, or a board come.
        if self.on_board() {
            if self.board.boards.borrow().is_empty() {
                self.show_board(false);
            } else {
                self.open_board();
            }
        } else {
            self.board.stale.set(true);
        }
        // Show what is stored right away, then fetch what is new.
        self.clone().load_threads(Load::Show);
        self.load_threads(Load::Fetch);
    }

    /// Read the accounts and the signature they share, as the core has them.
    async fn read_accounts(self: &Rc<Self>) {
        match self.core.call("account.list", json!({})).await {
            Ok(result) => {
                let accounts = result["accounts"].as_array().cloned().unwrap_or_default();
                *self.accounts.borrow_mut() = accounts;
                self.mail_proxies_changed();
            }
            Err(err) => eprintln!("meron-gnome: account.list: {err}"),
        }
        let wanted = json!({ "keys": ["signature"] });
        if let Ok(prefs) = self.core.call("app.prefsGet", wanted).await {
            self.app_signature
                .replace(str_of(&prefs["prefs"], "signature"));
        }
        self.read_prefs().await;
        self.read_pictures_pref().await;
        self.read_lock_pref().await;
        self.read_boards().await;
        self.read_folder_lists();
        self.open_unsent().await;
        self.rename_shown();
        let changed = self.accounts_changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    /// Change one of the app's own settings. Whether it took.
    pub async fn set_pref(self: &Rc<Self>, key: &str, value: Value) -> bool {
        // Numbered, so the core drops one overtaken by a later change.
        let seq = self.pref_writes.get() + 1;
        self.pref_writes.set(seq);
        let params = json!({ "key": key, "value": value, "seq": seq });
        let result = self.core.call("app.prefsSet", params).await;
        if let Err(err) = &result {
            self.say_in_front(&because(t("accounts.toast.failedToUpdateSetting"), &err));
        }
        result.is_ok()
    }

    /// Choose in the strip what the window shows.
    fn select_shown_mailbox(&self) {
        self.keep_place();
        // While the calendar is open, no mailbox is the chosen one.
        if self.on_calendar() {
            return;
        }
        let board = self.on_board().then(|| self.board.shown.borrow().clone());
        let mailbox = self.mailbox.borrow();
        let chats = self.on_chats().then(|| {
            let listed = self.chats.listed_account();
            let id = listed.map(|account| str_of(&account, "id"));
            // One left out of the strip is among all chats.
            id.filter(|id| !self.prefs.hides(id)).unwrap_or_default()
        });
        let is_shown = |item: &views::Rail| match (item, &board, &*mailbox) {
            (views::Rail::Chats, ..) => chats.as_deref() == Some(""),
            (views::Rail::Chat(item), ..) => chats.as_ref() == Some(&str_of(item, "id")),
            _ if chats.is_some() => false,
            (views::Rail::Board(item), Some(shown), _) => str_of(item, "id") == *shown,
            (views::Rail::View(item), None, Mailbox::View { id, .. })
            | (views::Rail::Account(item), None, Mailbox::Account { id, .. }) => {
                str_of(item, "id") == *id
            }
            _ => false,
        };
        let index = self
            .rail()
            .iter()
            .position(is_shown)
            .map_or(RAIL_MAIL, |at| at as i32);
        self.mailboxes
            .select_row(self.mailboxes.row_at_index(index).as_ref());
    }

    /// Follow a new name of the account shown.
    fn rename_shown(&self) {
        let renamed = {
            let mut mailbox = self.mailbox.borrow_mut();
            let Mailbox::Account { id, name, .. } = &mut *mailbox else {
                return;
            };
            let accounts = self.accounts.borrow();
            let now = accounts
                .iter()
                .find(|account| str_of(account, "id") == *id)
                .map(|account| str_of(account, "display_name"));
            match now {
                Some(now) if now != *name => {
                    *name = now;
                    true
                }
                _ => false,
            }
        };
        if renamed {
            self.show_title();
        }
    }

    /// Close the conversations of an account that is gone.
    fn close_tabs_of(&self, account: &str) {
        let of_account = format!("{account}#");
        self.close_tabs(|thread| thread.starts_with(&of_account));
    }

    /// Close the tabs and windows showing a conversation that `gone` says is
    /// no more.
    fn close_tabs(&self, gone: impl Fn(&str) -> bool) {
        self.close_tabs_but(None, gone);
    }

    /// The same, leaving `but` as it is.
    fn close_tabs_but(&self, but: Option<&adw::TabPage>, gone: impl Fn(&str) -> bool) {
        let pages: Vec<adw::TabPage> = (0..self.tabs.n_pages())
            .map(|at| self.tabs.nth_page(at))
            .filter(|page| Some(page) != but)
            .filter(|page| page.keyword().is_some_and(|thread| gone(&thread)))
            .collect();
        for page in pages {
            self.tabs.close_page(&page);
        }
        self.beside.close_gone(gone);
    }

    /// Go back to the unified inbox if `account` is the one shown.
    fn leave_account(self: &Rc<Self>, account: &str) {
        let shown = matches!(&*self.mailbox.borrow(), Mailbox::Account { id, .. } if id == account);
        if !shown {
            return;
        }
        self.mailbox.replace(Mailbox::Unified);
        self.folder.replace(Shown::Role(&FOLDERS[0]));
        self.account_folders.replace(None);
        self.render_folders();
    }

    /// The mailbox icons, each with its unread count as a badge.
    /// `unreads` holds each account's unread count in its inbox, as
    /// `messages.unifiedRecent` reports it.
    fn render_mailboxes(&self, unreads: &Value) {
        self.unreads.replace(unreads.clone());
        let unreads = &self.marked_unreads();
        let focused = self
            .mailboxes
            .focus_child()
            .and_downcast::<gtk::ListBoxRow>()
            .map(|row| row.index());
        let unread_in = |account: Option<&str>| -> u64 {
            match account {
                Some(id) => unreads[id].as_u64().unwrap_or(0),
                None => unreads
                    .as_object()
                    .map(|all| all.values().filter_map(Value::as_u64).sum())
                    .unwrap_or(0),
            }
        };
        self.tray.set_unread(unread_in(None));
        self.mailboxes.remove_all();
        let inbox_icon = gtk::Image::from_icon_name("mail-unread-symbolic");
        inbox_icon.set_pixel_size(20);
        // What Preferences leaves out of the strip keeps its place, unseen, so
        // a row's index says what it opens either way.
        let unified = mailbox_row(
            &inbox_icon,
            t("kanban.columns.unifiedInbox"),
            unread_in(None),
            "mail",
        );
        unified.set_visible(self.prefs.unified());
        self.mailboxes.append(&unified);
        let badge = |unread: u64| if self.prefs.badges() { unread } else { 0 };
        let chats_icon = gtk::Image::from_icon_name("chat-message-new-symbolic");
        chats_icon.set_pixel_size(20);
        let chats = mailbox_row(
            &chats_icon,
            t("chats.title"),
            badge(self.chats.unread()),
            "mail",
        );
        chats.set_visible(self.prefs.all_chats() && self.offers_all_chats());
        self.mailboxes.append(&chats);
        for view in self.prefs.views() {
            let counted = self.board.unreads.borrow();
            let id = str_of(&view, "id");
            let chats = Window::news_among(&self.chats_of(&self.view_chats(&id)));
            let mail = if views::lists_people(&view) {
                self.people.unread(&id)
            } else {
                counted.get(&id).copied().unwrap_or(0)
            };
            let unread = mail + chats;
            let row = mailbox_row(
                &self.view_tile(&view),
                &str_of(&view, "name"),
                unread,
                "views",
            );
            self.mailboxes.append(&row);
        }
        for board in self.board.boards.borrow().iter() {
            let icon: gtk::Widget = match self.board_picture(board) {
                Some(picture) => {
                    let avatar = crate::avatar::new(frame::TILE, None, false);
                    avatar.set_custom_image(Some(&picture));
                    avatar.upcast()
                }
                None => {
                    let icon = gtk::Image::from_icon_name("meron-board-symbolic");
                    icon.set_pixel_size(20);
                    icon.upcast()
                }
            };
            let counted = self.board.unreads.borrow();
            let unread = counted.get(&str_of(board, "id")).copied().unwrap_or(0)
                + self.board_chat_news(board);
            self.mailboxes.append(&mailbox_row(
                &icon,
                &str_of(board, "name"),
                unread,
                "boards",
            ));
        }
        for item in self.rail_accounts() {
            let (avatar, name, unread, account) = match &item {
                views::Rail::Account(account) => (
                    self.account_avatar(account, frame::TILE),
                    str_of(account, "display_name"),
                    unread_in(Some(&str_of(account, "id"))),
                    account,
                ),
                views::Rail::Chat(account) => {
                    let name = str_of(account, "name");
                    let service = str_of(account, "service");
                    (
                        self.chat_avatar(&name, &str_of(account, "avatar"), frame::TILE),
                        format!("{name} · {}", chats::service_name(&service)),
                        account["unread"].as_u64().unwrap_or_default(),
                        account,
                    )
                }
                _ => continue,
            };
            let service = matches!(item, views::Rail::Chat(_)).then(|| str_of(account, "service"));
            let away = frame::Away::of(account);
            let row = account_row(&avatar, &name, badge(unread), service.as_deref(), away);
            row.set_visible(!self.prefs.hides(&str_of(account, "id")));
            self.mailboxes.append(&row);
        }
        self.show_rail_keys();
        self.select_shown_mailbox();
        if let Some(row) = focused.and_then(|index| self.mailboxes.row_at_index(index)) {
            row.grab_focus();
        }
    }

    /// Draw the strip again with the counts it has.
    fn redraw_strip(&self) {
        let unreads = self.unreads.borrow().clone();
        self.render_mailboxes(&unreads);
    }

    /// Fill the middle pane.
    /// The mail search's options, plus Meron's "Search in": the folder shown
    /// or every folder.
    fn wire_mail_search(self: &Rc<Self>) {
        self.wire_search_options(&self.mail_search);
        self.wire_saving_searches();
        let label = gtk::Label::builder()
            .label(t("search.searchIn"))
            .hexpand(true)
            .xalign(0.0)
            .build();
        let folder = gtk::ToggleButton::with_label(t("search.scope.folder"));
        let all = self.search_everywhere.clone();
        all.set_group(Some(&folder));
        folder.set_active(true);
        let choice = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        choice.add_css_class("linked");
        choice.append(&folder);
        choice.append(&all);
        self.mail_search.options.scope.append(&label);
        self.mail_search.options.scope.append(&choice);
        let w = self.clone();
        all.connect_toggled(move |all| {
            w.search_all.set(all.is_active());
            if !w.search.text().is_empty() {
                w.clone().load_threads(Load::Show);
            }
        });
    }

    /// Name the mailbox shown above its list. The folder it shows, and its
    /// account if it is of one.
    fn show_title(&self) -> (Shown, Option<String>) {
        let mailbox = self.mailbox.borrow().clone();
        let feeds = matches!(&mailbox, Mailbox::Account { feeds: true, .. });
        self.add_feed.set_visible(feeds);
        // A folder picked for mail (Sent, say) stays chosen for when the user
        // comes back to it: feeds have their inbox, and folders of their own.
        let shown = match self.folder.borrow().clone() {
            Shown::Role(_) if feeds => Shown::Role(&FOLDERS[0]),
            // A smart folder is a list of its own.
            _ if matches!(&mailbox, Mailbox::View { .. }) => Shown::Role(&FOLDERS[0]),
            // Local folders' own store has no such list.
            Shown::Starred if matches!(&mailbox, Mailbox::Account { id, .. } if id == "local") => {
                Shown::Role(&FOLDERS[0])
            }
            shown => shown,
        };
        let (title, account) = match &mailbox {
            Mailbox::View { name, .. } => (name.clone(), None),
            Mailbox::Unified if shown == Shown::Starred => (shown.label().to_string(), None),
            Mailbox::Unified => (
                match &shown {
                    Shown::Role(role) => unified_title(role).to_string(),
                    shown => shown.label().to_string(),
                },
                None,
            ),
            Mailbox::Account {
                id,
                name,
                feeds: true,
            } if shown.is_inbox() => (name.clone(), Some(id.clone())),
            Mailbox::Account { id, name, .. } => {
                (format!("{name} · {}", shown.label()), Some(id.clone()))
            }
        };
        self.mailbox_title.set_label(&title);
        self.show_trouble();
        (shown, account)
    }

    /// The list's filter, from the menu beside its title.
    fn wire_list_filter(self: &Rc<Self>) {
        let which = gio::SimpleAction::new_stateful(
            "list-filter",
            Some(glib::VariantTy::STRING),
            &"".to_variant(),
        );
        let w = Rc::downgrade(self);
        which.connect_activate(move |action, chosen| {
            let (Some(w), Some(chosen)) = (w.upgrade(), chosen) else {
                return;
            };
            action.set_state(chosen);
            w.list_filter
                .set(board::Filter::named(chosen.str().unwrap_or_default()));
            w.filter_changed();
        });
        self.window.add_action(&which);
        let files = gio::SimpleAction::new_stateful("list-attachments", None, &false.to_variant());
        let w = Rc::downgrade(self);
        files.connect_activate(move |action, _| {
            let Some(w) = w.upgrade() else { return };
            let on = !w.list_attachments.get();
            action.set_state(&on.to_variant());
            w.list_attachments.set(on);
            w.filter_changed();
        });
        self.window.add_action(&files);
        let w = Rc::downgrade(self);
        menus::made_as_it_opens(&self.filter_button, move |window| {
            let which = [
                ("meron-inbox-symbolic", t("filters.all"), ""),
                ("mail-unread-symbolic", t("filters.unread"), "unread"),
                ("starred-symbolic", t("filters.starred"), "starred"),
            ];
            // People have unread mail or not; the rest is of messages.
            let people = w.upgrade().is_some_and(|w| w.people_shown().is_some());
            let which = which
                .into_iter()
                .filter(|(_, _, name)| !people || *name != "starred");
            let which = which.map(|(icon, text, name)| {
                let name = Some(name.to_variant());
                menus::Item::act(window, icon, text, "win.list-filter", name)
            });
            let files = menus::Item::act(
                window,
                "mail-attachment-symbolic",
                t("filters.hasAttachment"),
                "win.list-attachments",
                None,
            );
            let mut groups = vec![which.collect()];
            if !people {
                groups.push(vec![files]);
            }
            groups
        });
    }

    fn filter_changed(self: &Rc<Self>) {
        self.clone().load_threads(Load::Show);
        self.clone().load_threads(Load::Fetch);
    }

    /// An older page came to nothing: what was listed before shows again.
    fn stop_looking_further(&self) {
        // A folder never fetched still waits on its first sync.
        if self.awaiting_sync.borrow().is_some() {
            return;
        }
        let empty = self.threads.borrow().is_empty();
        self.thread_stack
            .set_visible_child_name(if empty { "empty" } else { "list" });
    }

    fn load_threads(self: Rc<Self>, load: Load) {
        let mailbox = self.mailbox.borrow().clone();
        let (shown, account) = self.show_title();
        self.follow_list_kind();
        if let Some(view) = self.people_shown() {
            return self.load_people(view, load);
        }
        let query = self.search.text().to_string();
        let all_folders = self.search_all.get();
        let filter = self.list_filter.get();
        let with_files = self.list_attachments.get();
        if load == Load::Show {
            self.thread_stack.set_visible_child_name("loading");
            self.pager.restart();
            // What is stored shows meanwhile.
            if !query.trim().is_empty()
                && shown != Shown::Starred
                && self.searches_server(account.as_deref().unwrap_or_default())
            {
                let w = Rc::downgrade(&self);
                self.pager.search(move || {
                    if let Some(w) = w.upgrade() {
                        w.load_threads(Load::Fetch);
                    }
                });
            }
        }
        let more = match load {
            Load::More => match self.pager.begin() {
                Some(more) => {
                    if self.threads.borrow().is_empty() {
                        self.thread_stack.set_visible_child_name("loading");
                    }
                    Some(more)
                }
                None => return,
            },
            _ => None,
        };
        // Redrawn, the list goes as far as it did.
        let limit = if more.is_some() {
            more::PAGE
        } else {
            self.pager.limit()
        };
        let seq = self.loads_started.get() + 1;
        self.loads_started.set(seq);
        if load == Load::Fetch {
            self.fetch_started.set(seq);
            self.pager.asked();
        }
        // A new view waits on no sync until its folder says it needs one; an
        // error for the old one mustn't land in it.
        if load == Load::Show {
            self.awaiting_sync.replace(None);
        }
        let badges = self.badge_seq();
        let since = self.board.marks.now();
        glib::spawn_future_local(async move {
            let from_there = |mut params: Value| {
                if let Some(more) = &more {
                    params["before_cursor"] = json!(more.cursor);
                }
                params
            };
            let params = from_there(json!({
                "limit": limit,
                "refresh": load == Load::Fetch,
                "query": query,
                "scope": if all_folders { "all" } else { "folder" },
                "filter": filter.name(),
                "attachments": with_files,
            }));
            // An account's folder is read from the account itself, the unified
            // view from every account's at once.
            let result = match account.as_ref() {
                _ if shown == Shown::Starred => {
                    let asked = from_there(json!({
                        "limit": limit,
                        "query": query,
                        "filter": filter.name(),
                        "attachments": with_files,
                    }));
                    self.starred(asked, account.as_deref()).await
                }
                Some(id) => self.clone().load_account(id, &shown, load, params).await,
                None => {
                    let role = match &shown {
                        Shown::Role(folder) => folder.role,
                        _ => FOLDERS[0].role,
                    };
                    let mut params = with_param(params, "folder_role", json!(role));
                    if let Mailbox::View { id, .. } = &mailbox {
                        params["account"] = json!(format!("view:{id}"));
                    }
                    let result = self.core.call("messages.unifiedRecent", params).await;
                    // The strip's badges count unread mail in the inboxes.
                    // They hold even if the user has moved on meanwhile: a
                    // redraw as mail comes in leaves them to this load, and
                    // nothing else would count again.
                    // A later page counts only the accounts it is from.
                    if let Ok(result) = &result
                        && more.is_none()
                        && query.is_empty()
                        && shown.is_inbox()
                        && mailbox == Mailbox::Unified
                    {
                        self.show_badges(badges, since, &result["folder_unreads"]);
                    }
                    result
                }
            };
            // The user may have moved on meanwhile.
            if *self.mailbox.borrow() != mailbox
                || self.search.text() != query
                || self.search_all.get() != all_folders
                || self.list_filter.get() != filter
                || self.list_attachments.get() != with_files
                || self.show_title().0 != shown
                // The smart folder shown may have come to list people.
                || self.people_shown().is_some()
            {
                // Nothing if it is another list by now.
                if let Some(more) = &more {
                    self.pager.end(more);
                }
                return;
            }
            let paused = account.as_ref().is_some_and(|id| {
                self.accounts
                    .borrow()
                    .iter()
                    .any(|account| str_of(account, "id") == *id && account["paused"] == true)
            });
            if let Some(more) = &more
                && !self.pager.follows(more)
            {
                if self.pager.is_of(more) {
                    self.stop_looking_further();
                }
                return;
            }
            // Shown with no fetch after it (as a search is cleared), a folder
            // never fetched would wait on a sync nobody started. Only a Show
            // starts one, so redraws while a sync runs don't start more; and
            // before the check below, so a redraw shown first can't skip it.
            let never_synced = result
                .as_ref()
                .is_ok_and(|page| page["folder_synced"].as_bool() == Some(false));
            if load == Load::Show
                && never_synced
                && query.is_empty()
                && !paused
                && self.fetch_started.get() < seq
            {
                self.clone().load_threads(Load::Fetch);
            }
            // A later load already shown has newer mail, except that a
            // search on the servers finds mail the store doesn't have: that
            // shows over a redraw from the store. Otherwise a fetch brings
            // mail the later load may have read the store too early for.
            let live_search = load == Load::Fetch && !query.is_empty();
            // Asked again since, the servers' later answer is the one to show.
            if live_search && seq < self.fetch_started.get() {
                return;
            }
            if live_search {
                self.pager.searched();
            }
            if live_search
                && more.is_none()
                && let Err(err) = &result
            {
                // What this computer has of it shows, which may still be on
                // its way.
                self.say(&because(t("mobile.status.loadFailed"), err));
                self.load_threads(Load::Quiet);
                return;
            }
            if live_search && result.as_ref().is_ok_and(more::is_partial_search) {
                self.say(t("threads.searchServerUnavailable"));
            }
            if seq < self.load_shown.get() && !live_search {
                if let Some(more) = &more {
                    self.pager.end(more);
                    self.stop_looking_further();
                }
                if load == Load::Fetch {
                    self.load_threads(Load::Quiet);
                }
                return;
            }
            self.load_shown.set(seq.max(self.load_shown.get()));
            let result = match result {
                Ok(result) => result,
                Err(err) if more.is_some() => {
                    // What was read stays.
                    self.stop_looking_further();
                    self.say(&because(t("mobile.status.loadOlderMessagesFailed"), &err));
                    if let Some(more) = &more {
                        self.pager.failed(more);
                    }
                    return;
                }

                Err(err) => {
                    self.thread_empty.set_title(t("mobile.status.loadFailed"));
                    self.thread_empty.set_description(Some(&i18n::plain(&err)));
                    self.thread_empty.set_child(None::<&gtk::Widget>);
                    self.thread_stack.set_visible_child_name("empty");
                    return;
                }
            };
            let mut threads: Vec<Value> = result["threads"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|thread| {
                    account
                        .as_deref()
                        .is_none_or(|id| str_of(thread, "account_id") == id)
                })
                // Not every list the core gives is filtered there.
                .filter(|thread| {
                    filter.passes(thread) && (!with_files || thread["has_attachments"] == true)
                })
                .collect();
            let mut stored = self.stored.borrow_mut();
            stored.keep(&threads, since, more.is_some());
            drop(stored);
            self.show_marked(&mut threads, since);
            // One marked while this was read may not pass any more.
            if self.board.marks.is_settled() {
                threads.retain(|thread| filter.passes(thread));
            }
            let next = str_of(&result, "next_cursor");
            let threads = match &more {
                Some(more) => {
                    let listed = self.listed.borrow().clone();
                    let before = listed.len();
                    let threads = more::joined(listed, threads);
                    let count = threads.len() - before;
                    let partly = more::is_partial(&result);
                    self.pager.grew(more, next, count, partly);
                    threads
                }
                None => {
                    self.pager.reread(next);
                    threads
                }
            };
            self.listed.replace(threads.clone());
            let threads = match &mailbox {
                Mailbox::View { id, .. } if !with_files => {
                    let chats = self.chats_of(&self.view_chats(id));
                    chat_sources::mixed(threads, self.chats_passing(chats, filter, &query))
                }
                _ => threads,
            };
            let shown_threads = self.threads.borrow().clone();
            let filtered = filter != board::Filter::All || with_files;
            let threads = match self.open_thread_id.borrow().as_deref() {
                // The conversation being read stays, though it isn't unread
                // any more, as in Meron.
                Some(open) if filtered && load != Load::Show => {
                    keeping(&shown_threads, threads, open, filter)
                }
                _ => threads,
            };
            self.clone()
                .fill_list(&self.thread_list, &shown_threads, &threads);
            let missing = result["missing"].as_bool().unwrap_or(false);
            // A folder never fetched isn't empty yet: the spinner stays until
            // its first sync is in, or fails (see sync_failed). A paused
            // account doesn't sync, so it says so instead.
            // Of several accounts, the core names those folders.
            let unsynced_there = result["unsynced_folders"].as_array().and_then(|folders| {
                folders.iter().find(|folder| {
                    self.account(&str_of(folder, "account_id"))
                        .is_some_and(|account| account["paused"] != true)
                })
            });
            let unlisted = account.is_none()
                && matches!(&shown, Shown::Role(_))
                && !shown.is_inbox()
                && self.awaits_folders();
            let unsynced = query.is_empty()
                && (result["folder_synced"].as_bool() == Some(false)
                    || unsynced_there.is_some()
                    || unlisted);
            let waiting = unsynced
                && !paused
                && threads.is_empty()
                && (load != Load::Quiet
                    || self.thread_stack.visible_child_name().as_deref() == Some("loading"));
            let awaited = waiting
                .then(|| {
                    let there =
                        |folder| (str_of(folder, "account_id"), str_of(folder, "folder_id"));
                    account
                        .clone()
                        .zip(result["folder_name"].as_str().map(str::to_string))
                        .or(unsynced_there.map(there))
                })
                .flatten();
            self.awaiting_sync.replace(awaited);
            let account_name = match &mailbox {
                Mailbox::Account { name, .. } => name.clone(),
                _ => String::new(),
            };
            let is_view = matches!(&mailbox, Mailbox::View { .. });
            let description = tf(
                "folders.missingRole",
                &[("accountName", &account_name), ("label", &shown.label())],
            );
            let feeds = matches!(&mailbox, Mailbox::Account { feeds: true, .. });
            let (title, description) = if missing {
                (
                    t("sync.status.folderNotFound").to_string(),
                    Some(description.as_str()),
                )
            } else if unsynced && paused {
                (
                    t("empty.nothingHereYet").to_string(),
                    Some(t("chats.paused")),
                )
            } else if !query.is_empty() {
                (
                    t("empty.noMatchingMail").to_string(),
                    Some(t("empty.adjustSearchFilter")),
                )
            } else if filtered {
                (
                    match (filter, with_files) {
                        (board::Filter::Unread, false) => t("mobile.status.noUnreadMessages"),
                        (board::Filter::Starred, false) => t("empty.noStarredItems"),
                        (board::Filter::All, _) => t("empty.noMatchingMail"),
                        _ => t("empty.nothingHereYet"),
                    }
                    .to_string(),
                    Some(t("empty.adjustSearchFilter")),
                )
            } else if shown == Shown::Starred {
                (
                    t("empty.noStarredItems").to_string(),
                    Some(t("empty.noStarredItemsText")),
                )
            } else if feeds && shown.is_inbox() {
                (
                    t("empty.noFeeds").to_string(),
                    Some(t("empty.addFeedToStart")),
                )
            } else if is_view {
                (t("empty.nothingHereYet").to_string(), None)
            } else if shown.is_inbox() {
                (t("empty.inboxEmpty").to_string(), None)
            } else if feeds {
                (t("empty.noFeeds").to_string(), Some(t("feeds.folderHint")))
            } else {
                (t("empty.nothingHereYet").to_string(), None)
            };
            self.thread_empty.set_icon_name(Some(if query.is_empty() {
                shown.icon()
            } else {
                "edit-find-symbolic"
            }));
            self.thread_empty.set_title(&title);
            self.thread_empty.set_description(description);
            self.thread_empty.set_child(None::<&gtk::Widget>);
            // What the filter lets through may be further down.
            if self.pager.has_more() {
                let further = gtk::Button::builder()
                    .label(t("threads.actions.loadMore"))
                    .halign(gtk::Align::Center)
                    .css_classes(["pill"])
                    .build();
                let w = Rc::downgrade(&self);
                further.connect_clicked(move |_| {
                    if let Some(w) = w.upgrade() {
                        w.load_threads(Load::More);
                    }
                });
                self.thread_empty.set_child(Some(&further));
            }
            // Without accounts, the first thing to do is add one.
            if self.accounts.borrow().is_empty() && query.is_empty() {
                self.thread_empty
                    .set_icon_name(Some("mail-unread-symbolic"));
                self.thread_empty.set_title(t("empty.welcomeTitle"));
                self.thread_empty
                    .set_description(Some(t("empty.mailSetupText")));
                let add = gtk::Button::builder()
                    .label(t("accounts.actions.addAccount"))
                    .action_name("win.add-account")
                    .halign(gtk::Align::Center)
                    .css_classes(["pill", "suggested-action"])
                    .build();
                let choices = gtk::Box::new(gtk::Orientation::Vertical, 12);
                choices.append(&add);
                if self.server().is_none() {
                    let server = gtk::Button::builder()
                        .label(t("profiles.addServer"))
                        .action_name("win.servers")
                        .halign(gtk::Align::Center)
                        .css_classes(["pill"])
                        .build();
                    choices.append(&server);
                }
                self.thread_empty.set_child(Some(&choices));
            }
            self.thread_stack
                .set_visible_child_name(if !threads.is_empty() {
                    "list"
                } else if waiting || self.pager.is_searching() {
                    "loading"
                } else {
                    "empty"
                });
            *self.threads.borrow_mut() = threads;
        });
    }

    /// Says how passwords are kept, where that isn't in the system's keyring.
    fn key_file_notice(&self) -> Option<gtk::Label> {
        // A server keeps its accounts' passwords itself.
        (self.key_file.get() && self.server().is_none()).then(|| {
            let notice = label(
                t("settings.sections.keyFileNotice"),
                &["caption", "dim-label"],
            );
            notice.set_ellipsize(gtk::pango::EllipsizeMode::None);
            notice.set_wrap(true);
            notice
        })
    }

    /// Whether the mail of `account`, or of several, is searched on a server.
    fn searches_server(&self, account: &str) -> bool {
        self.account(account)
            .is_none_or(|known| account != "local" && !is_feeds(&known) && known["paused"] != true)
    }

    /// One page of a mail account's folder. The account's folders are read
    /// first, for the switcher and to find the folder holding a role; a role
    /// the account has no folder for gives no threads and `missing`.
    async fn load_account(
        self: Rc<Self>,
        account: &str,
        shown: &Shown,
        load: Load,
        params: Value,
    ) -> Result<Value, String> {
        let since = self.board.marks.now();
        // A search needs no new list of them, and does without a connection.
        let refresh = load == Load::Fetch && str_of(&params, "query").is_empty();
        let listed = self
            .core
            .call(
                "folders.list",
                json!({ "account": account, "refresh": refresh }),
            )
            .await?;
        let listed = listed["folders"].as_array().cloned().unwrap_or_default();
        let name = match shown {
            Shown::Own { name, .. } => Some(name.clone()),
            Shown::Role(folder) => folders::for_role(&listed, folder.role),
            Shown::Starred => None,
        };
        self.show_account_folders(account, listed, since);
        let Some(name) = name else {
            return Ok(json!({ "threads": [], "missing": true }));
        };
        let params = with_param(params, "account", json!(account));
        let params = with_param(params, "folder", json!(name));
        let params = with_param(params, "group", json!(true));
        let page = self.core.call("messages.recent", params).await?;
        Ok(with_param(page, "folder_name", json!(name)))
    }

    /// Check every account's inbox and feeds now.
    fn sync_now(self: &Rc<Self>) {
        let ids: Vec<String> = self
            .accounts
            .borrow()
            .iter()
            .filter(|account| account["paused"] != true)
            .map(|account| str_of(account, "id"))
            .collect();
        let w = self.clone();
        glib::spawn_future_local(async move {
            // Each answers at once; what arrives is told as it does.
            for id in ids {
                let params = json!({ "account_id": id });
                if let Err(err) = w.core.call("mail.sync", params).await {
                    w.say(&because(t("mail.toast.syncFailed"), &err));
                    return;
                }
            }
            w.say(t("threads.actions.syncing"));
        });
        // The folder on screen may not be an inbox.
        if self.on_board() {
            self.clone().fetch_board();
        } else {
            self.clone().load_threads(Load::Fetch);
        }
    }

    /// Read the shown account's folders again for the switcher, as stored.
    fn reload_folders(self: Rc<Self>) {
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
    fn show_account_folders(self: &Rc<Self>, account: &str, listed: Vec<Value>, since: u64) {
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
    fn render_folders(self: &Rc<Self>) {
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

    /// The core couldn't fetch a folder: if the list waits on its first
    /// sync, it says so rather than spin on.
    fn sync_failed(&self, detail: &Value) {
        let failed = Some((str_of(detail, "account"), str_of(detail, "folder")));
        if *self.awaiting_sync.borrow() == failed
            && self.thread_stack.visible_child_name().as_deref() == Some("loading")
        {
            self.awaiting_sync.replace(None);
            self.thread_empty
                .set_icon_name(Some("network-error-symbolic"));
            self.thread_empty.set_title(t("mobile.status.loadFailed"));
            self.thread_empty
                .set_description(Some(&i18n::plain(&str_of(detail, "message"))));
            self.thread_empty.set_child(None::<&gtk::Widget>);
            self.thread_stack.set_visible_child_name("empty");
        }
    }

    /// A thread: avatar, sender and date, then subject and preview. The same in
    /// the mailbox's list and on the board, as in Meron; `mixed` where threads
    /// of several accounts are listed.
    fn thread_row(self: Rc<Self>, thread: &Value, mixed: bool) -> gtk::ListBoxRow {
        if chat_sources::is_chat(thread) {
            let card = self.chat_card(thread, false, 40);
            return self.card_row(thread, card, mixed);
        }
        if people::is_person(thread) {
            let card = self.person_card(thread);
            let says = self.person_says(thread);
            let row = self.card_row(thread, card, mixed);
            row.update_property(&[gtk::accessible::Property::Label(&says)]);
            return row;
        }
        let sender = thread_name(thread);
        let unread = thread["unread_count"].as_u64().unwrap_or(0);
        // Mail marks a starred thread with "starred"; a feed with
        // "has_starred_items" (any of its posts).
        let starred = thread["starred"].as_bool().unwrap_or(false)
            || thread["has_starred_items"].as_bool().unwrap_or(false);
        let bold: &[&str] = if unread > 0 { &["unread"] } else { &["read"] };

        let avatar = crate::avatar::new(40, Some(&sender), true);
        if is_feed_thread(thread) {
            self.feed_picture(&avatar, thread);
        } else {
            self.picture(&avatar, &str_of(thread, "from_addr"));
        }

        let name = label(&boards::one_line(&sender), bold);
        name.add_css_class("row-name");
        let who = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        who.append(&name);
        // How many messages the conversation has, once answered.
        let messages = thread["message_count"].as_u64().unwrap_or(0);
        if messages > 1 {
            who.append(&label(&messages.to_string(), &["caption", "dim-label"]));
        }
        let subject_line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if starred {
            let star = gtk::Image::from_icon_name("starred-symbolic");
            star.add_css_class("star");
            subject_line.append(&star);
        }
        if thread["muted"] == true {
            subject_line.append(&chat_list::small_icon(
                "notifications-disabled-symbolic",
                t("settings.account.muted"),
            ));
        }
        // The second line is the subject, as in Meron. A feed thread's subject
        // is the feed's name, so it shows its latest post's title instead.
        let is_feed = is_feed_thread(thread);
        let whole = str_of(thread, "preview");
        let (line, preview) = if !is_feed {
            (str_of(thread, "subject"), whole.as_str())
        } else if let Some((title, text)) = whole.split_once(" - ") {
            // The core joins the post's title and text like this.
            (title.to_string(), text)
        } else {
            (whole.clone(), "")
        };
        // On one line whatever breaks it has: a post's text keeps its own.
        let subject = label(&boards::one_line(&line), bold);
        subject.add_css_class("row-line");
        subject.set_hexpand(true);
        subject_line.append(&subject);
        let preview = boards::one_line(preview);
        let previewed = !preview.is_empty();
        // Without a line for it, the preview is after the subject.
        if previewed && !self.prefs.preview_line() {
            let start = subject.label().len() as u32;
            subject.set_label(&format!("{} - {preview}", subject.label()));
            let looks = gtk::pango::AttrList::new();
            let mut plain = gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Normal);
            plain.set_start_index(start);
            looks.insert(plain);
            let mut faint = gtk::pango::AttrInt::new_foreground_alpha(u16::MAX / 20 * 11);
            faint.set_start_index(start);
            looks.insert(faint);
            subject.set_attributes(Some(&looks));
        }
        let tags = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for tag in mail_actions::tags_on(std::slice::from_ref(thread))
            .iter()
            .take(3)
        {
            tags.append(&mail_actions::tag_pill(tag));
        }
        let tagged = tags.first_child().is_some();
        if unread > 0 {
            let badge = gtk::Label::new(Some(&unread.to_string()));
            badge.add_css_class("count-badge");
            badge.set_valign(gtk::Align::Center);
            subject_line.append(&badge);
        }

        let mut lines: Vec<gtk::Widget> = vec![subject_line.upcast()];
        if self.prefs.preview_line() && previewed {
            lines.push(label(&preview, &["caption", "dim-label"]).upcast());
        }
        if tagged {
            lines.push(tags.upcast());
        }
        if let Some(chips) = attachments::row_chips(thread) {
            lines.push(chips.upcast());
        }
        let card = Card {
            avatar,
            who,
            date: thread["date"].as_i64().unwrap_or(0),
            unread: unread > 0,
            lines,
            tooltip: boards::one_line(&line),
        };
        let row = self.card_row(thread, card, mixed);
        // What the looks of the row say, for who can't see them.
        let mut says = Vec::new();
        if unread > 0 {
            says.push(t("common.unread").to_string());
        }
        if starred {
            says.push(t("filters.starred").to_string());
        }
        says.extend([boards::one_line(&sender), boards::one_line(&line)]);
        if let Some(date) = thread["date"].as_i64().filter(|date| *date > 0) {
            says.push(short_date(date));
        }
        says.retain(|part| !part.is_empty());
        row.update_property(&[gtk::accessible::Property::Label(&says.join(", "))]);
        row
    }

    /// The row of a list, or the card on the board, of anything that opens as
    /// a conversation: mail, a feed or a chat.
    fn card_row(self: Rc<Self>, thread: &Value, card: Card, mixed: bool) -> gtk::ListBoxRow {
        let date = label(
            &if card.date > 0 {
                short_date(card.date)
            } else {
                String::new()
            },
            &["caption", "dim-label"],
        );
        date.set_ellipsize(gtk::pango::EllipsizeMode::None);
        if card.unread {
            date.add_css_class("accent");
        }
        date.set_valign(gtk::Align::Start);

        card.who.set_hexpand(true);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top.append(&card.who);
        top.append(&date);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&top);
        for line in &card.lines {
            text.append(line);
        }

        let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        if self.prefs.avatars() {
            card.avatar.set_valign(gtk::Align::Start);
            row_box.append(&card.avatar);
        }
        row_box.append(&text);
        // In a list of several accounts, whose it is.
        let content = if mixed {
            self.with_account_bar(&row_box, &str_of(thread, "account_id"))
        } else {
            row_box.upcast()
        };
        let row = gtk::ListBoxRow::builder().child(&content).build();
        row.set_tooltip_text(
            Some(&card.tooltip)
                .filter(|tip| !tip.is_empty())
                .map(|tip| tip.as_str()),
        );
        // A middle click opens the thread in a tab of its own, as in a browser.
        // (A double click keeps the following tab instead; see on_double_click.)
        let click = gtk::GestureClick::builder().button(2).build();
        let opener = self.clone();
        let opened = thread.clone();
        click.connect_pressed(move |_, _, _, _| {
            opener.clone().open_thread(opened.clone(), Target::NewTab);
        });
        row.add_controller(click);
        row
    }

    fn open_thread(self: Rc<Self>, thread: Value, target: Target) {
        // One conversation at a time, for who would rather: all of them show
        // in the tab that follows the list.
        let target = if self.prefs.tabs() {
            target
        } else {
            Target::Current
        };
        self.come_forward();
        if chat_sources::is_chat(&thread) {
            self.show_chat_beside(&chats::key_of(&thread), "", 0, target);
            return;
        }
        let thread_id = str_of(&thread, "thread_id");
        // A conversation already kept in a tab is shown there, never twice.
        // An earlier pick still loading is overtaken.
        if let Some(page) = self.preview.kept(&self.tabs, &thread_id) {
            // A double click on it goes with it.
            if target == Target::Current
                && let Some(overtaken) = self.open_thread_id.take()
            {
                self.preview.drop_pending(&overtaken);
            }
            self.tabs.set_selected_page(&page);
            self.reveal_reader();
            return;
        }
        // The preview tab's own conversation is kept as it is, not loaded
        // again.
        if target == Target::NewTab
            && let Some(page) = self.preview.keep_shown(&thread_id)
        {
            self.tabs.set_selected_page(&page);
            self.kept(&page);
            self.reveal_reader();
            return;
        }
        // A double click on an earlier pick still loading is overtaken.
        if target == Target::Current
            && let Some(overtaken) = self.open_thread_id.replace(Some(thread_id.clone()))
            && overtaken != thread_id
        {
            self.preview.drop_pending(&overtaken);
        }
        if people::is_person(&thread) {
            self.open_person(&thread, target);
            return;
        }
        let opened = self.pane_closes.get();
        let title = thread_name(&thread);
        // One opened by its id alone has only that to tell by.
        let account = thread_id.split('#').next().unwrap_or_default();
        if !is_feed_thread(&thread) && !mcp::is_feeds(account) {
            self.open_mail(thread, target, opened);
            return;
        }
        glib::spawn_future_local(async move {
            let params = json!({ "thread_id": thread_id, "limit": 30 });
            let mut posts = match self.core.call("rss.thread", params).await {
                Ok(result) => result["messages"].as_array().cloned().unwrap_or_default(),
                Err(err) => {
                    self.toasts.add_toast(adw::Toast::new(&err));
                    return;
                }
            };
            if !self.still_wanted(&thread_id, target, opened) {
                return;
            }
            // Newest on top, like the list.
            posts.sort_by_key(|post| std::cmp::Reverse(post["date"].as_i64().unwrap_or(0)));

            // The conversation's own header, then its messages as cards.
            let avatar = crate::avatar::new(40, Some(&title), true);
            self.feed_picture(&avatar, &thread);
            let heading = label(&title, &["title-3"]);
            let count = tf("chat.messagesCount", &[("count", &posts.len())]);
            let count = label(&count, &["caption", "dim-label"]);
            let names = gtk::Box::new(gtk::Orientation::Vertical, 0);
            names.set_valign(gtk::Align::Center);
            names.append(&heading);
            names.append(&count);
            let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            header.append(&self.close_button());
            header.append(&avatar);
            names.set_hexpand(true);
            header.append(&names);
            if thread["all_feeds"] != true {
                header.append(&self.feed_menu(&thread));
            }
            let cards = gtk::Box::new(gtk::Orientation::Vertical, 14);
            cards.append(&header);
            // On the left, like a mail conversation, but no wider than reads
            // well, as the cards fill their column. Long posts fold the same
            // way.
            let column = readable::Readable::new(&cards, READABLE_WIDTH);
            column.add_css_class("conversation");
            let scroll = scrolled(&column);
            let (bodies, view) = fold::Bodies::new(&scroll, false);
            for post in &posts {
                cards.append(&self.clone().post_card(post, &bodies));
            }
            self.show(
                &thread_id,
                &view,
                &title,
                "meron-mail-read-symbolic",
                target,
            );

            // Opening a conversation reads it, as in Gmail.
            if thread["unread_count"].as_u64().unwrap_or(0) > 0 {
                self.mark(&thread, marks::Mark::Read(true)).await;
            }
        });
    }

    fn on_board(&self) -> bool {
        self.views.visible_child_name().as_deref() == Some("board")
    }

    /// Whether the board is there, also with the full calendar over it: it
    /// shows again as that closes.
    fn board_open(&self) -> bool {
        self.on_board() || (self.on_calendar() && *self.before_calendar.borrow() == "board")
    }

    /// Switch between the mail view and the board. The tabbed reading pane
    /// moves along, so open tabs and drafts follow.
    fn show_board(self: &Rc<Self>, board: bool) {
        // The user may have deleted every board.
        let board = board && !self.board.boards.borrow().is_empty();
        let in_board = self.board.reader_slot.child().is_some();
        if board && !in_board {
            self.reader_page.set_child(None::<&gtk::Widget>);
            self.board.reader_slot.set_child(Some(&self.reader_view));
            self.board.show_reader(self.tabs.n_pages() > 0);
        } else if !board && in_board {
            self.board.reader_slot.set_child(None::<&gtk::Widget>);
            self.reader_page.set_child(Some(&self.reader_view));
        }
        if board && !self.on_board() {
            self.views.set_visible_child_name("board");
            self.open_board();
        } else if !board {
            self.views.set_visible_child_name("mail");
            // Left from the full calendar too, over it.
            self.watch_columns();
        }
    }

    /// A window action without a target.
    /// Whether the app stays when its window is closed.
    fn goes_on(&self) -> bool {
        self.keeps_running() && !self.quitting.get() && !self.leaving.get() && !self.blocked.get()
    }

    fn go_to_background(&self) {
        self.window.set_visible(false);
    }

    /// Quit for good, once what is being written is saved. Not by closing the
    /// window: with a dialog open, that only closes the dialog.
    fn quit(self: &Rc<Self>) {
        self.quitting.set(true);
        if self.may_quit() {
            self.leave();
        }
    }

    /// Everything is saved, or given up: go.
    fn leave(self: &Rc<Self>) {
        self.leaving.set(true);
        if !self.board.marks.any_leaving() {
            return self.go();
        }
        // Mail that left its list has yet to leave its folder.
        self.window.set_visible(false);
        if self.moving_out.replace(true) {
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            // As long as it goes on: a server may take seconds for each.
            let limit = std::time::Duration::from_secs(30);
            loop {
                let left = w.board.marks.leaving_count();
                if left == 0 {
                    break;
                }
                let fewer = async {
                    while w.board.marks.leaving_count() >= left {
                        glib::timeout_future(std::time::Duration::from_millis(50)).await;
                    }
                };
                if glib::future_with_timeout(limit, fewer).await.is_err() {
                    break;
                }
            }
            w.go();
        });
    }

    /// Wait for the mail being archived, moved or deleted.
    async fn all_left(&self) {
        while self.board.marks.any_leaving() {
            glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
    }

    fn go(self: &Rc<Self>) {
        self.drop_uploads();
        if self.updates.ends_sign_in() {
            // The server may take a moment.
            self.window.set_visible(false);
            let w = self.clone();
            glib::spawn_future_local(async move {
                w.finish_servers().await;
                w.go();
            });
            return;
        }
        if let Some(server) = self.updates.next_server() {
            self.choose_server(&server);
        }
        self.updates.leave();
        self.end_beside();
        self.window.destroy();
    }

    fn action(self: &Rc<Self>, name: &str, run: impl Fn(&Rc<Self>) + 'static) {
        let action = gio::SimpleAction::new(name, None);
        let w = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            if let Some(w) = w.upgrade() {
                run(&w);
            }
        });
        self.window.add_action(&action);
    }

    /// The window's actions: the side panel, the full calendar, and what the
    /// main menu offers.
    fn add_actions(self: &Rc<Self>) {
        let w = self.clone();
        self.panel_action.connect_activate(move |_, target| {
            let Some(wanted) = target.and_then(|target| target.get::<String>()) else {
                return;
            };
            // A button shows its panel, or hides it when it is already shown.
            let next = if w.panel() == wanted {
                String::new()
            } else {
                wanted
            };
            w.set_panel(&next);
        });
        self.window.add_action(&self.panel_action);
        self.keep_panel();
        self.wire_task_lists();
        self.action("add-feed", |w| w.add_feed());
        self.action("new-board", |w| w.new_board());
        self.wire_list_filter();
        self.action("new-view", |w| w.new_view());
        self.action("open-eml", |w| w.pick_eml());

        let w = self.clone();
        let full = gio::SimpleAction::new("calendar-full", None);
        full.connect_activate(move |_, _| w.open_full_calendar());
        self.window.add_action(&full);

        let w = self.clone();
        let back = gio::SimpleAction::new("calendar-panel", None);
        back.connect_activate(move |_, _| w.set_panel("calendar"));
        self.window.add_action(&back);

        let w = self.clone();
        let new_event = gio::SimpleAction::new("new-event", None);
        new_event.connect_activate(move |_, _| w.new_event(None));
        self.window.add_action(&new_event);

        let w = self.clone();
        let new_contact = gio::SimpleAction::new("new-contact", None);
        new_contact.connect_activate(move |_, _| {
            w.edit_contact(None, contacts::Start::default(), Rc::new(|| {}));
        });
        new_contact.set_enabled(self.core.offers("carddav.createContact"));
        self.window.add_action(&new_contact);

        let w = self.clone();
        let books = gio::SimpleAction::new("address-books", None);
        books.connect_activate(move |_, _| w.preferences_on("contacts"));
        self.window.add_action(&books);

        let w = self.clone();
        let add_account = gio::SimpleAction::new("add-account", None);
        add_account.connect_activate(move |_, _| w.clone().add_account());
        self.window.add_action(&add_account);

        // A new message, from the Compose button or Ctrl+N anywhere.
        let w = self.clone();
        let compose = gio::SimpleAction::new("compose", None);
        compose.connect_activate(move |_, _| {
            w.compose(compose::Draft::default());
        });
        self.window.add_action(&compose);

        // The reading pane's tabs from the keyboard: Ctrl+W closes the one
        // shown, Ctrl+Tab and Ctrl+Shift+Tab go round them.
        let w = self.clone();
        let close = gio::SimpleAction::new("close-tab", None);
        close.connect_activate(move |_, _| {
            if let Some(page) = w.tabs.selected_page().filter(|_| w.reader_shown()) {
                w.tabs.close_page(&page);
            }
        });
        self.window.add_action(&close);
        for (name, step) in [("next-tab", 1), ("previous-tab", -1)] {
            let w = self.clone();
            let switch = gio::SimpleAction::new(name, None);
            switch.connect_activate(move |_, _| w.step_tab(step));
            self.window.add_action(&switch);
        }
        if let Some(app) = self.window.application() {
            app.set_accels_for_action("win.next-tab", &["<Control>Tab", "<Control>Page_Down"]);
            app.set_accels_for_action(
                "win.previous-tab",
                &[
                    "<Control><Shift>Tab",
                    "<Control><Shift>ISO_Left_Tab",
                    "<Control>Page_Up",
                ],
            );
        }

        let w = self.clone();
        let sync = gio::SimpleAction::new("sync", None);
        sync.connect_activate(move |_, _| w.sync_now());
        self.window.add_action(&sync);

        // The session is ending: what is written gets a few seconds to be
        // saved, and the window goes either way (see window_state::track).
        let w = self.clone();
        let end = gio::SimpleAction::new("end-session", None);
        end.connect_activate(move |_, _| {
            if w.leaving.replace(true) {
                w.end_beside();
                w.window.destroy();
                return;
            }
            let w = w.clone();
            glib::spawn_future_local(async move {
                let limit = std::time::Duration::from_secs(5);
                let _ = glib::future_with_timeout(limit, w.save_everything()).await;
                w.core.unsent.hold();
                w.end_beside();
                w.window.destroy();
            });
        });
        self.window.add_action(&end);

        let w = self.clone();
        let preferences = gio::SimpleAction::new("preferences", None);
        preferences.connect_activate(move |_, _| w.preferences_on(""));
        self.window.add_action(&preferences);

        self.action("servers", |w| w.preferences_on("servers"));
        self.action("quit", |w| w.quit());
        self.action("whats-new", |w| w.whats_new());
        self.action("shortcuts", |w| w.show_shortcuts());
        self.action("palette", |w| w.open_palette());
        self.wire_hotkeys();

        let w = self.clone();
        let about = gio::SimpleAction::new("about", None);
        about.connect_activate(move |_, _| {
            let about = about_dialog();
            if w.updates.shown() {
                about.add_link(t("updates.checkForUpdates"), updates::UPDATES_LINK);
            }
            let there = w.clone();
            about.connect_activate_link(move |about, uri| {
                let ours = uri == updates::UPDATES_LINK;
                if ours {
                    about.close();
                    there.show_updates();
                }
                ours
            });
            about.present(Some(&w.window));
        });
        self.window.add_action(&about);

        // A panel closed by other means (a click beside it while it slides
        // over the rest) leaves its button unpressed too.
        let w = self.clone();
        self.side.connect_show_sidebar_notify(move |side| {
            if !side.shows_sidebar() && !w.panel().is_empty() {
                w.panel_action.set_state(&"".to_variant());
            }
        });
    }

    /// The strip shows which of mail, the board and the calendar is open:
    /// one row, or the calendar button, never both.
    fn sync_rail(&self) {
        let calendar = self.on_calendar();
        self.calendar_button.set_active(calendar);
        if calendar {
            self.keep_place();
            self.mailboxes.unselect_all();
        } else {
            self.select_shown_mailbox();
        }
    }

    /// Redraw what is on screen after a change, without a spinner.
    fn reload_quiet(self: Rc<Self>) {
        if self.on_board() {
            self.load_board();
        } else {
            self.load_threads(Load::Quiet);
        }
    }

    /// Mail the core's watch on a folder brought in: shown at once, and told
    /// as a toast, or as a desktop notification while the window is away.
    fn withdraw(&self, notifications: Vec<String>) {
        if let Some(app) = self.window.application() {
            for id in notifications {
                app.withdraw_notification(&id);
            }
        }
    }

    fn new_mail(self: Rc<Self>, detail: &Value) {
        let detail = &self.told.with_earlier(detail);
        match arrival::alert(detail, self.window.is_active()) {
            Alert::None => {}
            Alert::Toast(text) => {
                // Folder names are the user's own, not markup.
                let toast = adw::Toast::new(&text);
                toast.set_use_markup(false);
                self.toasts.add_toast(toast);
            }
            // feature: app.notifications
            Alert::Notify {
                id,
                title,
                body,
                thread,
            } => {
                if let Some(app) = self.window.application() {
                    let notification = gio::Notification::new(&title);
                    // The freedesktop service may read the body as markup;
                    // mail text is not.
                    let body = if notifies_by_freedesktop() {
                        glib::markup_escape_text(&body).to_string()
                    } else {
                        body
                    };
                    notification.set_body(Some(&body));
                    notification.set_icon(&gio::ThemedIcon::new(ICON_NAME));
                    if let Some(thread) = thread {
                        notification.set_default_action_and_target_value(
                            &format!("app.{}", arrival::SHOW_MAIL),
                            Some(&thread.to_string().to_variant()),
                        );
                    }
                    app.send_notification(Some(&id), &notification);
                    self.told.shown(detail);
                }
            }
        }
        self.mail_changed();
    }

    /// Open the conversation, or the feed, a notification was of.
    fn show_notified_mail(self: Rc<Self>, target: &str) {
        self.window.present();
        let Ok(thread) = serde_json::from_str::<Value>(target) else {
            return;
        };
        let account = str_of(&thread, "account_id");
        if !mcp::is_feeds(&account) {
            self.open_thread(thread, Target::NewTab);
            return;
        }
        // A feed's menu, and reading it, go by its row in the list. Until that
        // is read it is the pick being loaded, which a later one overtakes.
        let opened = self.pane_closes.get();
        let thread_id = str_of(&thread, "thread_id");
        let target = if self.prefs.tabs() {
            Target::NewTab
        } else {
            self.drop_pick();
            self.open_thread_id.replace(Some(thread_id.clone()));
            Target::Current
        };
        glib::spawn_future_local(async move {
            let params = json!({ "account": account, "folder": "INBOX", "limit": 1000 });
            let listed = self.core.call("messages.recent", params).await;
            if !self.still_wanted(&thread_id, target, opened) {
                return;
            }
            let row = listed.ok().and_then(|listed| {
                let mut rows = listed["threads"].as_array()?.iter();
                rows.find(|row| row["thread_id"] == thread_id).cloned()
            });
            self.open_thread(row.unwrap_or(thread), target);
        });
    }

    /// The store changed under what is shown: arrivals, or flags changed
    /// elsewhere. Events come in bursts as accounts sync, so they are
    /// gathered into one redraw.
    fn mail_changed(self: Rc<Self>) {
        if self.redraw_queued.replace(true) {
            return;
        }
        glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
            self.redraw_queued.set(false);
            let searching = !self.search.text().is_empty();
            let board = self.board_open();
            // The list draws the badges itself when it shows the inboxes.
            let list_counts = !board
                && !searching
                && *self.mailbox.borrow() == Mailbox::Unified
                && self.folder.borrow().is_inbox();
            if !list_counts {
                self.clone().load_badges();
            }
            if board {
                self.follow_board();
            } else if !searching || self.people_shown().is_some() {
                // Search results may hold mail found on the servers and not
                // stored; redrawing from the store would drop it.
                self.load_threads(Load::Quiet);
            } else {
                // The switcher still follows folders made or removed.
                self.reload_folders();
            }
        });
    }

    fn badge_seq(&self) -> u64 {
        let seq = self.badges_started.get() + 1;
        self.badges_started.set(seq);
        seq
    }

    /// Show counts asked for as `seq`, at `since`, unless later ones are
    /// already shown.
    fn show_badges(self: &Rc<Self>, seq: u64, since: u64, unreads: &Value) {
        if seq > self.badges_shown.get() {
            self.badges_shown.set(seq);
            self.unreads_at.set(since);
            self.render_mailboxes(unreads);
            self.count_boards();
            // Read here, or on another device.
            self.withdraw(self.told.take_read(unreads));
        }
    }

    /// The unread mail the strip shows, with what is being marked.
    fn marked_unreads(&self) -> Value {
        let mut unreads = self.unreads.borrow().clone();
        let (marks, since) = (&self.board.marks, self.unreads_at.get());
        let accounts = self.accounts.borrow();
        for (account, unread) in unreads.as_object_mut().into_iter().flatten() {
            let inbox = json!({
                "account_id": account,
                "folder_id": "INBOX",
                "folder_role": "inbox",
            });
            let stored = unread.as_u64().unwrap_or(0);
            *unread = json!(marks.count(&inbox, stored, since, &accounts));
        }
        unreads
    }

    /// Draw the mail list again with what is being marked.
    fn show_list_marked(self: &Rc<Self>) {
        let listed = self.shown_again(&self.listed.borrow(), &self.stored.borrow());
        self.listed.replace(listed);
        let shown = self.threads.borrow().clone();
        let threads = self.shown_again(&shown, &self.stored.borrow());
        if threads != shown {
            self.clone().fill_list(&self.thread_list, &shown, &threads);
            let emptied = threads.is_empty();
            self.threads.replace(threads);
            if emptied {
                self.stop_looking_further();
            }
        }
    }

    /// The same as `put_back`, for the mail list.
    fn put_back_in_list(self: &Rc<Self>, ids: &[String]) {
        // What is stored is of the mail listed before the people.
        if self.people_shown().is_some() {
            return;
        }
        let stored = self.stored.borrow();
        let listed = stored.put_back(&self.listed.borrow(), ids);
        self.listed.replace(listed);
        let shown = self.threads.borrow().clone();
        let threads = stored.put_back(&shown, ids);
        drop(stored);
        if threads.len() > shown.len() {
            self.clone().fill_list(&self.thread_list, &shown, &threads);
            self.threads.replace(threads);
            self.stop_looking_further();
        }
    }

    /// Take off a list that isn't read again what its filter lets through no
    /// more, but for the conversation being read.
    fn drop_unfit(self: &Rc<Self>) {
        let filter = self.list_filter.get();
        let starred = *self.folder.borrow() == Shown::Starred;
        let open = self.open_thread_id.borrow().clone();
        let fits = |thread: &Value| {
            people::is_no_thread(thread)
                || (filter.passes(thread) && (!starred || board::Filter::Starred.passes(thread)))
                || open.as_deref() == Some(&*str_of(thread, "thread_id"))
        };
        self.listed.borrow_mut().retain(&fits);
        let shown = self.threads.borrow().clone();
        let threads: Vec<Value> = shown.iter().filter(|one| fits(one)).cloned().collect();
        if threads.len() < shown.len() {
            self.clone().fill_list(&self.thread_list, &shown, &threads);
            self.threads.replace(threads);
            self.stop_looking_further();
        }
    }

    /// Recount the unread mail in the inboxes for the rail's badges.
    fn load_badges(self: Rc<Self>) {
        let seq = self.badge_seq();
        let since = self.board.marks.now();
        glib::spawn_future_local(async move {
            let params = json!({
                "limit": 50,
                "refresh": false,
                "query": "",
                "folder_role": FOLDERS[0].role,
                "scope": "folder",
            });
            if let Ok(result) = self.core.call("messages.unifiedRecent", params).await {
                self.show_badges(seq, since, &result["folder_unreads"]);
            }
        });
    }

    /// Whether the reading pane is on screen: in the mail view, or beside
    /// the board when a conversation is open there.
    fn reader_shown(&self) -> bool {
        match self.views.visible_child_name().as_deref() {
            Some("mail") => true,
            Some("board") => self.board.shows_reader(),
            _ => false,
        }
    }

    /// Show the next tab (or the previous one), going round at the ends.
    fn step_tab(&self, step: i32) {
        let count = self.tabs.n_pages();
        if !self.reader_shown() || count < 2 {
            return;
        }
        let at = self
            .tabs
            .selected_page()
            .map_or(0, |page| self.tabs.page_position(&page));
        let next = (at + step).rem_euclid(count);
        self.tabs.set_selected_page(&self.tabs.nth_page(next));
        self.inner.set_show_content(true);
    }

    /// Put a conversation in the preview tab, or in a new tab of its own.
    fn show(
        self: &Rc<Self>,
        thread_id: &str,
        content: &impl IsA<gtk::Widget>,
        title: &str,
        icon: &str,
        target: Target,
    ) {
        // Kept in a tab while it loaded, by an earlier open of it: shown
        // there, never twice.
        if let Some(page) = self.preview.kept(&self.tabs, thread_id) {
            self.settle(thread_id);
            self.preview.drop_pending(thread_id);
            self.tabs.set_selected_page(&page);
            self.reveal_reader();
            return;
        }
        let content = content.clone().upcast::<gtk::Widget>();
        let page = match target {
            Target::Current => {
                // A reply begun in the conversation it takes the place of.
                if let Some(page) = self.preview.page() {
                    self.leave_writing(&page.child());
                }
                let (page, kept) = self.preview.show(&self.tabs, thread_id, content);
                if kept {
                    self.settle(thread_id);
                }
                page
            }
            Target::NewTab => {
                // Kept in a tab now: a pick of it still loading, or a double
                // click on it, has nothing left to do.
                self.settle(thread_id);
                self.preview.drop_pending(thread_id);
                self.preview.open(&self.tabs, thread_id, content)
            }
        };
        page.set_title(title);
        page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon)));
        self.set_tab_tooltip(&page);
        self.reveal_reader();
        self.mark_preview_tab();
    }

    /// A tab's title, and for the preview tab the hint that it follows the
    /// list, which mark_preview_tab goes by.
    fn set_tab_tooltip(&self, page: &adw::TabPage) {
        let title = glib::markup_escape_text(&page.title());
        if self.preview.page().as_ref() == Some(page) {
            page.set_tooltip(&format!("{title}\n{PREVIEW_HINT}"));
        } else {
            page.set_tooltip(&title);
        }
    }

    /// Keep the conversation a double click picked: its following tab becomes
    /// a kept one, now or as soon as the conversation has loaded.
    fn keep_thread(&self, thread_id: &str) {
        if !self.prefs.tabs() {
            return;
        }
        if let Some(page) = self.preview.keep_thread(&self.tabs, thread_id) {
            self.kept(&page);
        }
    }

    /// Turn the following tab into a kept one: it stays as it is, and the next
    /// pick in a list opens a new following tab.
    pub fn keep_current(&self) {
        match self.preview.keep() {
            Some(page) => self.kept(&page),
            None => *self.open_thread_id.borrow_mut() = None,
        }
    }

    fn kept(&self, page: &adw::TabPage) {
        self.settle(&page.keyword().unwrap_or_default());
        self.set_tab_tooltip(page);
        self.mark_preview_tab();
    }

    /// Whether a conversation that has just loaded is still to be shown: the
    /// pane was not closed with Esc meanwhile, it wasn't deleted, and a pick for
    /// the preview tab was not overtaken by another.
    pub fn still_wanted(&self, thread_id: &str, target: Target, opened: u64) -> bool {
        self.pane_closes.get() == opened
            && !self.board.marks.is_leaving(thread_id)
            && (target == Target::NewTab
                || self.open_thread_id.borrow().as_deref() == Some(thread_id))
    }

    /// Going elsewhere, nothing still loading brings its view back.
    pub fn drop_loading(&self) {
        self.pane_closes.set(self.pane_closes.get() + 1);
        let shown = self.preview.page().and_then(|page| page.keyword());
        if self.open_thread_id.borrow().as_deref() != shown.as_deref() {
            self.drop_pick();
        }
    }

    /// Forget the pick being loaded, and a double click on it.
    fn drop_pick(&self) {
        if let Some(thread_id) = self.open_thread_id.take() {
            self.preview.drop_pending(&thread_id);
        }
    }

    /// Forget the pick being loaded once `thread_id` is shown for good, but
    /// not a later pick still on its way.
    fn settle(&self, thread_id: &str) {
        let mut open = self.open_thread_id.borrow_mut();
        if open.as_deref() == Some(thread_id) {
            *open = None;
        }
    }

    /// Whether `widget` is shown in the following tab.
    pub fn in_current_tab(&self, widget: &impl IsA<gtk::Widget>) -> bool {
        self.preview
            .page()
            .is_some_and(|page| widget.is_ancestor(&page.child()))
    }

    /// The tabs show while there are any, but for a single one of who would
    /// rather have none: then what it holds has a button to close it.
    pub fn follow_tabs(&self) {
        let open = self.tabs.n_pages();
        self.tab_bar
            .set_visible(open > 1 || (open == 1 && self.prefs.tabs()));
    }

    /// Closes the tab it is in, while the tab bar doesn't, as in Meron. What
    /// it is in may also be shown outside the tabs: there it isn't.
    pub fn close_button(self: &Rc<Self>) -> gtk::Button {
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(t("chat.closeConversation"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        self.show_without_tabs(&close);
        let w = Rc::downgrade(self);
        close.connect_clicked(move |_| {
            if let Some(w) = w.upgrade()
                && let Some(page) = w.tabs.selected_page()
            {
                w.tabs.close_page(&page);
            }
        });
        close
    }

    /// Shows `widget` where it is in a tab and the tab bar is hidden.
    fn show_without_tabs(&self, widget: &impl IsA<gtk::Widget>) {
        let widget = widget.upcast_ref::<gtk::Widget>();
        let (tabs, bar) = (self.tabs.downgrade(), self.tab_bar.downgrade());
        let follow = move |widget: &gtk::Widget| {
            if let (Some(tabs), Some(bar)) = (tabs.upgrade(), bar.upgrade()) {
                widget.set_visible(!bar.get_visible() && widget.is_ancestor(&tabs));
            }
        };
        follow(widget);
        widget.connect_root_notify(follow.clone());
        // Goes with the widget, which the bar outlives.
        self.tab_bar.connect_closure(
            "notify::visible",
            false,
            glib::closure_local!(
                #[watch]
                widget,
                move |_: adw::TabBar, _: glib::ParamSpec| follow(widget)
            ),
        );
    }

    /// A head for what is in a tab and has none of its own: its title and the
    /// button closing it, while the tab bar shows neither.
    pub fn tab_head(self: &Rc<Self>, title: &str) -> gtk::Box {
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        head.add_css_class("chat-head");
        head.append(&self.close_button());
        head.append(&label(title, &["heading"]));
        self.show_without_tabs(&head);
        head
    }

    /// Set the following tab's title in italics. The tab bar offers no style
    /// per tab, so its tab is found by the hint in its tooltip.
    fn mark_preview_tab(&self) {
        let bar = self.tab_bar.clone();
        glib::idle_add_local_once(move || {
            let mut stack = vec![bar.upcast::<gtk::Widget>()];
            while let Some(widget) = stack.pop() {
                if widget.css_name() == "tab" {
                    let preview = widget
                        .tooltip_markup()
                        .is_some_and(|tip| tip.ends_with(PREVIEW_HINT.t()));
                    if preview {
                        widget.add_css_class("preview");
                    } else {
                        widget.remove_css_class("preview");
                    }
                    continue;
                }
                let mut child = widget.first_child();
                while let Some(next) = child {
                    child = next.next_sibling();
                    stack.push(next);
                }
            }
        });
    }

    fn open_tab(
        self: &Rc<Self>,
        content: &impl IsA<gtk::Widget>,
        title: &str,
        icon: &str,
    ) -> adw::TabPage {
        let page = self.tabs.append(content);
        page.set_title(title);
        page.set_tooltip(&glib::markup_escape_text(title));
        page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon)));
        self.tabs.set_selected_page(&page);
        self.reveal_reader();
        page
    }

    /// A tab that gets content is always seen: the calendar makes way for the
    /// view it replaced, the chats for the mail, and on the board the reading
    /// pane opens.
    fn reveal_reader(self: &Rc<Self>) {
        if self.on_calendar() {
            self.leave_full_calendar();
        }
        if self.on_chats() {
            self.show_board(false);
        }
        self.inner.set_show_content(true);
        self.board.show_reader(true);
    }

    /// Show the main window as something is asked for, in a window beside it,
    /// that opens here: it may be behind that one, or hidden. Not once it has
    /// loaded: the user may have gone elsewhere, or closed it.
    pub fn come_forward(&self) {
        if !self.window.is_visible() || self.beside.front().is_some() {
            self.window.present();
        }
    }

    /// One post as a card: who wrote it and when, its title, and its text,
    /// a long one folded as in a mail conversation. As in Meron, the post
    /// opens by itself in a tab, and its page in the browser.
    fn post_card(self: Rc<Self>, post: &Value, bodies: &Rc<fold::Bodies>) -> gtk::Box {
        let (author, title) = split_author(&str_of(post, "subject"));
        let author = if author.is_empty() {
            str_of(post, "from_addr")
        } else {
            author
        };

        let avatar = crate::avatar::new(36, Some(&author), true);
        let sender = label(&author, &["sender"]);
        let date = label(
            &long_date(post["date"].as_i64().unwrap_or(0)),
            &["caption", "dim-label"],
        );
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        head.append(&avatar);
        let who = gtk::Box::new(gtk::Orientation::Vertical, 0);
        who.set_valign(gtk::Align::Center);
        who.set_hexpand(true);
        who.append(&sender);
        who.append(&label(
            &str_of(post, "from_addr"),
            &["caption", "dim-label"],
        ));
        head.append(&who);
        head.append(&date);

        let read = gtk::Button::from_icon_name("tab-new-symbolic");
        read.set_tooltip_text(Some(t("threads.actions.openInNewTab")));
        read.add_css_class("flat");
        read.add_css_class("circular");
        read.set_valign(gtk::Align::Center);
        let this = self.clone();
        let full = post.clone();
        let tab_title = title.clone();
        read.connect_clicked(move |_| {
            let view = gtk::Box::new(gtk::Orientation::Vertical, 0);
            view.append(&this.tab_head(&tab_title));
            let session = this.mail_session(&str_of(&full, "account_id"));
            view.append(&post_view(&full, &session));
            this.open_tab(&view, &tab_title, "text-x-generic-symbolic");
        });
        head.append(&read);
        let link = str_of(post, "link");
        if !link.is_empty() {
            let browser = gtk::Button::from_icon_name("web-browser-symbolic");
            browser.set_tooltip_text(Some(t("chats.openBrowser")));
            browser.add_css_class("flat");
            browser.add_css_class("circular");
            browser.set_valign(gtk::Align::Center);
            let window = self.window.clone();
            browser.connect_clicked(move |_| open_uri(&window, &link));
            head.append(&browser);
        }

        let heading = gtk::Label::builder()
            .label(&title)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["title-3"])
            .build();
        let (fold, body) = fold::FoldBox::new(&str_of(post, "id"), bodies);
        fold.fill_width();
        reader::plain_body(post, &fold, None);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
        card.add_css_class("card");
        card.add_css_class("message-card");
        card.append(&head);
        card.append(&heading);
        card.append(&body);
        card
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Load {
    /// Show what is stored, with a spinner meanwhile.
    Show,
    /// Ask the core to fetch from the servers first; the list stays up.
    Fetch,
    /// Redraw from what is stored, without a spinner.
    Quiet,
    /// Read on at the end of the list.
    More,
}

fn placeholder() -> adw::StatusPage {
    adw::StatusPage::builder()
        .icon_name("meron-mail-read-symbolic")
        .title(t("empty.noConversationSelected"))
        .build()
}

/// One post in full, rendered by WebKitGTK. Links open in the default browser.
fn post_view(post: &Value, session: &webkit::NetworkSession) -> webkit::WebView {
    let web = webkit::WebView::builder().network_session(session).build();
    web.set_vexpand(true);
    if let Some(settings) = WebViewExt::settings(&web) {
        settings.set_enable_javascript(false);
    }
    let link = str_of(post, "link");
    web.load_html(
        &str_of(post, "body_html"),
        (!link.is_empty()).then_some(link.as_str()),
    );
    open_links_outside(&web);
    reader::show_where_links_go(&web);
    web
}

/// Links clicked in a web view open in the default browser, never inside it.
fn open_links_outside(web: &webkit::WebView) {
    web.connect_decide_policy(|web, decision, kind| {
        if kind != webkit::PolicyDecisionType::NavigationAction {
            return false;
        }
        let Some(navigation) = decision.downcast_ref::<webkit::NavigationPolicyDecision>() else {
            return false;
        };
        let Some(action) = navigation.navigation_action() else {
            return false;
        };
        if action.navigation_type() != webkit::NavigationType::LinkClicked {
            return false;
        }
        if let Some(uri) = action.request().and_then(|request| request.uri())
            && let Some(window) = web.root().and_downcast::<gtk::Window>()
        {
            open_uri(&window, &uri);
        }
        decision.ignore();
        true
    });
}

fn open_uri(window: &impl IsA<gtk::Window>, uri: &str) {
    gtk::UriLauncher::new(uri).launch(Some(window), None::<&gtk::gio::Cancellable>, |_| {});
}

thread_local!(static TOOLS: RefCell<Vec<(&'static str, glib::WeakRef<gtk::ToggleButton>)>> =
    const { RefCell::new(Vec::new()) });

/// Show the header buttons of a side panel, or not.
pub fn offer_tool(panel: &str, offered: bool) {
    TOOLS.with_borrow_mut(|tools| {
        tools.retain(|(_, button)| button.upgrade().is_some());
        for (_, button) in tools.iter().filter(|(of, _)| *of == panel) {
            if let Some(button) = button.upgrade() {
                button.set_visible(offered);
            }
        }
    });
}

/// The buttons at the top right, as in Meron: Contacts, the calendar and
/// Tasks each show or hide the side panel, then the main menu.
/// The side panels, each with its icon and title.
fn panel_names() -> [(&'static str, &'static str, &'static str); 3] {
    [
        ("system-users-symbolic", t("contacts.title"), "contacts"),
        (
            "x-office-calendar-symbolic",
            t("calendar.title"),
            "calendar",
        ),
        ("checkbox-checked-symbolic", t("tasks.title"), "tasks"),
    ]
}

/// Whether a panel's button is offered, but not shown for want of room.
fn lacks_room(panel: &str) -> bool {
    TOOLS.with_borrow(|tools| {
        tools
            .iter()
            .filter(|(of, _)| *of == panel)
            .filter_map(|(_, button)| button.upgrade())
            .any(|button| button.get_visible() && !button.is_visible())
    })
}

fn tools() -> gtk::Box {
    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    tools.set_valign(gtk::Align::Center);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    tools.append(&buttons);
    for (icon, tooltip, panel) in panel_names() {
        let button = gtk::ToggleButton::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .build();
        button.add_css_class("flat");
        button.set_action_name(Some("win.panel"));
        button.set_action_target_value(Some(&panel.to_variant()));
        TOOLS.with_borrow_mut(|tools| tools.push((panel, button.downgrade())));
        buttons.append(&button);
    }
    let menu_button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text(t("common.more"))
        .primary(true)
        .build();
    menu_button.add_css_class("flat");
    // Made as it opens, with the shortcuts as they are set then.
    menus::made_as_it_opens(&menu_button, main_menu);
    tools.append(&menu_button);
    tools
}

/// Meron's quick menu, the GNOME way: what to add or open, then the app's
/// own entries at the bottom.
/// The mail list and the reading pane share a divider that can be dragged to
/// give either more room, as in Meron. libadwaita's split view has no such
/// handle, so a thin one sits over the edge between them; it fixes the list's
/// width where it is let go. Folded into one pane, there is nothing to drag.
fn resizable(split: &adw::NavigationSplitView, list: &adw::NavigationPage) -> gtk::Overlay {
    const GRIP: i32 = 8;
    const SHADOW: i32 = 6;
    const LIST_RANGE: (f64, f64) = (260.0, 720.0);
    const READER_MIN: f64 = 360.0;
    let handle = gtk::Box::builder().width_request(GRIP).build();
    handle.set_cursor_from_name(Some("col-resize"));
    split
        .bind_property("collapsed", &handle, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    // The shadow the conversation casts onto the list, as in Meron.
    let shadow = gtk::Box::builder().can_target(false).build();
    shadow.add_css_class("list-shadow");
    handle
        .bind_property("visible", &shadow, "visible")
        .sync_create()
        .build();
    let overlay = gtk::Overlay::builder().child(split).build();
    overlay.add_overlay(&shadow);
    overlay.add_overlay(&handle);
    // The list is on the right where the language runs that way.
    let edge_at = |over: &gtk::Overlay, list: &adw::NavigationPage| match over.direction() {
        gtk::TextDirection::Rtl => over.width() - list.width(),
        _ => list.width(),
    };
    let edge = list.clone();
    overlay.connect_get_child_position(move |overlay, widget| {
        let at = edge_at(overlay, &edge);
        let (x, width) = if widget != shadow.upcast_ref::<gtk::Widget>() {
            (at - GRIP / 2, GRIP)
        } else if overlay.direction() == gtk::TextDirection::Rtl {
            (at, SHADOW)
        } else {
            (at - SHADOW, SHADOW)
        };
        Some(gtk::gdk::Rectangle::new(x, 0, width, overlay.height()))
    });

    // On the overlay, which stays put while the edge moves with the drag.
    let drag = gtk::GestureDrag::new();
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    let start = std::rc::Rc::new(std::cell::Cell::new(0.0));
    let (from, grip, list) = (start.clone(), handle.clone(), list.clone());
    let over = overlay.downgrade();
    drag.connect_drag_begin(move |gesture, x, _| {
        let Some(over) = over.upgrade() else { return };
        let edge = edge_at(&over, &list) as f64;
        if !grip.is_visible() || (x - edge).abs() > GRIP as f64 {
            gesture.set_state(gtk::EventSequenceState::Denied);
            return;
        }
        gesture.set_state(gtk::EventSequenceState::Claimed);
        from.set(list.width() as f64);
    });
    let split = split.clone();
    drag.connect_drag_update(move |_, dx, _| {
        let room = split.width() as f64 - READER_MIN;
        let dx = match split.direction() {
            gtk::TextDirection::Rtl => -dx,
            _ => dx,
        };
        let width =
            (start.get() + dx).clamp(LIST_RANGE.0, LIST_RANGE.1.min(room).max(LIST_RANGE.0));
        split.set_min_sidebar_width(width);
        split.set_max_sidebar_width(width);
    });
    overlay.add_controller(drag);
    overlay
}

/// The last line of the following tab's tooltip.
const PREVIEW_HINT: Msg = msg("chat.previewTabHint");

/// Call `then` with the index of a row double-clicked in `list`.
pub fn on_double_click(list: &gtk::ListBox, then: impl Fn(usize) + 'static) {
    let click = gtk::GestureClick::new();
    let rows = list.downgrade();
    click.connect_pressed(move |_, presses, _, y| {
        if presses == 2
            && let Some(rows) = rows.upgrade()
            && let Some(row) = rows.row_at_y(y as i32)
        {
            then(row.index() as usize);
        }
    });
    list.add_controller(click);
}

/// What Meron's other apps are packaged as.
fn packaged() -> Value {
    let info: Value = serde_json::from_str(include_str!(concat!(
        env!("MERON_DIR"),
        "/desktop/wails.json"
    )))
    .expect("wails.json is valid JSON");
    info["info"].clone()
}

fn app_version() -> String {
    str_of(&packaged(), "productVersion")
}

/// The About dialog, filled from the same metadata as Meron's other apps:
/// the AppStream file the Linux packages ship (name, developer, version,
/// license, links and the release's notes), the tagline in
/// desktop/wails.json, and the source and donation links the core keeps for
/// every app, labeled as in the English translation.
fn about_dialog() -> adw::AboutDialog {
    let info = packaged();
    let about = adw::AboutDialog::from_appdata(
        "/jp/nonbili/meron/metainfo.xml",
        info["productVersion"].as_str(),
    );
    // Not the name in the metadata, which is the desktop app's.
    about.set_application_icon(ICON_NAME);
    // This app's own version, and the Meron it was built with, whose release
    // notes are shown.
    about.set_version(&format!(
        "{} (Meron {})",
        env!("CARGO_PKG_VERSION"),
        app_version()
    ));
    about.set_comments("Messages that spark joy");
    let constants: Value = serde_json::from_str(include_str!(concat!(
        env!("MERON_DIR"),
        "/meron-core/src/app/constants.json"
    )))
    .expect("constants.json is valid JSON");
    about.add_link(t("about.sourceCode"), &str_of(&constants, "source_url"));
    for link in constants["donate"].as_array().into_iter().flatten() {
        let id = str_of(link, "id");
        let label = match id.as_str() {
            "githubSponsors" => t("about.githubSponsors"),
            "liberapay" => t("about.liberapay"),
            "paypal" => t("about.paypal"),
            "stripe" => t("about.stripe"),
            other => other,
        };
        about.add_link(
            &format!("{} ({label})", t("about.donate")),
            &str_of(link, "url"),
        );
    }
    about
}

/// The app's own menu, named and ordered as Meron's.
fn main_menu(window: &gtk::ApplicationWindow) -> menus::Groups {
    let item = |icon: &'static str, text: &str, action: &str| {
        menus::Item::act(window, icon, text, &format!("win.{action}"), None)
    };
    let main = vec![
        item("system-search-symbolic", t("palette.label"), "palette"),
        item("document-open-symbolic", t("eml.open"), "open-eml"),
        item(
            "list-add-symbolic",
            t("accounts.actions.addAccount"),
            "add-account",
        ),
        item("meron-smart-folder-symbolic", t("views.add"), "new-view"),
        item(
            "meron-board-symbolic",
            t("kanban.actions.addBoard"),
            "new-board",
        ),
        item(
            "view-refresh-symbolic",
            t("threads.actions.syncMailbox"),
            "sync",
        ),
        item("emblem-system-symbolic", t("settings.label"), "preferences"),
        item("help-about-symbolic", t("about.title"), "about"),
    ];
    // Not in Meron's menu.
    let mut own = vec![item(
        "input-keyboard-symbolic",
        t("shortcuts.title"),
        "shortcuts",
    )];
    // Left out where the app has no say in its updates (see wire_updates).
    if window.lookup_action("updates").is_some() {
        own.push(item(
            "software-update-available-symbolic",
            t("updates.checkForUpdates"),
            "updates",
        ));
    }
    own.push(item(
        "application-exit-symbolic",
        t("store.newer.quit"),
        "quit",
    ));
    let panels: Vec<menus::Item> = panel_names()
        .into_iter()
        .filter(|(_, _, panel)| lacks_room(panel))
        .map(|(icon, title, panel)| {
            menus::Item::act(window, icon, title, "win.panel", Some(panel.to_variant()))
        })
        .collect();
    let mut groups = vec![main, own];
    if !panels.is_empty() {
        groups.insert(0, panels);
    }
    groups
}

/// A mailbox in the icon strip: just its icon, the name as tooltip, and the
/// unread count as a badge on the corner. A line parts it from those of
/// another `group`.
fn mailbox_row(
    icon: &impl IsA<gtk::Widget>,
    title: &str,
    unread: u64,
    group: &str,
) -> gtk::ListBoxRow {
    tile_row(&frame::tile(icon), title, unread, group)
}

/// The same for an account, marked with its chat service, if it is of one,
/// and when nothing comes from it.
fn account_row(
    avatar: &adw::Avatar,
    title: &str,
    unread: u64,
    service: Option<&str>,
    away: Option<frame::Away>,
) -> gtk::ListBoxRow {
    let tile = frame::tile(avatar);
    if let Some(service) = service {
        frame::mark_service(&tile, accounts::service_icon(service));
    }
    if let Some(away) = away {
        away.mark(&tile, service.is_some());
    }
    let row = tile_row(&tile, title, unread, "accounts");
    if let Some(away) = away {
        let tooltip = row.tooltip_text().unwrap_or_default();
        row.set_tooltip_text(Some(&format!("{tooltip} — {}", away.says())));
    }
    row
}

fn tile_row(tile: &gtk::Overlay, title: &str, unread: u64, group: &str) -> gtk::ListBoxRow {
    if unread > 0 {
        let badge = frame::badge();
        badge.set_label(&if unread > 99 {
            "99+".to_string()
        } else {
            unread.to_string()
        });
        tile.add_overlay(&badge);
    }
    gtk::ListBoxRow::builder()
        .name(group)
        .child(&frame::rail_item(tile))
        .tooltip_text(title)
        .build()
}

/// `params` with one more field.
fn with_param(mut params: Value, key: &str, value: Value) -> Value {
    params[key] = value;
    params
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    for class in classes {
        label.add_css_class(class);
    }
    label
}

fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(child)
        .build()
}

/// The list as `now` has it, with the conversation `open` where `before` had
/// it, should it be gone: it no longer is what `filter` lets through.
fn keeping(before: &[Value], mut now: Vec<Value>, open: &str, filter: board::Filter) -> Vec<Value> {
    let is_open = |thread: &Value| str_of(thread, "thread_id") == open;
    if !now.iter().any(is_open)
        && let Some(at) = before.iter().position(is_open)
    {
        let mut thread = before[at].clone();
        match filter {
            board::Filter::Unread => thread["unread_count"] = json!(0),
            board::Filter::Starred => {
                thread["starred"] = json!(false);
                thread["has_starred_items"] = json!(false);
            }
            board::Filter::All => {}
        }
        now.insert(at.min(now.len()), thread);
    }
    now
}

/// The button beside the list's title: which conversations it shows.
fn list_filter_button() -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .icon_name("view-more-horizontal-symbolic")
        .tooltip_text(t("crypto.peers.filter"))
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .margin_end(6)
        .build()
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

/// What a row or card shows, whatever it is of (see `card_row`).
pub struct Card {
    pub avatar: adw::Avatar,
    /// The name, and what stands beside it.
    pub who: gtk::Box,
    /// In seconds; 0 for none.
    pub date: i64,
    pub unread: bool,
    /// What is below the name.
    pub lines: Vec<gtk::Widget>,
    /// The title in full, as the row may cut it short.
    pub tooltip: String,
}

/// Whether a thread is a feed, or all of an account's feeds as one.
fn is_feed_thread(thread: &Value) -> bool {
    // Mail has no such field; all feeds as one have it empty.
    thread["feed_url"].is_string()
}

/// Whom a thread is with, or the feed it is.
fn thread_name(thread: &Value) -> String {
    if thread["all_feeds"] == true {
        return t("feeds.allArticles").to_string();
    }
    let name = str_of(thread, "from_name");
    if name.is_empty() {
        str_of(thread, "from_addr")
    } else {
        name
    }
}

/// Whether an account is an RSS account, which has feeds instead of folders.
fn is_feeds(account: &Value) -> bool {
    str_of(account, "provider") == "rss"
}

fn notifies_by_freedesktop() -> bool {
    std::env::var("GNOTIFICATION_BACKEND").as_deref() == Ok("freedesktop")
}

/// Whether a desktop entry for this app is installed where the shell looks.
fn has_desktop_entry() -> bool {
    let file = format!("applications/{APP_ID}.desktop");
    let mut dirs = vec![glib::user_data_dir()];
    dirs.extend(glib::system_data_dirs());
    dirs.iter().any(|dir| dir.join(&file).is_file())
}

fn str_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Planet-style titles name the author first: "Matthew Garrett: What do we do
/// with keys?" gives ("Matthew Garrett", "What do we do with keys?").
fn split_author(subject: &str) -> (String, String) {
    match subject.split_once(": ") {
        Some((author, title)) if author.split_whitespace().count() <= 4 => {
            (author.to_string(), title.to_string())
        }
        _ => (String::new(), subject.to_string()),
    }
}

/// "14:05" today, "Mon" this week, "3 Dec" this year, else "3 Dec 2025".
fn short_date(unix: i64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let Some(when) = Local.timestamp_opt(unix, 0).single() else {
        return String::new();
    };
    let now = Local::now();
    let days = (now.date_naive() - when.date_naive()).num_days();
    if days == 0 {
        region::time(when.time())
    } else if (1..7).contains(&days) {
        date(when, "%a")
    } else if when.year() == now.year() {
        date(when, "%-d %b")
    } else {
        date(when, "%-d %b %Y")
    }
}

/// "Sat, 5 Dec, 14:05".
fn long_date(unix: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_opt(unix, 0)
        .single()
        .map(|when| date(when, "%a, %-d %b, %H:%M"))
        .unwrap_or_default()
}
