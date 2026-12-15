//! The rules of the conversation tabs, apart from the window: which tab a
//! picked conversation shows in, where tabs open, and how the preview tab is
//! kept. Meron's spec/tabs.json describes them for every frontend; the tests
//! below replay it.
//!
//! The preview tab follows the selection in a list, its title in italics. A
//! double click, or "Keep Open", keeps it: it stays as it is, and the next
//! pick opens a new preview tab. A conversation kept in a tab shows there,
//! never twice.

use adw::prelude::*;
use std::cell::RefCell;

/// The tab row the rules work on: the window's tab view, or a stand-in in
/// tests. Each tab knows the conversation it shows, if any ("" for none).
pub trait View {
    type Page: Clone + PartialEq;
    type Content;
    fn pages(&self) -> Vec<Self::Page>;
    fn thread(&self, page: &Self::Page) -> String;
    fn insert_first(&self, thread: &str, content: Self::Content) -> Self::Page;
    fn append(&self, thread: &str, content: Self::Content) -> Self::Page;
    fn replace(&self, page: &Self::Page, thread: &str, content: Self::Content);
    fn select(&self, page: &Self::Page);
}

/// The preview tab, while there is one, and what it shows. Borrows are kept
/// short, as the tab view's own handlers may ask about it.
pub struct Preview<P> {
    page: RefCell<Option<P>>,
    /// The conversation it shows once loaded.
    shows: RefCell<Option<String>>,
    /// One to keep as soon as it is shown: a double click lands before the
    /// conversation does.
    keep_pending: RefCell<Option<String>>,
}

impl<P> Default for Preview<P> {
    fn default() -> Self {
        Self {
            page: RefCell::default(),
            shows: RefCell::default(),
            keep_pending: RefCell::default(),
        }
    }
}

impl<P: Clone + PartialEq> Preview<P> {
    pub fn page(&self) -> Option<P> {
        self.page.borrow().clone()
    }

    /// The tab other than the preview one showing `thread`, if any. No
    /// conversation ("") is in none, though drafts show it.
    pub fn kept<V: View<Page = P>>(&self, view: &V, thread: &str) -> Option<P> {
        if thread.is_empty() {
            return None;
        }
        let preview = self.page();
        view.pages()
            .into_iter()
            .find(|page| Some(page) != preview.as_ref() && view.thread(page) == thread)
    }

    /// Show a picked conversation in the preview tab, opening one first in
    /// the row when there is none. Returns it, and whether it was kept too.
    pub fn show<V: View<Page = P>>(
        &self,
        view: &V,
        thread: &str,
        content: V::Content,
    ) -> (P, bool) {
        let page = match self.page() {
            Some(page) => {
                view.replace(&page, thread, content);
                page
            }
            None => {
                let page = view.insert_first(thread, content);
                self.page.replace(Some(page.clone()));
                page
            }
        };
        view.select(&page);
        self.shows.replace(Some(thread.to_string()));
        // A double click on another conversation was overtaken by this pick.
        let pending = self.keep_pending.borrow().as_deref() == Some(thread);
        if !pending {
            self.keep_pending.replace(None);
        }
        (page, pending && self.keep().is_some())
    }

    /// Open a conversation in a tab of its own, at the end of the row. The
    /// one the preview tab shows moves there instead: the preview tab is
    /// kept, rather than showing it twice.
    pub fn open<V: View<Page = P>>(&self, view: &V, thread: &str, content: V::Content) -> P {
        if let Some(page) = self.keep_shown(thread) {
            view.select(&page);
            return page;
        }
        let page = view.append(thread, content);
        view.select(&page);
        page
    }

    /// Keep the conversation a double click picked: the preview tab showing
    /// it now, or as soon as it does. Returns the tab kept now.
    pub fn keep_thread<V: View<Page = P>>(&self, view: &V, thread: &str) -> Option<P> {
        if self.shows.borrow().as_deref() == Some(thread) && self.page.borrow().is_some() {
            return self.keep();
        }
        // Kept already: nothing will load to keep.
        if self.kept(view, thread).is_some() {
            return None;
        }
        self.keep_pending.replace(Some(thread.to_string()));
        None
    }

    /// Keep the preview tab if it shows `thread`. Returns it.
    pub fn keep_shown(&self, thread: &str) -> Option<P> {
        if self.shows.borrow().as_deref() != Some(thread) {
            return None;
        }
        self.keep()
    }

    /// A double click on `thread` needs no more keeping: it is in a tab of
    /// its own already.
    pub fn drop_pending(&self, thread: &str) {
        if self.keep_pending.borrow().as_deref() == Some(thread) {
            self.keep_pending.replace(None);
        }
    }

