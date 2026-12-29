//! The Tasks button over a conversation, as in Meron: lit while the
//! conversation has an open task, which a press completes. The next press opens
//! that task again rather than filing a copy. A right click asks which list to
//! file it in, or when to be reminded of it.

use super::i18n::plain;
use super::menus::{self, Item};
use super::*;

/// The conversation of `thread`, whichever folder it is seen in, as the core
/// tells them apart: a key by UID means nothing outside its folder.
fn conversation(thread: &str) -> String {
    match (thread.split_once('#'), thread.rsplit_once('#')) {
        (Some((account, rest)), Some((_, key))) if rest.contains('#') && key.starts_with("t.") => {
            format!("{account}#{key}")
        }
        _ => thread.to_string(),
    }
}

/// What is being filed in Tasks, by conversation.
#[derive(Default)]
pub struct Filing {
    /// Those whose tasks are being changed.
    busy: RefCell<std::collections::HashSet<String>>,
    /// The notices of those just filed, which offer to be reminded of them.
    notices: RefCell<std::collections::HashMap<String, glib::WeakRef<adw::Toast>>>,
}

/// While it is held, a conversation's tasks are changed by no one else here.
pub struct Held(Rc<Filing>, String);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.busy.borrow_mut().remove(&self.1);
    }
}

impl Filing {
    /// Waits until nothing else is changing the tasks of `thread`: each looks
    /// for an open one first, and two at once would make a copy.
    pub async fn hold(self: &Rc<Self>, thread: &str) -> Held {
        let of = conversation(thread);
        while !self.busy.borrow_mut().insert(of.clone()) {
            glib::timeout_future(std::time::Duration::from_millis(30)).await;
        }
        Held(self.clone(), of)
    }

    fn offered(&self, thread: &str, notice: &adw::Toast) {
        let mut notices = self.notices.borrow_mut();
        notices.retain(|_, notice| notice.upgrade().is_some());
        notices.insert(conversation(thread), notice.downgrade());
    }

    /// The task of `thread` was completed or deleted: there may be nothing
    /// left to be reminded of.
    pub fn withdraw(&self, thread: &str) {
        let notice = self.notices.borrow_mut().remove(&conversation(thread));
        if let Some(notice) = notice.and_then(|notice| notice.upgrade()) {
            notice.dismiss();
        }
    }
}

/// The task a press is about: the one still open, or else the one completed
/// last.
fn task_of(tasks: &Value) -> Option<&Value> {
    let tasks = tasks["tasks"].as_array()?;
    let open = tasks.iter().find(|task| task["done"] != true);
    open.or_else(|| {
        tasks
            .iter()
            .max_by_key(|task| task["completed_at"].as_i64().unwrap_or(0))
    })
}

fn is_open(task: Option<&Value>) -> bool {
    task.is_some_and(|task| task["done"] != true)
}

/// The list a new task goes in: the one shown in Tasks, else the default one,
/// or the first that can be changed if that one can't.
fn list_for(lists: &Value, picked: &str) -> Option<String> {
    let ids: Vec<String> = writable(lists).map(|list| str_of(list, "id")).collect();
    let shown = task_lists::shown_list(lists, picked);
    let default = str_of(lists, "default_list_id");
    [shown, default]
        .into_iter()
        .find(|id| ids.contains(id))
        .or_else(|| ids.first().cloned())
}

fn writable(lists: &Value) -> impl Iterator<Item = &Value> {
    let lists = lists["lists"].as_array().into_iter().flatten();
    lists.filter(|list| list["read_only"] != true)
}

fn show(button: &gtk::Button, open: bool) {
    if open {
        button.add_css_class("in-tasks");
    } else {
        button.remove_css_class("in-tasks");
    }
    button.set_tooltip_text(Some(if open {
        t("tasks.completeThreadTask")
    } else {
        t("tasks.addFromMessage")
    }));
}

fn heading(text: &str) -> gtk::Label {
    let heading = label(text, &["caption-heading", "dim-label"]);
    heading.set_margin_start(10);
    heading.set_margin_top(4);
    heading.set_margin_bottom(4);
    heading
}

