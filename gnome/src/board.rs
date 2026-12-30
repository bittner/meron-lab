//! The kanban board, as in Meron: one column per folder (unified, or of one
//! account), threads as cards, and the conversation opening beside the board
//! in the same tabbed reading pane the mail view uses.

use super::boards::{Card, ColumnSpec, Dropped, columns, dropped, one_line};
use super::chat_sources::{Source, space_of};
use super::i18n::{because, plain, t};
use super::marks::{Mark, Marks, Stored};
use super::menus::{self, Item};
use super::more::Pager;
use super::web_columns::Placed;
use super::{
    FOLDER_FILTER_FROM, FOLDERS, Load, Target, Window, ask, folders, is_feeds, label, str_of,
    unified_title,
};
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

pub struct Column {
    spec: ColumnSpec,
    widget: gtk::Box,
    avatar: adw::Avatar,
    /// Which service the chats of a column of them are on.
    service: gtk::Image,
    pub title: gtk::Label,
    /// The button its name is in, for the account's other folders.
    pub switch: Option<gtk::MenuButton>,
    list: gtk::ListBox,
    count: gtk::Label,
    /// The unread mail of its folder by account, as stored, and when that was
    /// asked for. None where it doesn't show all of a folder.
    counted: RefCell<Option<BTreeMap<String, (u64, u64)>>>,
    /// `threads` without what is being marked.
    stored: RefCell<Stored>,
    pager: Rc<Pager>,
    /// The search, filter and "Has Attachment" it was last read with.
    asked: RefCell<Option<(String, Filter, bool)>>,
    menu: gtk::MenuButton,
    threads: RefCell<Vec<Value>>,
    minimized: Rc<Cell<bool>>,
    /// Minimizes it, or widens it again.
    turn: OnceCell<Rc<dyn Fn(bool)>>,
    /// Loads started, and the latest one shown, so a slow load doesn't put
    /// older mail back over newer.
    loads_started: Cell<u64>,
    load_shown: Cell<u64>,
    /// The last that asked the servers.
    fetch_started: Cell<u64>,
    /// It shows what the servers found of the words typed, which may not be
    /// stored.
    live: Cell<bool>,
    /// Asked of the server once, when it was never fetched.
    fetched: Cell<bool>,
}

impl Column {
    /// Widen it if it is minimized: what a search finds in it would be hidden.
    fn widen(&self) {
        if let Some(turn) = self.turn.get().filter(|_| self.minimized.get()) {
            turn(false);
        }
    }
}

impl Filter {
    /// As the core takes it.
    pub fn name(self) -> &'static str {
        match self {
            Filter::All => "",
            Filter::Unread => "unread",
            Filter::Starred => "starred",
        }
    }

    pub fn named(name: &str) -> Filter {
        match name {
            "unread" => Filter::Unread,
            "starred" => Filter::Starred,
            _ => Filter::All,
        }
    }

    /// Whether `thread` is one of those.
    pub fn passes(self, thread: &Value) -> bool {
        match self {
            Filter::All => true,
            Filter::Unread => thread["unread_count"].as_u64().unwrap_or(0) > 0,
            Filter::Starred => thread["starred"] == true || thread["has_starred_items"] == true,
        }
    }
}

/// A saved search narrowed by what is typed. The core reads each side of a
/// line starting with AND as a search of its own, so nothing left open in the
/// saved one reaches into the other.
fn narrowed(saved: Option<&str>, typed: &str) -> String {
    let typed = typed.trim();
    let Some(saved) = saved else {
        return typed.to_string();
    };
    // A leading OR would be a stray word there.
    let mut extra = typed;
    while let Some(rest) = extra.strip_prefix("OR") {
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            break;
        }
        extra = rest.trim_start();
    }
    if extra.is_empty() {
        saved.to_string()
    } else {
        format!("{saved}\nAND {extra}")
    }
}

/// The call that reads a column, and its parameters.
fn reading(
    spec: &ColumnSpec,
    query: &str,
    filter: &str,
    attachments: bool,
) -> (&'static str, Value) {
    let mut params = json!({
        "limit": super::more::PAGE,
        "query": query,
        "filter": filter,
        "attachments": attachments,
    });
    if spec.starred() {
        return ("mail.starredItems", params);
    }
    if spec.unified() {
        params["folder_role"] = json!(spec.folder.to_lowercase());
        return ("messages.unifiedRecent", params);
    }
    params["account"] = json!(spec.account);
    params["folder"] = json!(spec.folder);
    params["group"] = json!(true);
    ("messages.recent", params)
}

/// Whether a column `carried` wide, held at `x` over another `width` wide,
/// has gone far enough to change places with it. `onward` when it comes from
/// before that one. Of unlike widths, the pointer may still be over the other
/// one then, but not where it would send them back.
fn passes(onward: bool, x: f64, width: f64, carried: f64) -> bool {
    if onward {
        x >= (width - carried).min(width / 2.0)
    } else {
        x <= carried.max(width / 2.0)
    }
}

/// All of an account's feeds as one count nothing: its feeds do.
fn unread_in(threads: &[Value]) -> u64 {
    let each = threads.iter().filter(|thread| thread["all_feeds"] != true);
    each.filter_map(|thread| thread["unread_count"].as_u64())
        .sum()
}

/// The accounts whose mail was to be marked read and wasn't, and why: one may
/// fail while the rest go on.
fn refused(result: &Value) -> Vec<(String, String)> {
    let failures = result["failures"].as_array().into_iter().flatten();
    failures
        .map(|one| (str_of(one, "account_id"), str_of(one, "message")))
        .collect()
}

/// What a column says when it lists nothing.
fn nothing_here(says: &str) -> gtk::Label {
    let empty = label(says, &["dim-label"]);
    empty.set_xalign(0.5);
    empty.set_justify(gtk::Justification::Center);
    empty.set_wrap(true);
    empty.set_ellipsize(gtk::pango::EllipsizeMode::None);
    empty.set_margin_top(24);
    empty.set_margin_bottom(24);
    empty
}

/// Column widths, as in Meron: its default, its limits, and the menu's step.
const COLUMN_WIDTH: i32 = 360;
/// The least a conversation beside the columns gets.
const READER_WIDTH: i32 = 360;
const COLUMN_WIDTH_RANGE: (i32, i32) = (240, 700);
const COLUMN_WIDTH_STEP: i32 = 20;
/// The room around the columns (see `.board-columns` in style.rs).
const COLUMNS_MARGIN: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    All,
    Unread,
    Starred,
}

impl Column {
    /// Whether it was last read with something that leaves out unread mail.
    fn is_narrowed(&self) -> bool {
        self.asked
            .borrow()
            .as_ref()
            .is_some_and(|(query, filter, attachments)| {
                !query.is_empty() || *filter == Filter::Starred || *attachments
            })
    }
}

/// What a column's own menu has it show, over the board's filters.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct OwnFilter {
    filter: Option<Filter>,
    attachments: Option<bool>,
}

/// The filters after columns moved, each given as it was and as it is now. One
/// it was before may be on another board still.
fn moved_filters(
    own: &HashMap<ColumnSpec, OwnFilter>,
    moved: &[(ColumnSpec, ColumnSpec)],
) -> HashMap<ColumnSpec, OwnFilter> {
    let mut now = own.clone();
    for (from, to) in moved {
        match own.get(from) {
            Some(filter) => now.insert(to.clone(), *filter),
            // Left from when a column was here before.
            None => now.remove(to),
        };
    }
    now
}

pub struct Board {
    /// The board's title row, over all that is under it.
    pub root: gtk::Box,
    /// The columns, and the conversation open beside them.
    split: gtk::Paned,
    /// Whether the divider has had its first place; after that it stays
    /// where the user drags it.
    placed: Cell<bool>,
    pub reader_slot: adw::Bin,
    pub search: gtk::SearchEntry,
    /// The search with its options, and the one column it is limited to, if
    /// any ("Search in" among the options).
    pub search_field: super::search::SearchField,
    search_column: RefCell<Option<Rc<Column>>>,
    search_chip: super::search::Chip,
    scope_choice: gtk::DropDown,
    columns_box: gtk::Box,
    name: gtk::Label,
    tile: gtk::Stack,
    picture: adw::Avatar,
    /// The board's background, behind its columns.
    behind: gtk::Overlay,
    single: Cell<bool>,
    /// From a conversation to the columns it hides.
    pub back: gtk::Button,
    /// The user's boards as stored, whether any were, and the one shown.
    pub boards: RefCell<Vec<Value>>,
    pub stored: Cell<bool>,
    pub shown: RefCell<String>,
    /// Changes kept so far, so settings read before one don't undo it.
    pub saves: Cell<u64>,
    pub minimized: RefCell<serde_json::Map<String, Value>>,
    /// Each account's folders, and the unread mail on the boards that count
    /// it.
    pub listed: RefCell<BTreeMap<String, Vec<Value>>>,
    /// When they were asked for, as `marks` has the time.
    pub listed_at: Cell<u64>,
    pub unreads: RefCell<BTreeMap<String, u64>>,
    /// The boards or accounts changed while no board was shown.
    pub stale: Cell<bool>,
    /// How many times they were counted, for a count to know it is the last.
    pub counts: Cell<u64>,
    /// What is being marked, shown so before the servers agree.
    pub marks: Marks,
    /// Whether to search again once no mail is on its way out of a folder.
    search_stale: Cell<bool>,
    /// The card being dragged and the column it is from, and whether the
    /// columns wait for it to land before they are drawn again.
    carried: RefCell<Option<(Rc<Column>, Card)>>,
    /// The column being dragged, and the board's columns as they were before.
    moving: RefCell<Option<(gtk::Box, Vec<gtk::Box>)>>,
    redraw: Cell<bool>,
    lock_scroll: Cell<bool>,
    lock_action: gio::SimpleAction,
    /// Whether the columns share the window's width, all as wide.
    fitted: Cell<bool>,
    /// Those columns: one may need more room than others, and all get as much.
    sharing: gtk::SizeGroup,
    fit_action: gio::SimpleAction,
    /// The folders the core watches for the columns on screen.
    watched: RefCell<Vec<(String, String)>>,
    add_button: gtk::MenuButton,
    /// Where the "+" is, at the end of the columns.
    add_slot: gtk::Box,
    /// The "+" button's, lent to the board's menu button while that is hidden.
    add_popover: gtk::Popover,
    add_list: gtk::ListBox,
    add_filter: gtk::SearchEntry,
    add_web: gtk::Button,
    /// What each row of `add_list` adds; None for section headings.
    add_choices: RefCell<Vec<Option<ColumnSpec>>>,
    pub filters: [gtk::ToggleButton; 3],
    columns: RefCell<Vec<Rc<Column>>>,
    pub web: super::web_columns::WebColumns,
    filter: Cell<Filter>,
    /// The columns' own, kept as they are drawn anew or on another board.
    own_filters: RefCell<HashMap<ColumnSpec, OwnFilter>>,
    /// The board menu's settings: only threads with attachments, and the
    /// columns' width with the stepper that changes it.
    attachments_only: Cell<bool>,
    pub column_width: Cell<i32>,
    width_line: gtk::Box,
    width_label: gtk::Label,
    menu_button: gtk::MenuButton,
    narrower: gtk::Button,
    wider: gtk::Button,
}

/// The button of the board's menu, the line in it that sets the columns' width,
/// and that one's parts.
fn board_menu() -> (
    gtk::MenuButton,
    gtk::Box,
    gtk::Label,
    gtk::Button,
    gtk::Button,
) {
    // Column width with a − and + on either side of the value, in one row.
    let stepper = |icon: &str, tooltip: &str| {
        let button = gtk::Button::from_icon_name(icon);
        button.set_tooltip_text(Some(tooltip));
        button.add_css_class("flat");
        button.add_css_class("circular");
        button
    };
    let narrower = stepper("list-remove-symbolic", t("kanban.actions.narrowColumns"));
    let wider = stepper("list-add-symbolic", t("kanban.actions.widenColumns"));
    let width_label = gtk::Label::new(None);
    width_label.add_css_class("numeric");
    width_label.set_width_chars(7);
    let name = gtk::Label::builder()
        .label(t("settings.kanban.columnWidth"))
        .xalign(0.0)
        .hexpand(true)
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.add_css_class("menu-stepper");
    row.append(&name);
    row.append(&narrower);
    row.append(&width_label);
    row.append(&wider);

    let button = gtk::MenuButton::builder()
        .icon_name("view-more-horizontal-symbolic")
        .tooltip_text(t("kanban.actions.boardOptions"))
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("flat");
    (button, row, width_label, narrower, wider)
}

fn filter_names() -> [&'static str; 3] {
    [t("filters.all"), t("filters.unread"), t("filters.starred")]
}

impl Board {
    fn save_sensitive(&self, column: bool) {
        let save = &self.search_field.options.save;
        save.set_sensitive(column);
        save.set_tooltip_text(Some(if column {
            t("kanban.actions.saveSearchAsColumn")
        } else {
            t("kanban.actions.saveSearchNeedsColumn")
        }));
    }

