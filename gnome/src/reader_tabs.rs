//! The tabs of the reading pane: opening, keeping and closing them. The rules they
//! follow are in tabs.rs.

use super::i18n::{Msg, msg, t};
use super::{Window, label};
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;

/// Where an opened conversation goes: the "Current" tab, or a tab of its own.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Target {
    Current,
    NewTab,
}

/// The last line of the following tab's tooltip.
const PREVIEW_HINT: Msg = msg("chat.previewTabHint");

impl Window {
    /// Close the conversations of an account that is gone.
    pub(super) fn close_tabs_of(&self, account: &str) {
        let of_account = format!("{account}#");
        self.close_tabs(|thread| thread.starts_with(&of_account));
    }

    /// Close the tabs and windows showing a conversation that `gone` says is
    /// no more.
    pub(super) fn close_tabs(&self, gone: impl Fn(&str) -> bool) {
        self.close_tabs_but(None, gone);
    }

    /// The same, leaving `but` as it is.
    pub(super) fn close_tabs_but(&self, but: Option<&adw::TabPage>, gone: impl Fn(&str) -> bool) {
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

    /// Whether the reading pane is on screen: in the mail view, or beside
    /// the board when a conversation is open there.
    pub(super) fn reader_shown(&self) -> bool {
        match self.views.visible_child_name().as_deref() {
            Some("mail") => true,
            Some("board") => self.board.shows_reader(),
            _ => false,
        }
    }

    /// Show the next tab (or the previous one), going round at the ends.
    pub(super) fn step_tab(&self, step: i32) {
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
    pub(super) fn show(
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
    pub(super) fn keep_thread(&self, thread_id: &str) {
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

    pub(super) fn kept(&self, page: &adw::TabPage) {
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
    pub(super) fn drop_pick(&self) {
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
    pub(super) fn mark_preview_tab(&self) {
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

    pub(super) fn open_tab(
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
    pub(super) fn reveal_reader(self: &Rc<Self>) {
        if self.on_calendar() {
            self.leave_full_calendar();
        }
        if self.on_chats() {
            self.show_board(false);
        }
        self.inner.set_show_content(true);
        self.board.show_reader(true);
    }
}