impl Window {
    /// Makes `button` the Tasks button of a conversation.
    pub fn follow_task(
        self: &Rc<Self>,
        button: &gtk::Button,
        title: &str,
        account: &str,
        thread: &str,
    ) {
        // Reads can overlap: only the latest is shown.
        let reads = Rc::new(Cell::new(0u32));
        let look: Rc<dyn Fn()> = {
            let (w, button) = (Rc::downgrade(self), button.downgrade());
            let thread = thread.to_string();
            Rc::new(move || {
                let Some(w) = w.upgrade() else { return };
                let (button, reads) = (button.clone(), reads.clone());
                let params = json!({ "thread_id": thread });
                let read = reads.get() + 1;
                reads.set(read);
                glib::spawn_future_local(async move {
                    let Ok(tasks) = w.core.call("tasks.forThread", params).await else {
                        return;
                    };
                    if let Some(button) = button.upgrade()
                        && reads.get() == read
                    {
                        show(&button, is_open(task_of(&tasks)));
                    }
                });
            })
        };
        look();
        self.task_watches.add(&look);

        let right = gtk::GestureClick::builder()
            .button(gtk::gdk::BUTTON_SECONDARY)
            .build();
        let (w, of) = (
            Rc::downgrade(self),
            [title, account, thread].map(str::to_string),
        );
        let offer = Rc::new(move |button: &gtk::Widget, at: (f64, f64)| {
            let Some(w) = w.upgrade() else { return };
            let (of, button) = (of.clone(), button.downgrade());
            glib::spawn_future_local(async move {
                match w.task_choices(&of).await {
                    Ok(choices) => {
                        // Not over another tab.
                        if let Some(button) = button.upgrade().filter(|button| button.is_mapped()) {
                            menus::show_in(&menus::popover(&choices), &button, at);
                        }
                    }
                    Err(err) => w.say(&plain(&err)),
                }
            });
        });
        let asked = offer.clone();
        right.connect_pressed(move |press, _, x, y| {
            press.set_state(gtk::EventSequenceState::Claimed);
            if let Some(button) = press.widget() {
                asked(&button, (x, y));
            }
        });
        button.add_controller(right);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |keys, key, _, held| {
            let asks = key == gtk::gdk::Key::Menu
                || (key == gtk::gdk::Key::F10 && held.contains(gtk::gdk::ModifierType::SHIFT_MASK));
            match keys.widget() {
                Some(button) if asks => {
                    offer(&button, (0.0, f64::from(button.height())));
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        button.add_controller(keys);

        let w = Rc::downgrade(self);
        let (title, account) = (title.to_string(), account.to_string());
        let thread = thread.to_string();
        // A second press while the first is still at it is dropped.
        let busy = Rc::new(Cell::new(false));
        // Holding `look`, it is told of changes for as long as the button is there.
        button.connect_clicked(move |button| {
            let lit = button.has_css_class("in-tasks");
            let Some(w) = w.upgrade() else { return };
            if busy.replace(true) {
                return;
            }
            let (busy, look) = (busy.clone(), look.clone());
            let (title, account, thread) = (title.clone(), account.clone(), thread.clone());
            glib::spawn_future_local(async move {
                if let Err(err) = w.press_task(&title, &account, &thread, lit).await {
                    w.say(&plain(&err));
                }
                busy.set(false);
                look();
            });
        });
    }

    /// Complete the conversation's open task, open its completed one again, or
    /// file its first. Never the opposite of what the button offered, `lit` or
    /// not, before it heard of a change.
    async fn press_task(
        self: &Rc<Self>,
        title: &str,
        account: &str,
        thread: &str,
        lit: bool,
    ) -> Result<(), String> {
        let held = self.filing.hold(thread).await;
        // Read anew: it may have just changed elsewhere.
        let of = json!({ "thread_id": thread });
        let tasks = self.core.call("tasks.forThread", of).await?;
        if let Some(task) = task_of(&tasks) {
            let open = is_open(Some(task));
            if lit && !open {
                return Ok(());
            }
            let lists = self.core.call("tasks.lists", json!({})).await?;
            let fixed = lists["lists"].as_array().is_some_and(|lists| {
                lists
                    .iter()
                    .any(|list| list["id"] == task["list_id"] && list["read_only"] == true)
            });
            if !fixed && lit == open {
                let params = json!({ "task_id": task["id"], "done": open });
                self.core.call("tasks.setDone", params).await?;
                if open {
                    self.filing.withdraw(thread);
                    self.say(t("tasks.taskCompleted"));
                }
                return Ok(());
            }
            // One that wasn't known of, or is in a list that can't be changed,
            // is only pointed out.
            if open {
                self.say(t("tasks.alreadyInTasks"));
                return Ok(());
            }
        }
        if lit {
            return Ok(());
        }
        drop(held);
        self.add_to_tasks(title, account, thread, None).await;
        Ok(())
    }

    /// The same choices, for what `menu` shows under one of its items.
    pub fn task_page(
        self: &Rc<Self>,
        menu: &gtk::Popover,
        title: &str,
        account: &str,
        thread: &str,
    ) -> gtk::Box {
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let (w, into, menu) = (self.clone(), page.downgrade(), menu.downgrade());
        let of = [title, account, thread].map(str::to_string);
        glib::spawn_future_local(async move {
            match w.task_choices(&of).await {
                Ok(choices) => {
                    if let (Some(page), Some(menu)) = (into.upgrade(), menu.upgrade()) {
                        menus::fill(&page, &menu, &choices);
                    }
                }
                Err(err) => w.say(&plain(&err)),
            }
        });
        page
    }

    /// The lists to file a conversation in, unless it has an open task, and
    /// the times to be reminded of it at.
    async fn task_choices(
        self: &Rc<Self>,
        [title, account, thread]: &[String; 3],
    ) -> Result<menus::Groups, String> {
        let of = json!({ "thread_id": thread });
        let tasks = self.core.call("tasks.forThread", of).await?;
        let mut groups = Vec::new();
        if !is_open(task_of(&tasks)) {
            let lists = self.core.call("tasks.lists", json!({})).await?;
            let mut items = vec![Item::show(&heading(t("tasks.addFromMessage")))];
            items.extend(writable(&lists).map(|list| {
                let w = Rc::downgrade(self);
                let of = [title, account, thread, &str_of(list, "id")].map(String::clone);
                let name = task_lists::list_name(list);
                Item::new("checkbox-checked-symbolic", &name, move || {
                    let Some(w) = w.upgrade() else { return };
                    let [title, account, thread, list] = of.clone();
                    glib::spawn_future_local(async move {
                        w.add_to_tasks(&title, &account, &thread, Some(&list)).await;
                    });
                })
            }));
            groups.push(items);
        }
        let mut times = vec![Item::show(&heading(t("tasks.remindMe")))];
        times.extend(self.reminder_items(title, account, thread));
        groups.push(times);
        Ok(groups)
    }

    /// File a task that links back to a conversation. One with a task still
    /// open is only pointed out, as in Meron; one whose task is done can be
    /// added again, as a new follow-up. It goes to `list`, or the one shown in
    /// Tasks. The notice offers to be reminded of it.
    pub async fn add_to_tasks(
        self: &Rc<Self>,
        title: &str,
        account: &str,
        thread: &str,
        list: Option<&str>,
    ) {
        let held = self.filing.hold(thread).await;
        let filed = self.file_task(title, account, thread, list).await;
        drop(held);
        match filed {
            Ok(true) => {
                let toast = adw::Toast::new(t("tasks.addedFromMessage"));
                toast.set_button_label(Some(t("tasks.remindMe")));
                let w = Rc::downgrade(self);
                let of = [title, account, thread].map(str::to_string);
                toast.connect_button_clicked(move |_| {
                    if let Some(w) = w.upgrade() {
                        w.ask_to_remind(&of[0], &of[1], &of[2]);
                    }
                });
                self.filing.offered(thread, &toast);
                self.show_toast(toast);
            }
            Ok(false) => self.say(t("tasks.alreadyInTasks")),
            Err(err) => self.say(&plain(&err)),
        }
    }

    /// Whether it was filed, having no open task yet.
    async fn file_task(
        &self,
        title: &str,
        account: &str,
        thread: &str,
        list: Option<&str>,
    ) -> Result<bool, String> {
        let of = json!({ "thread_id": thread });
        let tasks = self.core.call("tasks.forThread", of).await?;
        if is_open(task_of(&tasks)) {
            return Ok(false);
        }
        let list = match list {
            Some(list) => Some(list.to_string()),
            None => {
                let lists = self.core.call("tasks.lists", json!({})).await?;
                list_for(&lists, &self.panels.picked_list.borrow())
            }
        };
        let mut params = json!({ "title": title, "account": account, "thread_id": thread });
        if let Some(list) = list {
            params["list_id"] = json!(list);
        }
        self.core.call("tasks.create", params).await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_is_about_the_open_task_or_the_one_completed_last() {
        let done = |id: &str, at: i64| json!({ "id": id, "done": true, "completed_at": at });
        let none = json!({ "tasks": [] });
        assert!(task_of(&none).is_none());
        assert!(!is_open(task_of(&none)));

        let completed = json!({ "tasks": [done("a", 5), done("b", 9), done("c", 7)] });
        assert_eq!(task_of(&completed).expect("a task")["id"], "b");
        assert!(!is_open(task_of(&completed)));

        let open = json!({ "tasks": [done("a", 5), { "id": "d", "done": false }] });
        assert_eq!(task_of(&open).expect("a task")["id"], "d");
        assert!(is_open(task_of(&open)));
    }

    #[test]
    fn a_conversation_is_the_same_in_every_folder_unless_known_by_uid() {
        assert_eq!(conversation("a#INBOX#t.1"), conversation("a#Archive#t.1"));
        assert_ne!(conversation("a#INBOX#t.1"), conversation("b#INBOX#t.1"));
        assert_ne!(conversation("a#INBOX#7"), conversation("a#Archive#7"));
    }

    #[test]
    fn a_new_task_goes_in_the_list_shown_if_it_can_be_changed() {
        let lists = json!({ "default_list_id": "b", "lists": [
            { "id": "a" }, { "id": "b" }, { "id": "c", "read_only": true },
        ] });
        assert_eq!(list_for(&lists, "a").as_deref(), Some("a"));
        assert_eq!(list_for(&lists, "gone").as_deref(), Some("b"));
        assert_eq!(list_for(&lists, "c").as_deref(), Some("b"));
        assert_eq!(list_for(&json!({ "lists": [] }), "a"), None);
    }
}