    /// Open or close the reading pane beside the columns. It first takes
    /// about 45% of the room, as in Meron.
    pub fn show_reader(&self, show: bool) {
        if show && !self.placed.get() && self.split.width() > 0 {
            self.split
                .set_position((self.split.width() as f64 * 0.55) as i32);
            self.placed.set(true);
        }
        self.reader_slot.set_visible(show);
        self.show_one();
    }

    /// Whether there is room for the columns or the conversation, not both.
    pub fn set_single(&self, single: bool) {
        self.single.set(single);
        self.reader_slot
            .set_width_request(if single { -1 } else { READER_WIDTH });
        // Only their icons fit then.
        for (button, text) in self.filters.iter().zip(filter_names()) {
            if let Some(content) = button.child().and_downcast::<adw::ButtonContent>() {
                content.set_label(if single { "" } else { text });
            }
            button.set_tooltip_text(single.then_some(text));
            button.update_property(&[gtk::accessible::Property::Label(text)]);
        }
        self.show_one();
    }

    fn show_one(&self) {
        let covered = self.single.get() && self.shows_reader();
        self.behind.set_visible(!covered);
        self.back.set_visible(covered);
    }

    /// Give a column its width: as the user set it, or an equal share of the
    /// window's, over which the board scrolls once they would be too narrow.
    pub fn fit(&self, column: &gtk::Box, minimized: bool) {
        let fitted = self.fitted.get();
        let width = match (minimized, fitted) {
            (true, _) => super::column_fold::NARROW,
            (false, true) => COLUMN_WIDTH_RANGE.0,
            (false, false) => self.column_width.get(),
        };
        column.set_size_request(width, -1);
        let shares = fitted && !minimized;
        // Said either way, or it would expand as its name does.
        column.set_hexpand(shares);
        let group = &self.sharing;
        let within = group.widgets().iter().any(|one| one == column);
        if shares && !within {
            group.add_widget(column);
        } else if within && !shares {
            group.remove_widget(column);
        }
    }

    /// Open the choice of columns to add: at the "+" at the end of the row,
    /// scrolled into view, or below the board's menu button where that is
    /// hidden.
    fn offer_columns(&self) {
        if self.add_slot.get_visible() {
            self.add_button.grab_focus();
            self.add_button.popup();
            return;
        }
        let row = self.menu_button.parent();
        let at = row
            .as_ref()
            .and_then(|row| self.menu_button.compute_bounds(row));
        let (Some(row), Some(at)) = (row, at) else {
            return;
        };
        if self.add_button.popover().is_some() {
            self.add_button.set_popover(None::<&gtk::Popover>);
            self.add_popover.set_parent(&row);
        }
        self.add_popover
            .set_pointing_to(Some(&gtk::gdk::Rectangle::new(
                at.x() as i32,
                at.y() as i32,
                at.width() as i32,
                at.height() as i32,
            )));
        self.add_popover.popup();
    }

    /// Scroll the board as far as it takes to show all of `column`.
    fn show_column(&self, column: &gtk::Box) {
        let scroll = self
            .columns_box
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>();
        let Some((scroll, at)) = scroll.zip(column.compute_bounds(&self.columns_box)) else {
            return;
        };
        // With the board's own margin beside it.
        let (start, end) = (f64::from(at.x()), f64::from(at.x() + at.width()));
        scroll
            .hadjustment()
            .clamp_page(start - COLUMNS_MARGIN, end + COLUMNS_MARGIN);
    }

    /// The columns as they stand, those of web pages among them.
    fn columns_drawn(&self) -> Vec<gtk::Box> {
        let mut columns = Vec::new();
        let mut child = self.columns_box.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if widget.has_css_class("kanban-column")
                && let Ok(column) = widget.downcast::<gtk::Box>()
            {
                columns.push(column);
            }
        }
        columns
    }

    /// The core watches none of the folders any more.
    pub fn forget_watches(&self) {
        self.watched.take();
    }

    pub fn shows_reader(&self) -> bool {
        self.reader_slot.is_visible()
    }

    pub fn new() -> Board {
        let search_field = super::search::search_field(t("kanban.searchBoardAction"));
        let search = search_field.entry.clone();
        search_field.options.save.set_visible(true);
        let search_chip = super::search::Chip::new(&search, t("kanban.searchScope.allColumns"));

        // Title row: the board's tile and name, then the filters.
        let plain = gtk::Image::from_icon_name("meron-board-symbolic");
        plain.add_css_class("board-tile");
        let picture = crate::avatar::new(32, None, false);
        let tile = gtk::Stack::builder()
            .valign(gtk::Align::Center)
            .css_classes(["board-tile-picture"])
            .build();
        tile.add_named(&plain, Some("plain"));
        tile.add_named(&picture, Some("picture"));
        let name = label("", &["heading"]);
        name.set_hexpand(true);
        let filter_button = |icon: &str, text: &str| {
            gtk::ToggleButton::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name(icon)
                        .label(text)
                        .build(),
                )
                .css_classes(["flat"])
                .build()
        };
        let names = filter_names();
        let all = filter_button("meron-inbox-symbolic", names[0]);
        let unread = filter_button("mail-unread-symbolic", names[1]);
        let starred = filter_button("starred-symbolic", names[2]);
        unread.set_group(Some(&all));
        starred.set_group(Some(&all));
        all.set_active(true);
        let filters_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        filters_box.add_css_class("board-filters");
        filters_box.set_valign(gtk::Align::Center);
        filters_box.append(&all);
        filters_box.append(&unread);
        filters_box.append(&starred);
        // Next to the filters, as in Meron: what only the board offers.
        let (board_menu, width_line, width_label, narrower, wider) = board_menu();
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        title_row.set_css_classes(&["pane-head", "board-title"]);
        title_row.append(&tile);
        title_row.append(&name);
        title_row.append(&filters_box);
        title_row.append(&board_menu);
        let menu_button = board_menu.clone();

        // The columns, side by side, with a place to add one at the end.
        let add_list = gtk::ListBox::new();
        add_list.add_css_class("navigation-sidebar");
        let add_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .child(&add_list)
            .build();
        let add_filter = gtk::SearchEntry::builder()
            .placeholder_text(t("folders.searchPlaceholder"))
            .visible(false)
            .build();
        add_filter.add_css_class("folder-filter");
        let add_content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        add_content.append(&add_filter);
        add_content.append(&add_scroll);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&gtk::Image::from_icon_name("meron-globe-symbolic"));
        line.append(&label(&format!("{}…", t("gnome.web.page")), &["body"]));
        let add_web = gtk::Button::builder()
            .child(&line)
            .css_classes(["flat"])
            .build();
        add_content.append(&add_web);
        let add_popover = gtk::Popover::builder().child(&add_content).build();
        let add_button = gtk::MenuButton::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(t("kanban.actions.addColumn"))
            .popover(&add_popover)
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .build();
        add_button.add_css_class("circular");
        let add_slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        add_slot.add_css_class("kanban-add");
        add_slot.append(&add_button);
        add_button.set_vexpand(true);
        let columns_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        columns_box.add_css_class("board-columns");
        columns_box.append(&add_slot);
        let columns_scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&columns_box)
            .build();
        // The view would take a menu's place for the menu button's, and go to
        // the board's start: see `follow_focus`.
        if let Some(view) = columns_scroll.child().and_downcast::<gtk::Viewport>() {
            view.set_scroll_to_focus(false);
        }
        scroll_sideways_with_shift(&columns_scroll);

        let behind = gtk::Overlay::new();
        behind.set_vexpand(true);
        behind.add_overlay(&columns_scroll);
        behind.set_measure_overlay(&columns_scroll, true);

        // The conversation opens beside the board, so the columns stay in
        // view while reading. The divider between them can be dragged to
        // give either side more room.
        let reader_slot = adw::Bin::builder()
            .visible(false)
            .width_request(READER_WIDTH)
            .build();
        let split = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&behind)
            .end_child(&reader_slot)
            // The columns scroll sideways, so they give way when room is
            // short; the conversation keeps its minimum width.
            .shrink_start_child(true)
            .shrink_end_child(false)
            .build();
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.set_tooltip_text(Some(t("buttons.back")));
        back.set_visible(false);
        // The conversation opens under the title row, as in Meron: the
        // filters stay where they are as it comes and goes.
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("board");
        root.append(&title_row);
        root.append(&split);

        Board {
            root,
            split,
            placed: Cell::new(false),
            reader_slot,
            search,
            search_field,
            search_column: RefCell::default(),
            search_chip,
            scope_choice: gtk::DropDown::from_strings(&[t("kanban.searchScope.allColumns")]),
            columns_box,
            name,
            tile,
            picture,
            behind,
            single: Cell::new(false),
            back,
            boards: RefCell::default(),
            stored: Cell::new(false),
            shown: RefCell::default(),
            saves: Cell::new(0),
            minimized: RefCell::default(),
            listed: RefCell::default(),
            listed_at: Cell::new(0),
            unreads: RefCell::default(),
            stale: Cell::new(false),
            counts: Cell::new(0),
            marks: Marks::default(),
            search_stale: Cell::default(),
            carried: RefCell::default(),
            moving: RefCell::default(),
            redraw: Cell::new(false),
            lock_scroll: Cell::new(false),
            lock_action: gio::SimpleAction::new_stateful("lock-scroll", None, &false.to_variant()),
            fitted: Cell::new(false),
            sharing: gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal),
            fit_action: gio::SimpleAction::new_stateful("fit-columns", None, &false.to_variant()),
            watched: RefCell::default(),
            add_button,
            add_slot,
            add_popover,
            add_list,
            add_filter,
            add_web,
            add_choices: RefCell::default(),
            filters: [all, unread, starred],
            columns: RefCell::default(),
            web: Default::default(),
            filter: Cell::new(Filter::All),
            own_filters: RefCell::default(),
            attachments_only: Cell::new(false),
            column_width: Cell::new(COLUMN_WIDTH),
            width_line,
            width_label,
            menu_button,
            narrower,
            wider,
        }
    }
}

impl Window {
    /// Connect the board's controls; called once the window exists.
    pub(super) fn wire_board(self: &Rc<Self>) {
        for (at, button) in self.board.filters.iter().enumerate() {
            let w = self.clone();
            // Clicked, not toggled: the one that is on already still takes
            // the columns' own filters off.
            button.connect_clicked(move |_| w.filter_board(at));
        }
        let w = self.clone();
        self.board
            .search
            .connect_search_changed(move |_| w.clone().load_board());
        self.wire_board_menu();
        self.wire_board_search();
        let w = self.clone();
        self.board.add_list.connect_row_activated(move |_, row| {
            let choice = w
                .board
                .add_choices
                .borrow()
                .get(row.index() as usize)
                .cloned()
                .flatten();
            if let Some(spec) = choice {
                w.board.add_popover.popdown();
                w.change_columns(|columns| {
                    if !columns.contains(&spec) {
                        columns.push(spec);
                    }
                });
                w.redraw_columns();
            }
        });
        // The folders there are when it opens.
        let w = self.clone();
        let popover = &self.board.add_popover;
        popover.connect_show(move |_| {
            w.fill_add_choices();
            w.board.add_filter.grab_focus();
            let w = w.clone();
            glib::spawn_future_local(async move {
                let before = w.board.listed.borrow().clone();
                w.list_folders().await;
                if *w.board.listed.borrow() != before {
                    w.fill_add_choices();
                }
            });
        });
        let filter = self.board.add_filter.downgrade();
        let button = self.board.add_button.downgrade();
        popover.connect_closed(move |popover| {
            if let Some(filter) = filter.upgrade() {
                filter.set_text("");
            }
            // Back to its own button, once what was picked in it has run.
            let (popover, button) = (popover.clone(), button.clone());
            glib::idle_add_local_once(move || {
                if let Some(button) = button.upgrade().filter(|button| button.popover().is_none())
                    && !popover.is_visible()
                {
                    popover.unparent();
                    // Where the other one is, which it would keep.
                    popover.set_pointing_to(None);
                    button.set_popover(Some(&popover));
                }
            });
        });
        let list = self.board.add_list.downgrade();
        self.board.add_filter.connect_search_changed(move |_| {
            if let Some(list) = list.upgrade() {
                list.invalidate_filter();
            }
        });
        self.scroll_while_dragging();
        self.move_columns_live();
        self.follow_focus();
        self.read_web_columns();
        self.tell_web_notifiers();
        let w = self.clone();
        self.board.add_web.connect_clicked(move |_| {
            w.board.add_popover.popdown();
            w.add_web_page();
        });
    }