    /// Turn the preview tab into a kept one. Returns it.
    pub fn keep(&self) -> Option<P> {
        // A double click on another conversation, still loading, stands.
        let shows = self.shows.take();
        if shows.is_some() && *self.keep_pending.borrow() == shows {
            self.keep_pending.replace(None);
        }
        self.page.take()
    }

    /// Forget the preview tab once closed. Returns whether it was that one.
    pub fn closed(&self, page: &P) -> bool {
        if self.page.borrow().as_ref() != Some(page) {
            return false;
        }
        self.page.replace(None);
        self.shows.replace(None);
        true
    }
}

/// The window's tabs. Each shows its content in a slot, so the preview tab
/// can show the next pick in place; the conversation is the tab's keyword.
impl View for adw::TabView {
    type Page = adw::TabPage;
    type Content = gtk::Widget;

    fn pages(&self) -> Vec<adw::TabPage> {
        (0..self.n_pages()).map(|at| self.nth_page(at)).collect()
    }

    fn thread(&self, page: &adw::TabPage) -> String {
        page.keyword().map(String::from).unwrap_or_default()
    }

    fn insert_first(&self, thread: &str, content: gtk::Widget) -> adw::TabPage {
        let page = self.insert(&adw::Bin::builder().child(&content).build(), 0);
        page.set_keyword(thread);
        page
    }

    fn append(&self, thread: &str, content: gtk::Widget) -> adw::TabPage {
        let page = self.append(&adw::Bin::builder().child(&content).build());
        page.set_keyword(thread);
        page
    }

    fn replace(&self, page: &adw::TabPage, thread: &str, content: gtk::Widget) {
        if let Ok(slot) = page.child().downcast::<adw::Bin>() {
            slot.set_child(Some(&content));
        }
        page.set_keyword(thread);
    }