    /// The board search's options, plus Meron's "Search in" (every column or
    /// one) and "Save Search as Column".
    fn wire_board_search(self: &Rc<Self>) {
        let field = &self.board.search_field;
        self.wire_search_options(field);
        let label = gtk::Label::builder()
            .label(t("search.searchIn"))
            .hexpand(true)
            .xalign(0.0)
            .build();
        field.options.scope.append(&label);
        field.options.scope.append(&self.board.scope_choice);

        // While the columns are listed, the choice jumps to the first and back.
        let listing = Rc::new(Cell::new(false));
        let w = self.clone();
        let filling = listing.clone();
        let follow =
            Rc::new(move |choice: &gtk::DropDown| {
                if filling.get() {
                    return;
                }
                let column = match choice.selected() {
                    0 | gtk::INVALID_LIST_POSITION => None,
                    at => w.board.columns.borrow().get(at as usize - 1).cloned(),
                };
                let changed = match (w.board.search_column.borrow().as_ref(), column.as_ref()) {
                    (Some(a), Some(b)) => !Rc::ptr_eq(a, b),
                    (a, b) => a.is_some() != b.is_some(),
                };
                w.board
                    .save_sensitive(column.as_ref().map(|column| &column.spec).is_some_and(
                        |spec| spec.query.is_none() && !spec.starred() && !spec.of_chats(),
                    ));
                w.limit_search(column.clone());
                if let Some(column) = column.filter(|c| changed && c.minimized.get()) {
                    column.widen();
                    // Widening it took the focus out of the options.
                    choice.grab_focus();
                }
                if changed && !w.board.search.text().is_empty() {
                    w.clone().load_board();
                }
            });
        let chosen = follow.clone();
        self.board
            .scope_choice
            .connect_selected_notify(move |choice| chosen(choice));

        // The choice lists the columns there are when the options open.
        let w = self.clone();
        field
            .options
            .button
            .popover()
            .expect("options have a popover")
            .connect_show(move |_| {
                let columns = w.board.columns.borrow();
                let mut names = vec![t("kanban.searchScope.allColumns").to_string()];
                names.extend(columns.iter().map(|column| w.column_place(&column.spec)));
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                let chosen = w.board.search_column.borrow().as_ref().and_then(|column| {
                    columns
                        .iter()
                        .position(|c| Rc::ptr_eq(c, column))
                        .map(|at| at as u32 + 1)
                });
                let choice = &w.board.scope_choice;
                listing.set(true);
                choice.set_model(Some(&gtk::StringList::new(&names)));
                choice.set_selected(chosen.unwrap_or(0));
                listing.set(false);
                follow(choice);
            });
        self.board.save_sensitive(false);

        let w = self.clone();
        self.board
            .search_chip
            .connect_remove(&field.entry, move || {
                w.limit_search(None);
                w.board.search.grab_focus();
                if !w.board.search.text().is_empty() {
                    w.clone().load_board();
                }
            });

        // A saved search lives in one column's account and folder, as in Meron.
        let w = self.clone();
        field.options.save.connect_clicked(move |_| {
            let column = w.board.search_column.borrow().clone();
            let Some(column) = column else { return };
            let w = w.clone();
            glib::spawn_future_local(async move {
                // What the form says, which may not be searched for yet.
                if let Some(query) = w.built_query(&w.board.search_field).await {
                    w.save_search(&column.spec, &query);
                }
            });
        });
    }

    /// Filter the board by one of its buttons: every column, those with a
    /// filter of their own too.
    pub(super) fn filter_board(self: &Rc<Self>, at: usize) {
        self.board.filters[at].set_active(true);
        self.board
            .filter
            .set([Filter::All, Filter::Unread, Filter::Starred][at]);
        self.clear_own_filters(|own| own.filter = None);
        self.clone().load_board();
    }

    fn clear_own_filters(&self, clear: impl Fn(&mut OwnFilter)) {
        self.board
            .own_filters
            .borrow_mut()
            .values_mut()
            .for_each(clear);
        for column in self.board.columns.borrow().iter() {
            self.show_column_filter(column);
        }
    }

    fn own_filter(&self, spec: &ColumnSpec) -> OwnFilter {
        let own = self.board.own_filters.borrow();
        own.get(spec).copied().unwrap_or_default()
    }

    /// Columns that are of something else now keep their own filters.
    pub(super) fn move_own_filters(&self, moved: &[(ColumnSpec, ColumnSpec)]) {
        let now = moved_filters(&self.board.own_filters.borrow(), moved);
        self.board.own_filters.replace(now);
    }

    /// Change what a column shows by its own menu.
    fn filter_column(self: &Rc<Self>, column: Rc<Column>, change: impl FnOnce(&mut OwnFilter)) {
        change(
            self.board
                .own_filters
                .borrow_mut()
                .entry(column.spec.clone())
                .or_default(),
        );
        self.show_column_filter(&column);
        self.clone().load_column(column, Load::Quiet);
    }

    /// Limit the board's search to one column, which a chip in it then names,
    /// or to none.
    fn limit_search(&self, column: Option<Rc<Column>>) {
        let chip = &self.board.search_chip;
        let hint = match &column {
            Some(column) => {
                let place = self.column_place(&column.spec);
                // The avatar doesn't tell the service of chats.
                let name = if column.spec.of_chats() {
                    place.clone()
                } else {
                    self.column_title(&column.spec)
                };
                chip.show(&column.avatar, &name, &place);
                t("kanban.actions.searchColumn")
            }
            None => {
                chip.hide();
                t("kanban.searchBoardAction")
            }
        };
        self.board.search.set_placeholder_text(Some(hint));
        self.board.search_column.replace(column);
    }

    /// Keep the search for `query` as a column of its own, beside the one of
    /// `of`, which it searches.
    fn save_search(self: &Rc<Self>, of: &ColumnSpec, query: &str) {
        let query = one_line(query);
        if query.is_empty() {
            return;
        }
        if let Some(popover) = self.board.search_field.options.button.popover() {
            popover.popdown();
        }
        let mut spec = of.clone();
        spec.query = Some(query);
        if self.columns_shown().contains(&spec) {
            return;
        }
        // One of the whole board stays, as in Meron.
        let limited = self.board.search_column.borrow().is_some();
        if limited {
            self.limit_search(None);
            self.board.search.set_text("");
        }
        self.change_columns(|columns| {
            let at = columns.iter().position(|other| other == of);
            columns.insert(at.map_or(columns.len(), |at| at + 1), spec);
        });
        self.redraw_columns();
    }

    /// The board menu's actions, as in Meron's: filter by attachments, mark
    /// every column read, add a column, and the columns' width.
    fn wire_board_menu(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();

        let w = self.clone();
        let attachments =
            gio::SimpleAction::new_stateful("has-attachment", None, &false.to_variant());
        attachments.connect_activate(move |action, _| {
            let on = !action
                .state()
                .and_then(|s| s.get::<bool>())
                .unwrap_or(false);
            action.set_state(&on.to_variant());
            w.board.attachments_only.set(on);
            w.clear_own_filters(|own| own.attachments = None);
            // As in Meron, the menu button shows that a filter in it is on.
            if on {
                w.board.menu_button.add_css_class("filter-on");
            } else {
                w.board.menu_button.remove_css_class("filter-on");
            }
            w.clone().load_board();
        });
        actions.add_action(&attachments);

        let w = self.clone();
        let read = gio::SimpleAction::new("mark-all-read", None);
        read.connect_activate(move |_, _| {
            let columns = w.board.columns.borrow();
            w.mark_read(columns.iter().map(|column| column.spec.clone()).collect());
        });
        actions.add_action(&read);

        let w = self.clone();
        let add = gio::SimpleAction::new("add-column", None);
        add.connect_activate(move |_, _| w.board.offer_columns());
        actions.add_action(&add);

        // Whether the board stays put while something is dragged to its edge.
        let w = self.clone();
        let lock = &self.board.lock_action;
        lock.connect_activate(move |_, _| {
            let on = !w.board.lock_scroll.get();
            w.show_lock_scroll(on);
            w.save_lock_scroll(on);
        });
        actions.add_action(lock);

        let w = self.clone();
        let fit = &self.board.fit_action;
        fit.connect_activate(move |_, _| {
            // Kept by the board's ID, which a board not stored yet loses.
            if !w.board.stored.get() {
                w.save_boards();
            }
            let shown = w.board.shown.borrow().clone();
            w.save_fitted(&shown, !w.board.fitted.get());
            w.fit_columns();
        });
        actions.add_action(fit);

        let w = self.clone();
        let settings = gio::SimpleAction::new("settings", None);
        settings.connect_activate(move |_, _| w.board_settings());
        actions.add_action(&settings);
        self.window.insert_action_group("board", Some(&actions));
        let w = Rc::downgrade(self);
        menus::made_as_it_opens(&self.board.menu_button, move |window| {
            w.upgrade()
                .map(|w| w.board_items(window))
                .unwrap_or_default()
        });

        for (button, step) in [
            (&self.board.narrower, -COLUMN_WIDTH_STEP),
            (&self.board.wider, COLUMN_WIDTH_STEP),
        ] {
            let w = self.clone();
            button.connect_clicked(move |_| {
                w.show_column_width(w.board.column_width.get() + step);
                w.save_column_width(w.board.column_width.get());
            });
        }
        self.show_column_width(COLUMN_WIDTH);
    }

    /// The board's menu, as in Meron's: the attachment filter, marking every
    /// column read, adding a column, the columns' width, and the board's
    /// settings.
    fn board_items(&self, window: &gtk::ApplicationWindow) -> menus::Groups {
        let board = &self.board;
        let item = |icon, text, action| Item::act(window, icon, text, action, None);
        let turn = |icon, text, on: &Cell<bool>, action: &'static str| {
            let window = window.downgrade();
            Item::turn(icon, text, on.get(), move |_| {
                if let Some(window) = window.upgrade() {
                    let _ = WidgetExt::activate_action(&window, action, None);
                }
            })
        };
        vec![
            vec![turn(
                "mail-attachment-symbolic",
                t("filters.hasAttachment"),
                &board.attachments_only,
                "board.has-attachment",
            )],
            vec![
                item(
                    "meron-mail-read-symbolic",
                    t("kanban.actions.markAllColumnsRead"),
                    "board.mark-all-read",
                ),
                item(
                    "list-add-symbolic",
                    t("kanban.actions.addColumn"),
                    "board.add-column",
                ),
            ],
            vec![
                turn(
                    "zoom-fit-best-symbolic",
                    t("gnome.board.fitColumns"),
                    &board.fitted,
                    "board.fit-columns",
                ),
                Item::show(&board.width_line),
                turn(
                    "changes-prevent-symbolic",
                    t("settings.kanban.lockScroll"),
                    &board.lock_scroll,
                    "board.lock-scroll",
                ),
            ],
            vec![item(
                "emblem-system-symbolic",
                t("kanban.board.settings"),
                "board.settings",
            )],
        ]
    }

    pub(super) fn show_lock_scroll(&self, on: bool) {
        self.board.lock_scroll.set(on);
        self.board.lock_action.set_state(&on.to_variant());
    }

    pub(super) fn show_column_width(&self, width: i32) {
        let width = width.clamp(COLUMN_WIDTH_RANGE.0, COLUMN_WIDTH_RANGE.1);
        self.board.column_width.set(width);
        self.board.width_label.set_label(&format!("{width} px"));
        self.board
            .narrower
            .set_sensitive(width > COLUMN_WIDTH_RANGE.0);
        self.board.wider.set_sensitive(width < COLUMN_WIDTH_RANGE.1);
        self.fit_columns();
    }

    /// Give the columns their width, as the board shown has them.
    fn fit_columns(&self) {
        let board = &self.board;
        let fitted = self.is_fitted();
        board.fitted.set(fitted);
        board.fit_action.set_state(&fitted.to_variant());
        // The width set is that of columns that don't share the window's.
        board.width_line.set_sensitive(!fitted);
        // Some may be off the board by now.
        for column in board.sharing.widgets() {
            board.sharing.remove_widget(&column);
        }
        for column in board.columns.borrow().iter() {
            board.fit(&column.widget, column.minimized.get());
        }
        for (widget, minimized) in board.web.widgets() {
            board.fit(&widget, minimized);
        }
        // Its room goes to the columns, which are added from the menu too. A
        // board with none keeps it, or it would be blank.
        let shows_add = !fitted || board.columns_drawn().is_empty();
        board.add_slot.set_visible(shows_add);
    }

    /// Mark everything in some columns read, the way Meron does per column: a
    /// feed account's items, a folder of an account, or of all of them. Not a
    /// saved search's: more is in its folder than it shows.
    pub(super) fn mark_read(self: &Rc<Self>, mut columns: Vec<ColumnSpec>) {
        columns.retain(|column| self.is_here(column));
        let calls: Vec<(ColumnSpec, &'static str, Value)> = columns
            .iter()
            .filter_map(|column| {
                let (method, params) = self.marking_read(column)?;
                Some((column.clone(), method, params))
            })
            .collect();
        let chats: Vec<Source> = columns
            .iter()
            .filter(|column| column.of_chats())
            .map(|column| column.source())
            .collect();
        self.mark_folders_read(calls, chats, true);
    }

    /// Mark folders read, each by its call, and the chats of `chats`. Mail
    /// looks read at once, and unread again if a server refuses. A failure is
    /// told, and with `tells` that it is done.
    pub(super) fn mark_folders_read(
        self: &Rc<Self>,
        calls: Vec<(ColumnSpec, &'static str, Value)>,
        chats: Vec<Source>,
        tells: bool,
    ) {
        let begin = |spec: &ColumnSpec| self.board.marks.begin_folder(spec);
        let tickets: Vec<u64> = calls.iter().map(|(spec, ..)| begin(spec)).collect();
        if !tickets.is_empty() {
            self.look_marked();
        }
        // Side by side, so a slow server holds up only its own folders.
        let writes: Vec<_> = calls
            .into_iter()
            .zip(tickets)
            .map(|((_, method, params), ticket)| {
                let w = self.clone();
                glib::spawn_future_local(async move {
                    w.mark_turn(ticket).await;
                    let result = w.core.call(method, params).await;
                    let failed = match result {
                        Ok(result) => {
                            let failed = refused(&result);
                            let (accounts, why): (Vec<_>, Vec<_>) = failed.into_iter().unzip();
                            w.board.marks.end_but(ticket, accounts);
                            (!why.is_empty()).then(|| why.join("; "))
                        }
                        Err(err) => {
                            w.board.marks.end(ticket, false);
                            Some(err)
                        }
                    };
                    w.marks_ended(&[]);
                    failed
                })
            })
            .collect();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let chats_read = chats.is_empty() || this.mark_chats_read(&chats).await;
            let mut failed = None;
            for write in writes {
                failed = failed.or(write.await.ok().flatten());
            }
            if let Some(err) = failed {
                this.say(&because(t("mobile.status.markAllReadFailed"), &err));
            } else if !chats_read {
                this.say(t("mobile.status.markAllReadFailed"));
            } else if tells {
                this.say(&because(
                    t("threads.actions.markAllAsRead"),
                    &t("buttons.done"),
                ));
            }
        });
    }

    /// Draw the lists and the badges again with what is being marked.
    fn look_marked(self: &Rc<Self>) {
        let columns = self.board.columns.borrow().clone();
        for column in columns.iter().filter(|c| !c.spec.of_chats()) {
            let shown = column.threads.borrow().clone();
            let threads = self.shown_again(&shown, &column.stored.borrow());
            self.show_column_count(column, &threads);
            if threads == shown {
                continue;
            }
            // Drawn again, the column would drop the card being dragged.
            if self.board.carried.borrow().is_some() {
                self.board.redraw.set(true);
                continue;
            }
            let made = self.clone().fill_list(&column.list, &shown, &threads);
            column.threads.replace(threads);
            self.carry_cards(column, &made);
        }
        self.show_list_marked();
        self.redraw_strip();
        self.count_boards();
        // The menu this may be asked from is in a row of the switcher.
        let w = self.clone();
        glib::idle_add_local_once(move || w.render_folders());
    }

    /// Show `threads` marked until each of the tickets this gives ends.
    pub(super) fn show_marks(self: &Rc<Self>, threads: &[Value], mark: Mark) -> Vec<u64> {
        let begin = |thread| self.board.marks.begin_thread(thread, mark);
        let tickets = threads.iter().map(begin).collect();
        self.look_marked();
        tickets
    }

    /// Take `threads` off the lists until each of the tickets this gives ends.
    pub(super) fn show_leaving(self: &Rc<Self>, threads: &[Value]) -> Vec<u64> {
        let begin = |thread| self.board.marks.begin_leaving(thread);
        let tickets = threads.iter().map(begin).collect();
        self.look_marked();
        tickets
    }

    /// The conversations `ids` stay after all: they show where they were.
    pub(super) fn put_back(self: &Rc<Self>, ids: &[String]) {
        let columns = self.board.columns.borrow().clone();
        for column in columns.iter().filter(|c| !c.spec.of_chats()) {
            let shown = column.threads.borrow().clone();
            let threads = column.stored.borrow().put_back(&shown, ids);
            if threads.len() == shown.len() {
                continue;
            }
            // Drawn again, the column would drop the card being dragged.
            if self.board.carried.borrow().is_some() {
                self.board.redraw.set(true);
                continue;
            }
            let made = self.clone().fill_list(&column.list, &shown, &threads);
            column.threads.replace(threads);
            self.carry_cards(column, &made);
        }
        self.put_back_in_list(ids);
    }

    /// Wait for what has to be written before `ticket`.
    pub(super) async fn mark_turn(&self, ticket: u64) {
        while self.board.marks.waits(ticket, &self.accounts.borrow()) {
            glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
    }

    /// Marking is over, but for `given_up`, which never were asked for: all is
    /// drawn again as it is in the store.
    pub(super) fn marks_ended(self: &Rc<Self>, given_up: &[u64]) {
        for ticket in given_up {
            self.board.marks.end(*ticket, false);
        }
        self.look_marked();
        // Search results may hold mail that isn't in the store.
        if self.on_board() {
            if self.board.marks.is_settled() {
                self.drop_unfit_cards();
            }
            self.clone().follow_board();
        } else if self.search.text().is_empty() {
            self.clone().reload_quiet();
        } else if self.board.marks.is_settled() {
            self.drop_unfit();
        }
        if !self.board.marks.any_leaving() && self.board.search_stale.take() {
            self.search_again();
        }
        // Starred is read without its account's folders.
        if *self.folder.borrow() == super::Shown::Starred {
            self.clone().reload_folders();
        }
        self.clone().mail_changed();
    }

    /// Mail that a search found may be elsewhere now, or no longer match: have
    /// it searched again as `marks_ended` is told of the last on its way. With
    /// `moved`, only where other folders are searched too.
    pub(super) fn search_is_stale(&self, moved: bool) {
        let starred = *self.folder.borrow() == super::Shown::Starred;
        if !moved || self.on_board() || self.search_all.get() || starred {
            self.board.search_stale.set(true);
        }
    }

    /// The servers are asked, as the store may not have all that was found.
    fn search_again(self: &Rc<Self>) {
        if self.on_board() {
            let columns = self.board.columns.borrow().clone();
            for column in columns.into_iter().filter(|column| column.live.get()) {
                self.clone().load_column(column, Load::Fetch);
            }
        } else if self.people_shown().is_none() && !self.search.text().trim().is_empty() {
            let account = self.show_title().1.unwrap_or_default();
            let starred = *self.folder.borrow() == super::Shown::Starred;
            let there = !starred && self.searches_server(&account);
            self.clone()
                .load_threads(if there { Load::Fetch } else { Load::Quiet });
        }
    }

    /// Take off the columns that aren't read again what their filters let
    /// through no more.
    fn drop_unfit_cards(self: &Rc<Self>) {
        let columns = self.board.columns.borrow().clone();
        for column in columns.iter().filter(|column| column.live.get()) {
            let (filter, _) = self.column_filter(column);
            let shown = column.threads.borrow().clone();
            let fits = |thread: &&Value| filter.passes(thread);
            let threads: Vec<Value> = shown.iter().filter(fits).cloned().collect();
            if threads.len() == shown.len() {
                continue;
            }
            // Drawn again, the column would drop the card being dragged.
            if self.board.carried.borrow().is_some() {
                self.board.redraw.set(true);
                continue;
            }
            self.show_column_count(column, &threads);
            let made = self.clone().fill_list(&column.list, &shown, &threads);
            column.threads.replace(threads);
            self.carry_cards(column, &made);
        }
    }

    /// Have `threads`, asked for at `since`, look as they were marked.
    pub(super) fn show_marked(&self, threads: &mut Vec<Value>, since: u64) {
        let marks = &self.board.marks;
        marks.drop_gone(threads, since);
        marks.show(threads, since, &self.accounts.borrow());
    }

    /// A list that shows `shown` of what is `stored`, with what is being marked.
    pub(super) fn shown_again(&self, shown: &[Value], stored: &Stored) -> Vec<Value> {
        let marks = &self.board.marks;
        marks.shown_again(shown, stored, &self.accounts.borrow())
    }

    /// The unread mail of a column's folder, or of the `threads` it shows where
    /// that isn't all.
    fn show_column_count(&self, column: &Column, threads: &[Value]) {
        let (spec, accounts) = (&column.spec, self.accounts.borrow());
        let counted = column.counted.borrow();
        let unread = counted.as_ref().map(|counted| {
            let role = spec.role().map(|role| role.role);
            let each = counted.iter().map(|(account, (unread, since))| {
                let folder = json!({
                    "account_id": account,
                    "folder_id": spec.folder,
                    "folder_role": role,
                });
                self.board.marks.count(&folder, *unread, *since, &accounts)
            });
            each.sum()
        });
        let unread = unread.unwrap_or_else(|| unread_in(threads));
        column.count.set_label(&unread.to_string());
        column.count.set_visible(unread > 0);
    }

    fn marking_read(&self, spec: &ColumnSpec) -> Option<(&'static str, Value)> {
        if spec.query.is_some() || spec.starred() || spec.of_chats() {
            return None;
        }
        if spec.unified() {
            let params = json!({ "folder": spec.folder });
            return Some(("messages.markAllReadUnified", params));
        }
        if self.column_of_feeds(spec) {
            // Feeds are only marked read by the account.
            let params = json!({ "account": spec.account });
            return spec.inbox().then_some(("rss.markAllRead", params));
        }
        let params = json!({ "account": spec.account, "folder": spec.folder });
        Some(("messages.markAllRead", params))
    }

    fn column_of_feeds(&self, spec: &ColumnSpec) -> bool {
        self.account(&spec.account)
            .is_some_and(|account| is_feeds(&account))
    }

    /// What a column is called: its search, or its folder.
    fn column_title(&self, spec: &ColumnSpec) -> String {
        if let Some(query) = &spec.query {
            return query.clone();
        }
        if spec.of_chats() {
            return self.chat_source_title(&spec.source());
        }
        if spec.starred() {
            return t("kanban.columns.unifiedStarred").to_string();
        }
        if spec.unified() {
            return match spec.role() {
                Some(role) => unified_title(role).to_string(),
                None => spec.folder.clone(),
            };
        }
        if spec.inbox() {
            return match self.account(&spec.account) {
                Some(account) if is_feeds(&account) => str_of(&account, "display_name"),
                _ => FOLDERS[0].label.to_string(),
            };
        }
        let listed = self.board.listed.borrow();
        let row = listed.get(&spec.account).and_then(|listed| {
            folders::tree(listed).into_iter().find(|row| {
                let folder = row.folder.as_ref();
                folder.is_some_and(|folder| str_of(folder, "name") == spec.folder)
            })
        });
        row.map_or_else(|| spec.folder.clone(), |row| row.leaf)
    }

    /// The same, with whose folder it is.
    fn column_place(&self, spec: &ColumnSpec) -> String {
        let title = self.column_title(spec);
        if let Some(account) = self.source_account(&spec.account) {
            let whose = self.chat_account_label(&account);
            return match space_of(&spec.source(), &self.chats.folders.borrow()) {
                Some(_) => format!("{whose} / {title}"),
                None => whose,
            };
        }
        match self.account(&spec.account) {
            Some(account) if str_of(&account, "display_name") != title => {
                format!("{} / {title}", str_of(&account, "display_name"))
            }
            _ => title,
        }
    }

    /// Show the board chosen, as it is stored now.
    /// The conversations of the column `list` is in.
    pub(super) fn board_threads(&self, list: &gtk::ListBox) -> Option<Vec<Value>> {
        let columns = self.board.columns.borrow();
        let column = columns.iter().find(|column| column.list == *list)?;
        Some(column.threads.borrow().clone())
    }

    /// The columns' lists, the one a card is picked in first.
    pub(super) fn board_lists(&self) -> Vec<(gtk::ListBox, Vec<Value>)> {
        let mut columns = self.board.columns.borrow().clone();
        columns.sort_by_key(|column| column.list.selected_row().is_none());
        columns
            .iter()
            .map(|column| (column.list.clone(), column.threads.borrow().clone()))
            .collect()
    }

    /// The list to step through with the keys: the column a card is picked
    /// in, else the first with any.
    pub(super) fn board_list_in_use(&self) -> Option<(gtk::ListBox, Vec<Value>)> {
        let columns = self.board.columns.borrow();
        let filled = |column: &&Rc<Column>| {
            !column.minimized.get()
                && !column.spec.of_chats()
                && !column.threads.borrow().is_empty()
        };
        columns
            .iter()
            .find(|column| !column.spec.of_chats() && column.list.selected_row().is_some())
            .or_else(|| columns.iter().find(filled))
            .map(|column| (column.list.clone(), column.threads.borrow().clone()))
    }

    pub(super) fn open_board(self: &Rc<Self>) {
        let Some(board) = self.shown_board() else {
            return;
        };
        self.board.stale.set(false);
        self.board.shown.replace(str_of(&board, "id"));
        self.show_board_look();
        self.draw_columns(&columns(&board));
        self.clone().load_board();
        let w = self.clone();
        glib::spawn_future_local(async move {
            w.list_folders().await;
            for column in w.board.columns.borrow().iter() {
                column.title.set_label(&w.column_title(&column.spec));
                column
                    .title
                    .set_tooltip_text(Some(&w.column_place(&column.spec)));
                super::switch_folder::offer(column, w.can_switch(&column.spec));
            }
            w.watch_columns();
        });
    }

    /// Draw the columns again as the board now has them.
    pub(super) fn redraw_columns(self: &Rc<Self>) {
        if self.on_board() {
            self.open_board();
        }
    }

    /// The columns of the board on screen, those of accounts that aren't here
    /// too.
    pub(super) fn columns_shown(&self) -> Vec<ColumnSpec> {
        self.shown_board()
            .map(|board| columns(&board))
            .unwrap_or_default()
    }

    /// Draw the columns again now that the one of `from` is of `to`. A search
    /// limited to it stays with it.
    pub(super) fn redraw_switched(self: &Rc<Self>, from: &ColumnSpec, to: &ColumnSpec) {
        if !self.on_board() {
            return;
        }
        let searched = self.board.search_column.borrow().clone();
        self.draw_columns(&self.columns_shown());
        if searched.is_some_and(|column| column.spec == *from) {
            let columns = self.board.columns.borrow();
            let now = columns.iter().find(|column| column.spec == *to).cloned();
            drop(columns);
            self.limit_search(now);
        }
        self.open_board();
    }

    /// The board's name, picture and background.
    pub(super) fn show_board_look(self: &Rc<Self>) {
        let Some(shown) = self.shown_board() else {
            return;
        };
        let board = &self.board;
        board.name.set_label(&str_of(&shown, "name"));
        let picture = self.board_picture(&shown);
        board.picture.set_custom_image(picture.as_ref());
        board.tile.set_visible_child_name(if picture.is_some() {
            "picture"
        } else {
            "plain"
        });
        let behind = self.background(&shown["wallpaper"]);
        board.behind.set_child(behind.as_ref());
    }

    /// Whether a column is of an account that is here: a board may come from
    /// another device. A column of chats says so itself, as those are read
    /// later.
    fn is_here(&self, spec: &ColumnSpec) -> bool {
        spec.unified() || spec.of_chats() || self.account(&spec.account).is_some()
    }

    /// Fit the columns shown to those wanted, keeping what is the same.
    fn draw_columns(self: &Rc<Self>, wanted: &[ColumnSpec]) {
        let old = self.board.columns.take();
        let mut kept: Vec<Rc<Column>> = Vec::new();
        for spec in wanted.iter().filter(|spec| self.is_here(spec)) {
            let same = old.iter().find(|column| {
                column.spec == *spec && column.minimized.get() == self.is_minimized(spec)
            });
            let column = match same {
                Some(column) => column.clone(),
                None => self.new_column(spec.clone()),
            };
            kept.push(column);
        }
        let mut fewer = false;
        for column in &old {
            if !kept.iter().any(|other| Rc::ptr_eq(other, column)) {
                self.board.columns_box.remove(&column.widget);
                fewer = true;
            }
        }
        let mut before: Option<gtk::Box> = None;
        for column in &kept {
            let widget = &column.widget;
            if widget.parent().is_none() {
                self.board
                    .columns_box
                    .insert_child_after(widget, before.as_ref());
            } else {
                self.board
                    .columns_box
                    .reorder_child_after(widget, before.as_ref());
            }
            before = Some(widget.clone());
        }
        let searched = self.board.search_column.borrow().clone();
        if searched.is_some_and(|at| !kept.iter().any(|column| Rc::ptr_eq(column, &at))) {
            self.limit_search(None);
        }
        self.board.columns.replace(kept);
        self.place_web_columns();
        if fewer {
            // With the columns in place, which it goes through.
            self.clear_picks();
        }
    }

    /// Have the core watch the folders on screen, as it only does inboxes by
    /// itself, and let go of those no longer shown.
    pub(super) fn watch_columns(self: &Rc<Self>) {
        let mut wanted: Vec<(String, String)> = Vec::new();
        if self.on_board() {
            let listed = self.board.listed.borrow();
            let accounts = self.accounts.borrow();
            let mail = accounts.iter().filter(|account| {
                !is_feeds(account) && account["paused"] != true && account["id"] != "local"
            });
            for account in mail {
                let id = str_of(account, "id");
                for column in self.board.columns.borrow().iter() {
                    let spec = &column.spec;
                    let folder = if spec.inbox() || spec.starred() {
                        None
                    } else if spec.unified() && account["included_in_unified"] != false {
                        listed.get(&id).and_then(|listed| {
                            folders::for_role(listed, &spec.folder.to_lowercase())
                        })
                    } else {
                        (spec.account == id).then(|| spec.folder.clone())
                    };
                    let watch = folder.map(|folder| (id.clone(), folder));
                    wanted.extend(watch.filter(|watch| !wanted.contains(watch)));
                }
            }
        }
        let watched = self.board.watched.replace(wanted.clone());
        let ended = watched.iter().filter(|watch| !wanted.contains(watch));
        let begun = wanted.iter().filter(|watch| !watched.contains(watch));
        let calls: Vec<(&'static str, Value)> = ended
            .map(|watch| ("watch.stop", watch))
            .chain(begun.map(|watch| ("watch.start", watch)))
            .map(|(method, (account, folder))| {
                (method, json!({ "account": account, "folder": folder }))
            })
            .collect();
        let w = self.clone();
        glib::spawn_future_local(async move {
            for (method, params) in calls {
                // Mail still comes in as the folders are synced.
                if let Err(err) = w.core.call(method, params).await {
                    eprintln!("meron-gnome: {method}: {err}");
                }
            }
        });
    }

    /// The "+" menu: every unified folder, then each account's own, one column
    /// each. Those on the board already can't be picked again.
    fn fill_add_choices(&self) {
        let list = &self.board.add_list;
        list.remove_all();
        let mut rows: Vec<(usize, String, Option<ColumnSpec>)> = Vec::new();
        let there: Vec<ColumnSpec> = self
            .board
            .columns
            .borrow()
            .iter()
            .map(|column| column.spec.clone())
            .collect();
        let mut add = |depth: usize, icon: &str, text: &str, spec: Option<ColumnSpec>| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            if depth == 0 {
                line.append(&label(text, &["heading", "dim-label"]));
            } else {
                line.set_margin_start((depth as i32 - 1) * 16);
                line.append(&gtk::Image::from_icon_name(icon));
                let title = label(text, if spec.is_some() { &[] } else { &["dim-label"] });
                title.set_max_width_chars(28);
                line.append(&title);
            }
            let row = gtk::ListBoxRow::builder()
                .child(&line)
                .activatable(spec.is_some())
                .selectable(false)
                .build();
            if spec.as_ref().is_some_and(|spec| there.contains(spec)) {
                row.set_sensitive(false);
                row.set_tooltip_text(Some(t("kanban.columns.alreadyThere")));
            }
            list.append(&row);
            rows.push((depth, text.to_string(), spec));
        };
        add(0, "", t("accounts.unified"), None);
        for (at, folder) in FOLDERS.iter().enumerate() {
            let spec = ColumnSpec::everywhere(folder.role);
            add(1, folder.icon, folder.label.t(), Some(spec));
            if at == 0 {
                let spec = ColumnSpec::everywhere("starred");
                add(1, "starred-symbolic", t("filters.starred"), Some(spec));
            }
        }
        let listed = self.board.listed.borrow();
        for account in self.accounts.borrow().iter() {
            let id = str_of(account, "id");
            add(0, "", &str_of(account, "display_name"), None);
            for row in listed
                .get(&id)
                .map(|all| folders::tree(all))
                .unwrap_or_default()
            {
                let name_shown = super::folder_actions::row_name(&row, is_feeds(account));
                let folder = row.folder.unwrap_or_default();
                let (name, role) = (str_of(&folder, "name"), str_of(&folder, "role"));
                let icon = match FOLDERS.iter().find(|known| known.role == role) {
                    Some(_) if is_feeds(account) => "application-rss+xml-symbolic",
                    Some(known) => known.icon,
                    None => "folder-symbolic",
                };
                let spec = (!name.is_empty()).then(|| ColumnSpec::new(&id, &name));
                add(row.depth + 1, icon, &name_shown, spec);
            }
        }
        for account in self.chats.accounts.borrow().iter() {
            add(0, "", &self.chat_account_label(account), None);
            for choice in self.chat_source_choices(account, false) {
                let (account, folder) = &choice.source;
                let spec = ColumnSpec::new(account, folder);
                add(1, "user-available-symbolic", &choice.name, Some(spec));
            }
        }
        let choices = rows.iter().filter(|(_, _, spec)| spec.is_some()).count();
        self.board
            .add_filter
            .set_visible(choices > FOLDER_FILTER_FROM);
        let needle = self.board.add_filter.downgrade();
        *self.board.add_choices.borrow_mut() =
            rows.iter().map(|(_, _, spec)| spec.clone()).collect();
        list.set_filter_func(move |row| {
            let keys: Vec<(usize, &str, bool)> = rows
                .iter()
                .map(|(depth, text, spec)| (*depth, text.as_str(), spec.is_some()))
                .collect();
            let typed = needle.upgrade().map(|needle| needle.text());
            folders::filtered(&keys, &typed.unwrap_or_default())
                .get(row.index() as usize)
                .copied()
                .unwrap_or(true)
        });
    }

    fn new_column(self: &Rc<Self>, spec: ColumnSpec) -> Rc<Column> {
        let service = super::frame::service_mark(14);
        service.set_visible(false);
        let avatar = match self.account(&spec.account) {
            Some(account) => self.account_avatar(&account, 28),
            None if spec.of_chats() => {
                let account = self.source_account(&spec.account).unwrap_or_default();
                let picture = str_of(&account, "avatar");
                self.chat_avatar(&str_of(&account, "name"), &picture, 28)
            }
            None => crate::avatar::new(28, Some(t("accounts.unified")), true),
        };
        let title = label(&self.column_title(&spec), &["heading", "column-name"]);
        title.set_tooltip_text(Some(&self.column_place(&spec)));
        let (switch, name): (Option<gtk::MenuButton>, gtk::Widget) = if spec.of_chats() {
            title.set_hexpand(true);
            // A long name is cut short: it would make the column wider than
            // others.
            title.set_max_width_chars(1);
            (None, title.clone().upcast())
        } else {
            let (button, place) = self.folder_switch(&spec, &title);
            (Some(button), place.upcast())
        };
        let count = gtk::Label::new(None);
        count.add_css_class("count-badge");
        count.set_valign(gtk::Align::Center);
        count.set_halign(gtk::Align::Center);
        count.set_visible(false);
        let minimize = super::column_fold::button();
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(t("kanban.actions.columnActions"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.add_css_class("kanban-head");
        let tile = gtk::Overlay::builder()
            .child(&avatar)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        tile.add_overlay(&service);
        head.append(&tile);
        head.append(&name);
        head.append(&count);
        head.append(&minimize);
        head.append(&menu);

        let list = gtk::ListBox::new();
        list.add_css_class("kanban-list");
        let list_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        let pager = Pager::new(list_scroll);
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.add_css_class("kanban-column");
        widget.append(&head);
        widget.append(&pager.widget);

        let column = Rc::new(Column {
            spec,
            widget,
            avatar,
            service,
            title: title.clone(),
            switch,
            list,
            count,
            counted: RefCell::default(),
            stored: RefCell::default(),
            pager,
            asked: RefCell::default(),
            menu: menu.clone(),
            threads: RefCell::default(),
            minimized: Rc::default(),
            turn: OnceCell::new(),
            loads_started: Cell::new(0),
            load_shown: Cell::new(0),
            fetch_started: Cell::new(0),
            live: Cell::new(false),
            fetched: Cell::new(false),
        });
        self.wire_column_menu(&column, &head);
        self.show_column_filter(&column);
        super::switch_folder::offer(&column, self.can_switch(&column.spec));
        self.make_draggable(&column.widget, &head);
        self.take_cards(&column);
        self.wire_triage(&column.list);

        // The column holds its widgets, so what they do holds it weakly: one
        // taken off the board would stay in memory.
        let (w, c) = (Rc::downgrade(self), Rc::downgrade(&column));
        column.pager.connect(move || {
            if let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) {
                w.load_column(c, Load::More);
            }
        });
        let (w, c) = (Rc::downgrade(self), Rc::downgrade(&column));
        column.list.connect_row_activated(move |_, row| {
            let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) else {
                return;
            };
            let thread = c.threads.borrow().get(row.index() as usize).cloned();
            if let Some(thread) = thread {
                w.open_thread(thread, Target::Current);
            }
        });
        let (w, c) = (Rc::downgrade(self), Rc::downgrade(&column));
        super::on_double_click(&column.list, move |index| {
            let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) else {
                return;
            };
            let thread = c.threads.borrow().get(index).cloned();
            if let Some(thread) = thread {
                w.keep_thread(&str_of(&thread, "thread_id"));
            }
        });

        let (w, c) = (Rc::downgrade(self), Rc::downgrade(&column));
        let saved = move |minimized: bool| {
            if let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) {
                w.save_minimized(&c.spec, minimized);
            }
        };
        let w = Rc::downgrade(self);
        let turn = super::column_fold::foldable(
            &column.widget,
            &head,
            &minimize,
            &title,
            &[name, menu.upcast(), column.pager.widget.clone().upcast()],
            &column.minimized,
            self.is_minimized(&column.spec),
            move |widget, minimized| {
                if let Some(w) = w.upgrade() {
                    w.board.fit(widget, minimized);
                }
            },
            saved,
        );
        let _ = column.turn.set(turn);
        column
    }

    /// The column's menu, from its button and from a right click on its head,
    /// which is all there is of it while minimized.
    fn wire_column_menu(self: &Rc<Self>, column: &Rc<Column>, head: &gtk::Box) {
        let (w, c) = (Rc::downgrade(self), Rc::downgrade(column));
        column.menu.set_create_popup_func(move |button| {
            if let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) {
                let items = w.with_moves(&c.widget, w.column_items(&c));
                button.set_popover(Some(&menus::popover(&items)));
            }
        });
        let click = gtk::GestureClick::builder().button(3).build();
        let (w, c, over) = (Rc::downgrade(self), Rc::downgrade(column), head.downgrade());
        click.connect_pressed(move |click, _, x, y| {
            let (Some(w), Some(c), Some(over)) = (w.upgrade(), c.upgrade(), over.upgrade()) else {
                return;
            };
            click.set_state(gtk::EventSequenceState::Claimed);
            let menu = menus::popover(&w.with_moves(&c.widget, w.column_items(&c)));
            menu.set_halign(gtk::Align::Start);
            w.popup_over(over.upcast_ref(), (x, y), &menu);
        });
        head.add_controller(click);
    }

    /// Whether a column is filtered by its own menu, on its button.
    fn show_column_filter(&self, column: &Column) {
        let own = self.own_filter(&column.spec);
        let on = own.filter.is_some_and(|own| own != Filter::All) || own.attachments == Some(true);
        if on {
            column.menu.add_css_class("filter-on");
        } else {
            column.menu.remove_css_class("filter-on");
        }
    }

    /// What can be done with a column, in groups, as in Meron.
    fn column_items(self: &Rc<Self>, column: &Rc<Column>) -> menus::Groups {
        let spec = &column.spec;
        let item = |icon, text: &str, run: fn(&Rc<Window>, Rc<Column>)| {
            let (w, c) = (Rc::downgrade(self), Rc::downgrade(column));
            Item::new(icon, text, move || {
                if let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) {
                    run(&w, c);
                }
            })
        };
        let read = item(
            "meron-mail-read-symbolic",
            t("threads.actions.markAllAsRead"),
            |w, c| w.mark_read(vec![c.spec.clone()]),
        )
        // Its badge shows whenever there is something to read, but may count
        // only what is shown, where this marks the whole folder.
        .enabled(column.count.get_visible() || column.is_narrowed());
        let hide = item(
            "view-conceal-symbolic",
            t("kanban.actions.hideColumn"),
            |w, c| {
                w.change_columns(|columns| columns.retain(|other| *other != c.spec));
                w.redraw_columns();
            },
        );
        let (held, moved) = (spec.clone(), spec.clone());
        let elsewhere = self.move_to_board_item(
            move |board| columns(board).contains(&held),
            move |w, board| w.move_column_to(&moved, board),
        );
        if spec.of_chats() {
            return vec![vec![read], elsewhere.into_iter().chain([hide]).collect()];
        }

        let mut filters = Vec::new();
        if !column.minimized.get() {
            let (now, only) = self.column_filter(column);
            for (icon, text, filter) in [
                ("meron-inbox-symbolic", t("filters.all"), Filter::All),
                ("mail-unread-symbolic", t("filters.unread"), Filter::Unread),
                ("starred-symbolic", t("filters.starred"), Filter::Starred),
            ] {
                let (w, c) = (Rc::downgrade(self), Rc::downgrade(column));
                let filtered = Item::new(icon, text, move || {
                    if let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) {
                        w.filter_column(c, |own| own.filter = Some(filter));
                    }
                });
                filters.push(filtered.on(now == filter));
            }
            let (w, c) = (Rc::downgrade(self), Rc::downgrade(column));
            let attached = Item::new(
                "mail-attachment-symbolic",
                t("filters.hasAttachment"),
                move || {
                    if let (Some(w), Some(c)) = (w.upgrade(), c.upgrade()) {
                        w.filter_column(c, |own| own.attachments = Some(!only));
                    }
                },
            );
            filters.push(attached.on(only));
        }

        let folder = self.column_folder(spec);
        let role = folder.as_ref().map(|folder| str_of(folder, "role"));
        let role = role.unwrap_or_default();
        let feeds = self.column_of_feeds(spec);
        let mut acts = Vec::new();
        if self.marking_read(spec).is_some() {
            acts.push(read);
        }
        let empties = match role.as_str() {
            "trash" => Some(t("threads.actions.emptyTrash")),
            "junk" => Some(t("threads.actions.emptyJunk")),
            _ => None,
        };
        if let Some(text) = empties {
            let empty = item("edit-clear-all-symbolic", text, |w, c| {
                if let Some(folder) = w.column_folder(&c.spec) {
                    w.empty_folder(&c.spec.account, &folder);
                }
            });
            acts.push(empty.danger());
        }
        acts.push(item(
            "edit-find-symbolic",
            t("kanban.actions.search"),
            |w, c| {
                w.limit_search(Some(c.clone()));
                c.widen();
                w.board
                    .save_sensitive(c.spec.query.is_none() && !c.spec.starred());
                w.board.search.grab_focus();
                if !w.board.search.text().is_empty() {
                    w.clone().load_board();
                }
            },
        ));
        let searching = !self.board.search.text().trim().is_empty()
            && match self.board.search_column.borrow().as_ref() {
                Some(searched) => Rc::ptr_eq(searched, column),
                None => true,
            };
        if searching && spec.query.is_none() && !spec.starred() {
            acts.push(item(
                "bookmark-new-symbolic",
                t("kanban.actions.saveSearchAsColumn"),
                |w, c| w.save_search(&c.spec, &w.board.search.text()),
            ));
        }
        if spec.query.is_some() {
            acts.push(item(
                "document-edit-symbolic",
                t("kanban.actions.editSearch"),
                |w, c| w.edit_search(&c.spec),
            ));
        }

        let mut whole = vec![item(
            "view-refresh-symbolic",
            if feeds {
                t("feeds.actions.syncFeeds")
            } else {
                t("threads.actions.syncMailbox")
            },
            |w, c| w.clone().load_column(c, Load::Fetch),
        )];
        if folder.is_some() && !feeds && self.core.offers("messages.exportUids") {
            whole.push(item(
                "document-save-symbolic",
                t("folders.exportEml"),
                |w, c| {
                    let title = w.column_title(&c.spec);
                    w.export_folder(&c.spec.account, &c.spec.folder, &title);
                },
            ));
        }
        whole.extend(elsewhere);
        whole.push(hide);

        let mut own = Vec::new();
        if !spec.unified() {
            own.push(item(
                "folder-new-symbolic",
                t("folders.newFolderOrLabel"),
                |w, c| {
                    let listed = w.folders_listed(&c.spec.account);
                    let from = c.spec.clone();
                    w.make_folder(&from.account.clone(), &listed, move |w, folder| {
                        // The column goes on to it, as in Meron.
                        let mut to = from.clone();
                        to.folder = folder.to_string();
                        w.switch_column(&from, to);
                    });
                },
            ));
        }
        // The server's special folders stay, and so do those with one in
        // them.
        if let Some(folder) = folder.filter(|_| role == "folder") {
            own.push(item(
                "document-edit-symbolic",
                t("folders.rename.action"),
                |w, c| {
                    if let Some(folder) = w.column_folder(&c.spec) {
                        w.rename_folder(&c.spec.account, &folder);
                    }
                },
            ));
            let listed = self.folders_listed(&spec.account);
            if !super::folder_actions::holds_special(&listed, &folder) {
                let delete = item("user-trash-symbolic", t("folders.delete.action"), |w, c| {
                    if let Some(folder) = w.column_folder(&c.spec) {
                        let listed = w.folders_listed(&c.spec.account);
                        w.delete_folder(&c.spec.account, &listed, &folder);
                    }
                });
                own.push(delete.danger());
            }
        }
        vec![filters, acts, whole, own]
    }

    fn folders_listed(&self, account: &str) -> Vec<Value> {
        let listed = self.board.listed.borrow();
        listed.get(account).cloned().unwrap_or_default()
    }

    /// The folder a column shows, where it is one of an account: not of all
    /// of them, nor a search in it.
    fn column_folder(&self, spec: &ColumnSpec) -> Option<Value> {
        if spec.unified() || spec.of_chats() || spec.query.is_some() {
            return None;
        }
        self.folders_listed(&spec.account)
            .into_iter()
            .find(|folder| {
                super::folder_actions::same_folder(&str_of(folder, "name"), &spec.folder)
            })
    }

    /// Change what a saved search looks for.
    fn edit_search(self: &Rc<Self>, spec: &ColumnSpec) {
        let (w, spec) = (self.clone(), spec.clone());
        glib::spawn_future_local(async move {
            let typed = ask::text(
                &w.window,
                t("kanban.actions.editSearch"),
                "",
                t("kanban.actions.search"),
                spec.query.as_deref().unwrap_or_default(),
                t("buttons.save"),
            )
            .await;
            let Some(typed) = typed.map(|typed| one_line(&typed)) else {
                return;
            };
            let mut changed = spec.clone();
            changed.query = Some(typed);
            let columns = w.columns_shown();
            if columns.contains(&changed) || !columns.contains(&spec) {
                return;
            }
            w.change_columns(|columns| {
                if let Some(at) = columns.iter().position(|other| *other == spec) {
                    columns[at] = changed.clone();
                }
            });
            w.move_own_filters(&[(spec.clone(), changed.clone())]);
            w.redraw_switched(&spec, &changed);
        });
    }

    /// While a card or a column is held at the board's edge, the board
    /// scrolls that way, unless the user locked it.
    fn scroll_while_dragging(self: &Rc<Self>) {
        const EDGE: f64 = 60.0;
        const STEP: f64 = 14.0;
        let Some(scroll) = self
            .board
            .columns_box
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        else {
            return;
        };
        let at: Rc<Cell<Option<f64>>> = Rc::default();
        let over = gtk::DropControllerMotion::new();
        let (w, seen, scrolled) = (Rc::downgrade(self), at.clone(), scroll.downgrade());
        over.connect_enter(move |_, x, _| {
            if seen.replace(Some(x)).is_some() {
                return;
            }
            let Some(scroll) = scrolled.upgrade() else {
                return;
            };
            let (w, at) = (w.clone(), seen.clone());
            scroll.add_tick_callback(move |scroll, _| {
                let (Some(x), Some(w)) = (at.get(), w.upgrade()) else {
                    return glib::ControlFlow::Break;
                };
                if !w.board.lock_scroll.get() {
                    let moving = scroll.hadjustment();
                    if x < EDGE {
                        moving.set_value(moving.value() - STEP);
                    } else if x > scroll.width() as f64 - EDGE {
                        moving.set_value(moving.value() + STEP);
                    }
                }
                glib::ControlFlow::Continue
            });
        });
        let seen = at.clone();
        over.connect_motion(move |_, x, _| seen.set(Some(x)));
        over.connect_leave(move |_| at.set(None));
        scroll.add_controller(over);
    }

    /// Let the column's cards be dragged to another.
    fn carry_cards(self: &Rc<Self>, column: &Rc<Column>, made: &[usize]) {
        let threads = column.threads.borrow();
        for at in made {
            let (Some(row), Some(card)) = (
                column.list.row_at_index(*at as i32),
                threads.get(*at).and_then(Card::of),
            ) else {
                continue;
            };
            let source = gtk::DragSource::new();
            source.set_actions(gtk::gdk::DragAction::MOVE | gtk::gdk::DragAction::COPY);
            // Of this app alone: which card it is, the board knows.
            source.connect_prepare(|_, _, _| {
                let held = glib::BoxedAnyObject::new(());
                Some(gtk::gdk::ContentProvider::for_value(&held.to_value()))
            });
            let (w, from, held) = (Rc::downgrade(self), Rc::downgrade(column), row.downgrade());
            source.connect_drag_begin(move |source, _| {
                let (Some(w), Some(from), Some(row)) =
                    (w.upgrade(), from.upgrade(), held.upgrade())
                else {
                    return;
                };
                // As it looks now, before it dims.
                let picture = gtk::WidgetPaintable::new(Some(&row)).current_image();
                source.set_icon(Some(&picture), 24, 24);
                row.add_css_class("dragging");
                w.board.carried.replace(Some((from, card.clone())));
            });
            let (w, held) = (Rc::downgrade(self), row.downgrade());
            source.connect_drag_end(move |_, _, _| {
                if let Some(row) = held.upgrade() {
                    row.remove_css_class("dragging");
                }
                if let Some(w) = w.upgrade() {
                    w.board.carried.replace(None);
                    if w.board.redraw.replace(false) {
                        w.load_board();
                    }
                }
            });
            row.add_controller(source);
        }
    }

    /// Let cards of other columns be dropped on this one: moved to its
    /// folder, or copied with Ctrl held, as in Meron.
    fn take_cards(self: &Rc<Self>, column: &Rc<Column>) {
        use gtk::gdk::DragAction;
        let target = gtk::DropTarget::new(
            glib::BoxedAnyObject::static_type(),
            DragAction::MOVE | DragAction::COPY,
        );
        // With Ctrl held, copying is the one action left.
        let copies = |target: &gtk::DropTarget| {
            target
                .current_drop()
                .is_some_and(|drop| !drop.actions().contains(DragAction::MOVE))
        };
        let (w, to) = (Rc::downgrade(self), Rc::downgrade(column));
        let outcome = Rc::new(move |copy: bool| {
            let (w, to) = (w.upgrade()?, to.upgrade()?);
            let (from, card) = w.board.carried.borrow().clone()?;
            let what = dropped(&from.spec, &to.spec, &card, &w.accounts.borrow(), copy);
            Some((w, to, card, what))
        });
        let shown = outcome.clone();
        let mark = Rc::new(move |target: &gtk::DropTarget| {
            let copy = copies(target);
            if let Some((_, to, _, what)) = shown(copy) {
                if matches!(what, Dropped::Nothing | Dropped::Refused(_)) {
                    to.widget.remove_css_class("drop-here");
                } else {
                    to.widget.add_css_class("drop-here");
                }
            }
            if copy {
                DragAction::COPY
            } else {
                DragAction::MOVE
            }
        });
        let marking = mark.clone();
        target.connect_enter(move |target, _, _| marking(target));
        target.connect_motion(move |target, _, _| mark(target));
        let left = Rc::downgrade(column);
        target.connect_leave(move |_| {
            if let Some(column) = left.upgrade() {
                column.widget.remove_css_class("drop-here");
            }
        });
        target.connect_drop(move |target, _, _, _| {
            let Some((w, to, card, what)) = outcome(copies(target)) else {
                return false;
            };
            to.widget.remove_css_class("drop-here");
            match what {
                Dropped::Nothing => false,
                Dropped::Refused(why) => {
                    w.say(why);
                    false
                }
                what => {
                    let name = w.column_place(&to.spec);
                    glib::spawn_future_local(w.drop_card(card, to.spec.clone(), name, what));
                    true
                }
            }
        });
        column.widget.add_controller(target);
    }

    /// Columns are reordered by dragging them by their header, as in Meron.
    /// The column dims while it is carried, and goes along as it does (see
    /// `move_columns_live`).
    pub(super) fn make_draggable(self: &Rc<Self>, column: &gtk::Box, head: &gtk::Box) {
        let source = gtk::DragSource::new();
        source.set_actions(gtk::gdk::DragAction::MOVE);
        // Of this app alone: which column it is, the board knows.
        source.connect_prepare(|_, _, _| {
            Some(gtk::gdk::ContentProvider::for_value(&0u64.to_value()))
        });
        let (w, carried) = (Rc::downgrade(self), column.downgrade());
        source.connect_drag_begin(move |source, _| {
            let (Some(w), Some(carried)) = (w.upgrade(), carried.upgrade()) else {
                return;
            };
            let picture = gtk::WidgetPaintable::new(Some(&carried)).current_image();
            source.set_icon(Some(&picture), 24, 24);
            carried.add_css_class("dragging");
            let before = w.board.columns_drawn();
            w.board.moving.replace(Some((carried, before)));
        });
        let (w, carried) = (Rc::downgrade(self), column.downgrade());
        source.connect_drag_end(move |_, _, _| {
            if let Some(carried) = carried.upgrade() {
                carried.remove_css_class("dragging");
            }
            // Let go of elsewhere, or given up: back where it was.
            if let Some(w) = w.upgrade()
                && w.board.moving.take().is_some()
            {
                w.place_web_columns();
            }
        });
        // By its name too, which is a button.
        source.set_propagation_phase(gtk::PropagationPhase::Capture);
        head.add_controller(source);

        // One partly out of view comes into it by a click there, as in Meron.
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (w, clicked) = (Rc::downgrade(self), column.downgrade());
        click.connect_released(move |_, _, _, _| {
            if let (Some(w), Some(column)) = (w.upgrade(), clicked.upgrade()) {
                w.bring_into_view(&column);
            }
        });
        head.add_controller(click);
    }

    /// The column the focus goes to comes into view, also as one of its menus
    /// opens, its name's among them.
    fn follow_focus(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.window.connect_focus_widget_notify(move |window| {
            let Some(w) = w.upgrade().filter(|w| w.on_board()) else {
                return;
            };
            let mut at = gtk::prelude::GtkWindowExt::focus(window);
            while let Some(widget) = at {
                if widget.has_css_class("kanban-column") {
                    if let Ok(column) = widget.downcast::<gtk::Box>() {
                        w.bring_into_view(&column);
                    }
                    return;
                }
                at = widget.parent();
            }
        });
    }

    /// Scroll the board to `column`, as wide as it is once laid out: a
    /// minimized one opens as it is clicked.
    pub(super) fn bring_into_view(self: &Rc<Self>, column: &gtk::Box) {
        let (w, shown) = (Rc::downgrade(self), column.downgrade());
        crate::fold::after_layout(column, move || {
            if let (Some(w), Some(shown)) = (w.upgrade(), shown.upgrade()) {
                w.board.show_column(&shown);
            }
        });
    }

    /// While a column is dragged over the board, the others make room for it
    /// where it would land, as in Meron. It stays there once let go.
    fn move_columns_live(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(u64::static_type(), gtk::gdk::DragAction::MOVE);
        let w = Rc::downgrade(self);
        // The frame it last moved in: until the next one, the columns are
        // still where they were.
        let moved_in = Cell::new(-1);
        let follow = Rc::new(move |x: f64| {
            let action = gtk::gdk::DragAction::MOVE;
            let Some(w) = w.upgrade() else { return action };
            let Some((carried, _)) = w.board.moving.borrow().clone() else {
                return action;
            };
            let columns = &w.board.columns_box;
            let frame = columns
                .frame_clock()
                .map_or(0, |clock| clock.frame_counter());
            let drawn = w.board.columns_drawn();
            let over = drawn.iter().position(|column| {
                column
                    .compute_bounds(columns)
                    .is_some_and(|at| f64::from(at.x()) <= x && x < f64::from(at.x() + at.width()))
            });
            let from = drawn.iter().position(|column| *column == carried);
            let (Some(over), Some(from)) = (over, from) else {
                return action;
            };
            if over == from || moved_in.get() == frame {
                return action;
            }
            let landing = &drawn[over];
            let Some(at) = landing.compute_bounds(columns) else {
                return action;
            };
            let width = f64::from(at.width());
            // From the side a line begins on.
            let within = match columns.direction() {
                gtk::TextDirection::Rtl => f64::from(at.x()) + width - x,
                _ => x - f64::from(at.x()),
            };
            if passes(from < over, within, width, f64::from(carried.width())) {
                moved_in.set(frame);
                let before = if from < over {
                    Some(landing.clone())
                } else {
                    over.checked_sub(1).map(|at| drawn[at].clone())
                };
                columns.reorder_child_after(&carried, before.as_ref());
            }
            action
        });
        // Where the pointer was last, and how far the board was scrolled then:
        // held at an edge, it stays while the columns go by under it.
        let scrolled = self
            .board
            .columns_box
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .map(|scroll| scroll.hadjustment());
        let last = Rc::new(Cell::new((0.0, 0.0)));
        let follow = {
            let (last, scrolled) = (last.clone(), scrolled.clone());
            Rc::new(move |x: f64| {
                last.set((
                    x,
                    scrolled.as_ref().map_or(0.0, |scrolled| scrolled.value()),
                ));
                follow(x)
            })
        };
        if let Some(scrolled) = &scrolled {
            let follow = Rc::downgrade(&follow);
            scrolled.connect_value_changed(move |scrolled| {
                let (x, from) = last.get();
                if let Some(follow) = follow.upgrade() {
                    follow(x + scrolled.value() - from);
                }
            });
        }
        let (entered, dropped) = (follow.clone(), follow.clone());
        target.connect_enter(move |_, x, _| entered(x));
        target.connect_motion(move |_, x, _| follow(x));
        let w = Rc::downgrade(self);
        target.connect_drop(move |_, _, x, _| {
            dropped(x);
            let Some(w) = w.upgrade() else { return false };
            let Some((carried, before)) = w.board.moving.take() else {
                return false;
            };
            let now = w.board.columns_drawn();
            let Some(at) = now.iter().position(|column| *column == carried) else {
                return false;
            };
            // Beside the same one it is beside now: columns of accounts not
            // here, which aren't drawn, keep their places.
            now == before
                || match at.checked_sub(1) {
                    Some(earlier) => w.move_column(&carried, &now[earlier], true),
                    None => now
                        .get(1)
                        .is_some_and(|next| w.move_column(&carried, next, false)),
                }
        });
        // Before a web page takes what is dragged over it for its own.
        target.set_propagation_phase(gtk::PropagationPhase::Capture);
        self.board.columns_box.add_controller(target);
    }

    /// `items`, and before the last of them to move `column` a place to
    /// either side, which dragging it needs a pointer for.
    pub(super) fn with_moves(
        self: &Rc<Self>,
        column: &gtk::Box,
        mut items: menus::Groups,
    ) -> menus::Groups {
        let mirrored = column.direction() == gtk::TextDirection::Rtl;
        let beside = move |w: &Window, column: &gtk::Box, right: bool| {
            let drawn = w.board.columns_drawn();
            let at = drawn.iter().position(|other| other == column)?;
            let to = match right != mirrored {
                true => at + 1,
                false => at.checked_sub(1)?,
            };
            drawn.get(to).cloned()
        };
        let mut moves = Vec::new();
        for (icon, text, right) in [
            (
                "go-previous-symbolic",
                t("kanban.actions.moveColumnLeft"),
                false,
            ),
            (
                "go-next-symbolic",
                t("kanban.actions.moveColumnRight"),
                true,
            ),
        ] {
            if beside(self, column, right).is_none() {
                continue;
            }
            let (w, column) = (Rc::downgrade(self), column.downgrade());
            moves.push(Item::new(icon, text, move || {
                if let (Some(w), Some(column)) = (w.upgrade(), column.upgrade())
                    && let Some(landing) = beside(&w, &column, right)
                {
                    w.move_column(&column, &landing, right != mirrored);
                }
            }));
        }
        if !moves.is_empty() {
            items.insert(items.len().saturating_sub(1), moves);
        }
        items
    }

    /// Put a column before or after another, as the board and the web columns
    /// are then kept.
    fn move_column(self: &Rc<Self>, moved: &gtk::Box, landing: &gtk::Box, after: bool) -> bool {
        let mut order = self.arranged();
        let at = |order: &[Placed], widget: &gtk::Box| {
            order
                .iter()
                .position(|placed| self.widget_of(placed).as_ref() == Some(widget))
        };
        let Some(from) = at(&order, moved).filter(|_| moved != landing) else {
            return false;
        };
        let placed = order.remove(from);
        let Some(to) = at(&order, landing) else {
            return false;
        };
        order.insert(to + usize::from(after), placed);
        let mail: Vec<ColumnSpec> = order
            .iter()
            .filter_map(|placed| match placed {
                Placed::Mail(spec) => Some(spec.clone()),
                Placed::Web(_) => None,
            })
            .collect();
        if mail != self.columns_shown() {
            let mail = mail.clone();
            self.change_columns(|columns| *columns = mail);
        }
        self.keep_web_order(&order);
        self.draw_columns(&mail);
        true
    }

    /// The widget of a column, unless its account isn't here.
    pub(super) fn widget_of(&self, placed: &Placed) -> Option<gtk::Box> {
        match placed {
            Placed::Mail(spec) => {
                let columns = self.board.columns.borrow();
                let column = columns.iter().find(|column| column.spec == *spec);
                column.map(|column| column.widget.clone())
            }
            Placed::Web(id) => self.board.web.widget(id),
        }
    }

    /// Put the web columns of the board shown among its others.
    pub(super) fn place_web_columns(self: &Rc<Self>) {
        let columns = &self.board.columns_box;
        for gone in self.draw_web_columns() {
            if gone.parent().is_some() {
                columns.remove(&gone);
            }
        }
        let mut before: Option<gtk::Box> = None;
        for placed in self.arranged() {
            let Some(widget) = self.widget_of(&placed) else {
                continue;
            };
            if widget.parent().is_none() {
                columns.insert_child_after(&widget, before.as_ref());
            } else {
                columns.reorder_child_after(&widget, before.as_ref());
            }
            before = Some(widget);
        }
        self.fit_columns();
    }

    pub(super) fn load_board(self: Rc<Self>) {
        let columns = self.board.columns.borrow().clone();
        for column in columns {
            self.clone().load_column(column, Load::Quiet);
        }
    }

    /// The store changed: show it, but where it may not have all that was
    /// found.
    pub(super) fn follow_board(self: Rc<Self>) {
        let columns = self.board.columns.borrow().clone();
        for column in columns.into_iter().filter(|column| !column.live.get()) {
            self.clone().load_column(column, Load::Quiet);
        }
    }

    /// Fetch what the columns show from the servers.
    pub(super) fn fetch_board(self: Rc<Self>) {
        let columns = self.board.columns.borrow().clone();
        for column in columns {
            self.clone().load_column(column, Load::Fetch);
        }
    }

    /// Show the chats as they are known now in the columns of them.
    pub(super) fn load_chat_columns(self: &Rc<Self>) {
        let columns = self.board.columns.borrow().clone();
        for column in columns.iter().filter(|column| column.spec.of_chats()) {
            self.load_chat_column(column);
        }
    }

    fn load_chat_column(self: &Rc<Self>, column: &Rc<Column>) {
        let (board, spec) = (&self.board, &column.spec);
        // Drawn again, the column would drop the card being dragged.
        if board.carried.borrow().is_some() {
            return board.redraw.set(true);
        }
        let account = self.source_account(&spec.account).unwrap_or_default();
        column.avatar.set_text(Some(&str_of(&account, "name")));
        self.show_chat_picture(&column.avatar, &str_of(&account, "avatar"));
        let service = str_of(&account, "service");
        column.service.set_visible(!service.is_empty());
        column
            .service
            .set_icon_name(Some(super::accounts::service_icon(&service)));
        // The title leaves the service to this mark, which so has to say it.
        column
            .service
            .update_property(&[gtk::accessible::Property::Label(
                super::chats::service_name(&service),
            )]);
        column.title.set_label(&self.column_title(spec));
        column
            .title
            .set_tooltip_text(Some(&self.column_place(spec)));
        let all = self.chats_of(&[spec.source()]);
        let unread = Window::news_among(&all);
        column.count.set_label(&unread.to_string());
        column.count.set_visible(unread > 0);

        let searched = board.search_column.borrow().clone();
        let searched = searched.is_none_or(|at| Rc::ptr_eq(&at, column));
        let typed = board.search.text();
        let words = if searched { typed.trim() } else { "" };
        let says = if all.is_empty() {
            self.no_chats_text(&spec.account)
        } else if words.is_empty() {
            t("empty.noChats").to_string()
        } else {
            t("chats.noResults").to_string()
        };
        // Chats have no stars: filtered by them, there are none to show.
        let says = match board.filter.get() {
            Filter::Starred if !all.is_empty() => t("empty.noStarredItems").to_string(),
            Filter::Unread if !all.is_empty() && words.is_empty() => {
                t("kanban.emptyUnreadColumn").to_string()
            }
            _ => says,
        };
        let chats = self.chats_passing(all, board.filter.get(), words);
        let shown = column.threads.borrow().clone();
        if shown != chats || chats.is_empty() {
            self.clone().fill_list(&column.list, &shown, &chats);
            column.list.set_placeholder(Some(&nothing_here(&says)));
            column.threads.replace(chats);
        }
    }

    /// What a column shows: by its own menu, or the board's filters.
    fn column_filter(&self, column: &Column) -> (Filter, bool) {
        let own = self.own_filter(&column.spec);
        (
            own.filter.unwrap_or(self.board.filter.get()),
            own.attachments.unwrap_or(self.board.attachments_only.get()),
        )
    }

    fn load_column(self: Rc<Self>, column: Rc<Column>, load: Load) {
        if column.spec.of_chats() {
            return self.load_chat_column(&column);
        }
        let typed = self.board.search.text().to_string();
        let (filter, attachments) = self.column_filter(&column);
        // The search applies to every column, or only the one it is limited to.
        let searched = self
            .board
            .search_column
            .borrow()
            .as_ref()
            .is_none_or(|c| Rc::ptr_eq(c, &column));
        let query = narrowed(
            column.spec.query.as_deref(),
            if searched { &typed } else { "" },
        );
        // Another search or filter makes it another list.
        let asked = Some((query.clone(), filter, attachments));
        if *column.asked.borrow() != asked {
            column.asked.replace(asked.clone());
            column.live.set(false);
            column.pager.restart();
            if searched
                && !typed.trim().is_empty()
                && !column.spec.starred()
                && load != Load::Fetch
                && self.searches_server(&column.spec.account)
            {
                let (w, at) = (Rc::downgrade(&self), Rc::downgrade(&column));
                column.pager.search(move || {
                    if let (Some(w), Some(column)) = (w.upgrade(), at.upgrade()) {
                        w.load_column(column, Load::Fetch);
                    }
                });
            }
        }
        let more = match load {
            Load::More => match column.pager.begin() {
                Some(more) => Some(more),
                None => return,
            },
            _ => None,
        };
        let limit = column.pager.limit();
        let seq = column.loads_started.get() + 1;
        column.loads_started.set(seq);
        if load == Load::Fetch {
            column.fetch_started.set(seq);
            column.pager.asked();
        }
        let since = self.board.marks.now();
        let was_live = column.live.get();
        glib::spawn_future_local(async move {
            let (method, mut params) = reading(&column.spec, &query, filter.name(), attachments);
            params["refresh"] = json!(load == Load::Fetch);
            match &more {
                Some(more) => params["before_cursor"] = json!(more.cursor),
                // Redrawn, it goes as far as it did.
                None => params["limit"] = json!(limit),
            }
            let result = self.core.call(method, params).await;
            let board = &self.board;
            // The servers' answer to a search shows over a redraw of what is
            // stored, which has less.
            let live_search = load == Load::Fetch && !query.is_empty();
            // Another search, filter or column to search makes it another
            // list, which this says nothing of.
            let current = board.search.text() == typed
                && *column.asked.borrow() == asked
                && self.column_filter(&column) == (filter, attachments);
            // Asked again since, the servers' later answer is the one to show.
            if live_search && seq < column.fetch_started.get() {
                return;
            }
            if live_search && current {
                column.pager.searched();
            }
            let result = match result {
                Ok(result) => result,
                Err(err) => {
                    if let Some(more) = &more {
                        column.pager.failed(more);
                    }
                    self.say(&plain(&err));
                    // Nothing more comes: what is stored is all there is.
                    if live_search && more.is_none() && current {
                        self.load_column(column, Load::Quiet);
                    }
                    return;
                }
            };
            if !current {
                // Nothing if it is another list by now.
                if let Some(more) = &more {
                    column.pager.end(more);
                }
                return;
            }
            if let Some(more) = &more
                && !column.pager.follows(more)
            {
                return;
            }
            // Never fetched, it isn't empty yet: what comes in is told.
            if result["folder_synced"] == false
                && load != Load::Fetch
                && !column.fetched.replace(true)
            {
                self.clone().load_column(column.clone(), Load::Fetch);
            }
            if live_search && super::more::is_partial_search(&result) {
                self.say(t("threads.searchServerUnavailable"));
            }
            // The servers answered while the store was read, which may have
            // less.
            let outdone = load == Load::Quiet && column.live.get() && !was_live;
            if outdone || (seq < column.load_shown.get() && !live_search) {
                if let Some(more) = &more {
                    column.pager.end(more);
                }
                return;
            }
            // Drawn again, the column would drop the card being dragged.
            if board.carried.borrow().is_some() {
                board.redraw.set(true);
                if let Some(more) = &more {
                    column.pager.end(more);
                }
                return;
            }
            column.load_shown.set(seq.max(column.load_shown.get()));
            if more.is_none() {
                column
                    .live
                    .set(live_search && searched && !typed.trim().is_empty());
            }
            let page = &result[if column.spec.starred() {
                "items"
            } else {
                "threads"
            }];
            let mut threads = page.as_array().cloned().unwrap_or_default();
            let mut stored = column.stored.borrow_mut();
            stored.keep(&threads, since, more.is_some());
            drop(stored);
            self.show_marked(&mut threads, since);
            let shown = column.threads.borrow().clone();
            let next = str_of(&result, "next_cursor");
            let threads = match &more {
                Some(more) => {
                    let threads = super::more::joined(shown.clone(), threads);
                    let count = threads.len() - shown.len();
                    let partly = super::more::is_partial(&result);
                    column.pager.grew(more, next, count, partly);
                    threads
                }
                None => {
                    column.pager.reread(next);
                    threads
                }
            };
            // The folder's own count, where the column shows all of it.
            let counted = result["folder_unread"].as_u64();
            let counted = counted.filter(|_| query.is_empty()).map(|unread| {
                // A later page counts only the accounts it is from.
                let mut all = match &more {
                    Some(_) => column.counted.take().unwrap_or_default(),
                    None => BTreeMap::new(),
                };
                let by_account = result["folder_unreads"].as_object();
                match by_account.filter(|_| column.spec.unified()) {
                    Some(by_account) => all.extend(by_account.iter().map(|(account, unread)| {
                        (account.clone(), (unread.as_u64().unwrap_or(0), since))
                    })),
                    None => {
                        all.insert(column.spec.account.clone(), (unread, since));
                    }
                }
                all
            });
            column.counted.replace(counted);
            self.show_column_count(&column, &threads);
            let made = self.clone().fill_list(&column.list, &shown, &threads);
            // Emptied, a list lets go of what it says when empty.
            let says = if column.pager.is_searching() {
                t("crypto.lookup.searching")
            } else if !query.is_empty() || attachments {
                t("empty.noMatchingMail")
            } else {
                match filter {
                    Filter::Unread => t("kanban.emptyUnreadColumn"),
                    Filter::Starred => t("kanban.emptyStarredColumn"),
                    Filter::All => t("empty.nothingHereYet"),
                }
            };
            column.list.set_placeholder(Some(&nothing_here(says)));
            *column.threads.borrow_mut() = threads;
            self.carry_cards(&column, &made);
        });
    }
}