    fn select(&self, page: &adw::TabPage) {
        self.set_selected_page(page);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::cell::Cell;

    /// Tabs as (id, conversation), and the one selected.
    #[derive(Default)]
    struct Row {
        pages: RefCell<Vec<(u32, String)>>,
        selected: Cell<Option<u32>>,
        next: Cell<u32>,
    }

    impl Row {
        fn add(&self, at: Option<usize>, thread: &str) -> u32 {
            let id = self.next.get();
            self.next.set(id + 1);
            let mut pages = self.pages.borrow_mut();
            let at = at.unwrap_or(pages.len());
            pages.insert(at, (id, thread.to_string()));
            id
        }

        /// As in a tab view, closing the selected tab selects a neighbour.
        fn close(&self, page: u32) {
            let mut pages = self.pages.borrow_mut();
            let Some(at) = pages.iter().position(|(id, _)| *id == page) else {
                return;
            };
            pages.remove(at);
            if self.selected.get() == Some(page) {
                let next = pages.get(at).or(pages.last()).map(|(id, _)| *id);
                self.selected.set(next);
            }
        }
    }

    impl View for Row {
        type Page = u32;
        type Content = ();
        fn pages(&self) -> Vec<u32> {
            self.pages.borrow().iter().map(|(id, _)| *id).collect()
        }
        fn thread(&self, page: &u32) -> String {
            let pages = self.pages.borrow();
            let found = pages.iter().find(|(id, _)| id == page);
            found.map(|(_, thread)| thread.clone()).unwrap_or_default()
        }
        fn insert_first(&self, thread: &str, _: ()) -> u32 {
            self.add(Some(0), thread)
        }
        fn append(&self, thread: &str, _: ()) -> u32 {
            self.add(None, thread)
        }
        fn replace(&self, page: &u32, thread: &str, _: ()) {
            let mut pages = self.pages.borrow_mut();
            if let Some(entry) = pages.iter_mut().find(|(id, _)| id == page) {
                entry.1 = thread.to_string();
            }
        }
        fn select(&self, page: &u32) {
            self.selected.set(Some(*page));
        }
    }

    /// A tab as the spec writes it: its conversation, "~" in front for the
    /// preview tab.
    fn tab_name(row: &Row, preview: &Preview<u32>, page: u32) -> String {
        let mark = if preview.page() == Some(page) {
            "~"
        } else {
            ""
        };
        format!("{mark}{}", row.thread(&page))
    }

    /// The list the spec's conversations are in, in its order.
    const LIST: [&str; 3] = ["a", "b", "c"];

    /// What the window does for each step (see open_thread, show, and the
    /// double click and close handlers). Conversations load at once here.
    /// `selected` is the list row the keyboard is on: the arrow keys move it
    /// and Return opens the conversation there, as a click does.
    fn run(row: &Row, preview: &Preview<u32>, selected: &mut String, step: &str, thread: &str) {
        let (step, thread) = match step {
            "next" | "previous" => {
                let at = LIST.iter().position(|item| item == selected).unwrap_or(0);
                let at = if step == "next" {
                    (at + 1).min(LIST.len() - 1)
                } else {
                    at.saturating_sub(1)
                };
                ("pick", LIST[at])
            }
            _ => (step, thread),
        };
        if matches!(step, "pick" | "keep" | "open") {
            *selected = thread.to_string();
        }
        match step {
            "pick" | "open" => {
                if let Some(page) = preview.kept(row, thread) {
                    row.select(&page);
                } else if step == "pick" {
                    preview.show(row, thread, ());
                } else {
                    preview.open(row, thread, ());
                }
            }
            "keep" => {
                preview.keep_thread(row, thread);
            }
            "keepTab" => {
                preview.keep();
            }
            "close" => {
                let page = if thread == "~" {
                    preview.page()
                } else {
                    row.pages()
                        .into_iter()
                        .find(|page| row.thread(page) == thread)
                };
                let page = page.expect("a tab to close");
                row.close(page);
                preview.closed(&page);
            }
            other => panic!("unknown step {other}"),
        }
    }

    /// Meron's spec/tabs.json, from the checkout this is built against.
    fn spec() -> Value {
        let path = concat!(env!("MERON_DIR"), "/spec/tabs.json");
        let text = std::fs::read_to_string(path).unwrap_or_else(|err| {
            panic!("{path}: {err}; build against a Meron commit that has it (see meron.rev)")
        });
        serde_json::from_str(&text).expect("spec/tabs.json is JSON")
    }

    #[test]
    fn tabs_follow_merons_spec() {
        let spec = spec();
        let scenarios = spec["scenarios"].as_array().expect("scenarios");
        assert!(!scenarios.is_empty());
        for scenario in scenarios {
            let name = scenario["name"].as_str().unwrap_or_default();
            let (row, preview) = (Row::default(), Preview::default());
            let mut selected = String::new();
            for step in scenario["steps"].as_array().expect("steps") {
                let action = step["do"].as_str().expect("do");
                let thread = step["thread"].as_str().unwrap_or_default();
                run(&row, &preview, &mut selected, action, thread);
                let at = format!("{name}: after {action} {thread}");
                if let Some(tabs) = step["tabs"].as_array() {
                    let want: Vec<&str> = tabs.iter().filter_map(Value::as_str).collect();
                    let have: Vec<String> = row
                        .pages()
                        .into_iter()
                        .map(|page| tab_name(&row, &preview, page))
                        .collect();
                    assert_eq!(have, want, "{at}");
                }
                if let Some(active) = step["active"].as_str() {
                    let have = row
                        .selected
                        .get()
                        .map(|page| tab_name(&row, &preview, page));
                    assert_eq!(have.as_deref(), Some(active), "{at}");
                }
            }
        }
    }

    #[test]
    fn a_double_click_before_the_conversation_loads_keeps_it_once_shown() {
        let (row, preview) = (Row::default(), Preview::default());
        assert_eq!(preview.keep_thread(&row, "a"), None);
        let (page, kept) = preview.show(&row, "a", ());
        assert!(kept);
        assert_eq!(preview.page(), None);
        assert_eq!(preview.kept(&row, "a"), Some(page));
    }

    #[test]
    fn keeping_one_conversation_leaves_a_double_click_on_another_pending() {
        let (row, preview) = (Row::default(), Preview::default());
        preview.show(&row, "a", ());
        assert_eq!(preview.keep_thread(&row, "b"), None);
        let a = preview.keep().expect("the preview tab");
        let (b, kept) = preview.show(&row, "b", ());
        assert!(kept);
        assert_ne!(a, b);
        assert_eq!(preview.page(), None);
    }

    #[test]
    fn a_double_click_on_a_kept_conversation_leaves_no_keep_behind() {
        let (row, preview) = (Row::default(), Preview::default());
        let a = preview.open(&row, "a", ());
        assert_eq!(preview.keep_thread(&row, "a"), None);
        row.close(a);
        let (_, kept) = preview.show(&row, "a", ());
        assert!(!kept);
        assert!(preview.page().is_some());
    }

    #[test]
    fn no_conversation_is_kept_in_a_draft() {
        let (row, preview) = (Row::default(), Preview::default());
        row.append("", ());
        assert_eq!(preview.kept(&row, ""), None);
    }
}