/// The wheel with Shift held moves the board sideways, wherever the pointer
/// is. GTK does so by itself only beside the columns: a list that scrolls up
/// and down keeps the event, though it has nowhere to go sideways.
fn scroll_sideways_with_shift(scroll: &gtk::ScrolledWindow) {
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    let scrolls = scroll.downgrade();
    wheel.connect_scroll(move |wheel, _, dy| {
        let shift = gtk::gdk::ModifierType::SHIFT_MASK;
        let Some(scroll) = scrolls.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let across = scroll.hadjustment();
        // A board that fits leaves it to what is in the columns.
        if !wheel.current_event_state().contains(shift)
            || across.upper() - across.lower() <= across.page_size()
        {
            return glib::Propagation::Proceed;
        }
        // As far as GTK's own scrolling goes.
        let step = match wheel.unit() {
            gtk::gdk::ScrollUnit::Wheel => across.page_size().powf(2.0 / 3.0),
            _ => 2.5,
        };
        across.set_value(across.value() + dy * step);
        glib::Propagation::Stop
    });
    scroll.add_controller(wheel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_of_something_else_keeps_its_own_filter() {
        let spec = |folder| ColumnSpec::new("ann@example.com", folder);
        let unread = OwnFilter {
            filter: Some(Filter::Unread),
            attachments: None,
        };
        let own = HashMap::from([(spec("A"), unread)]);
        let now = moved_filters(&own, &[(spec("A"), spec("B")), (spec("B"), spec("A"))]);
        assert_eq!(now, HashMap::from([(spec("B"), unread)]));
        let now = moved_filters(&own, &[(spec("A"), spec("C"))]);
        assert_eq!(now.get(&spec("C")), Some(&unread));
        // One that had none doesn't take on what was left there.
        assert!(moved_filters(&own, &[(spec("C"), spec("A"))]).is_empty());
    }

    #[test]
    fn a_search_narrows_the_saved_one() {
        assert_eq!(narrowed(None, " bob "), "bob");
        assert_eq!(narrowed(Some("from:ann"), " "), "from:ann");
        assert_eq!(narrowed(Some("a OR b"), "bob"), "a OR b\nAND bob");
        assert_eq!(narrowed(Some("a"), "OR OR bob"), "a\nAND bob");
        assert_eq!(narrowed(Some("a"), "ORDER"), "a\nAND ORDER");
        assert_eq!(narrowed(Some("a"), "OR"), "a");
    }

    #[test]
    fn a_column_is_read_from_where_it_shows() {
        let (method, params) = reading(&ColumnSpec::everywhere("sent"), "", "unread", false);
        assert_eq!(method, "messages.unifiedRecent");
        assert_eq!(params["folder_role"], "sent");
        let some =
            json!({ "ok": false, "failures": [{ "account_id": "a", "message": "Offline" }] });
        assert_eq!(refused(&some), [("a".to_string(), "Offline".to_string())]);
        assert!(refused(&json!({ "ok": true, "failures": [] })).is_empty());
        assert!(refused(&json!({ "ok": true })).is_empty());
        assert_eq!(params["filter"], "unread");
        let (method, params) = reading(&ColumnSpec::new("a", "Work"), "x", "", true);
        assert_eq!(method, "messages.recent");
        assert_eq!(params["folder"], "Work");
        assert_eq!(params["attachments"], true);
        let starred = ColumnSpec::everywhere("starred");
        assert_eq!(reading(&starred, "", "", false).0, "mail.starredItems");
    }

    #[test]
    fn a_carried_column_changes_places_once() {
        // As wide as the other, wide over narrow, and narrow over wide.
        for (width, carried) in [(360.0, 360.0), (48.0, 360.0), (360.0, 48.0)] {
            let mut x = 0.0;
            while x < width {
                // Where the pointer is over the other one after it moved, if
                // it still is, doesn't send them back.
                let after = x + carried + 8.0;
                if passes(true, x, width, carried) && after < width {
                    assert!(
                        !passes(false, after, width, carried),
                        "{width} {carried} {x}"
                    );
                }
                let after = x - carried - 8.0;
                if passes(false, x, width, carried) && after >= 0.0 {
                    assert!(
                        !passes(true, after, width, carried),
                        "{width} {carried} {x}"
                    );
                }
                x += 1.0;
            }
            assert!(passes(true, width - 1.0, width, carried));
            assert!(passes(false, 0.0, width, carried));
        }
    }
}
