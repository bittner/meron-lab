//! The strip's icons are put in order by dragging them, as in Meron: smart
//! folders, boards and accounts, each among their own.

use super::views::Rail;
use super::{Window, str_of};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How near the strip's ends a dragged icon scrolls it, and how far each time.
const EDGE: f64 = 40.0;
const STEP: f64 = 8.0;

/// Those that can stand in each other's place.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Group {
    Views,
    Boards,
    Accounts,
}

/// What is dragged, of this app alone: which icon it is, the strip knows.
#[derive(Clone, glib::Boxed)]
#[boxed_type(name = "MeronDraggedIcon")]
struct DraggedIcon;

struct Carried {
    group: Group,
    id: String,
    row: gtk::ListBoxRow,
    /// Where in the row it was taken.
    held: (i32, i32),
}

/// The group and the ID of an icon that can be moved.
fn movable(item: &Rail) -> Option<(Group, String)> {
    let (group, of) = match item {
        Rail::Unified | Rail::Chats => return None,
        Rail::View(view) => (Group::Views, view),
        Rail::Board(board) => (Group::Boards, board),
        Rail::Account(account) | Rail::Chat(account) => (Group::Accounts, account),
    };
    Some((group, str_of(of, "id")))
}

/// How many places down the icon at `from` goes when let go at `y`, among
/// icons whose middles are at `middles`.
fn landing(middles: &[f64], from: usize, y: f64) -> i32 {
    let above = |(at, middle): &(usize, &f64)| *at != from && **middle < y;
    let to = middles.iter().enumerate().filter(above).count();
    to as i32 - from as i32
}

impl Window {
    /// The icons on the strip of a group, in order, with their IDs.
    fn rail_group(&self, group: Group) -> Vec<(String, gtk::ListBoxRow)> {
        let of_it = |(at, item): (usize, &Rail)| {
            let (_, id) = movable(item).filter(|(of, _)| *of == group)?;
            let row = self.mailboxes.row_at_index(at as i32)?;
            row.is_visible().then_some((id, row))
        };
        self.rail().iter().enumerate().filter_map(of_it).collect()
    }

    /// Where `carried` would go, let go at `y` of the strip: how many places
    /// down, and the icon there now. None where it would stay.
    fn rail_landing(&self, carried: &Carried, y: f64) -> Option<(i32, gtk::ListBoxRow)> {
        let rows = self.rail_group(carried.group);
        let from = rows.iter().position(|(id, _)| *id == carried.id)?;
        let middle = |(_, row): &(String, gtk::ListBoxRow)| {
            let at = row.compute_bounds(&self.mailboxes)?;
            Some(f64::from(at.y() + at.height() / 2.0))
        };
        let middles: Vec<f64> = rows.iter().map(middle).collect::<Option<_>>()?;
        let step = landing(&middles, from, y);
        let (_, there) = rows.get((from as i32 + step) as usize)?;
        (step != 0).then(|| (step, there.clone()))
    }

    pub fn wire_rail_drags(self: &Rc<Self>) {
        let Some(scroll) = self
            .mailboxes
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        else {
            return;
        };
        let carried: Rc<RefCell<Option<Carried>>> = Rc::default();
        let marked: Rc<RefCell<Option<gtk::ListBoxRow>>> = Rc::default();
        let unmark = {
            let marked = marked.clone();
            move || {
                if let Some(row) = marked.take() {
                    row.remove_css_class("drop-before");
                    row.remove_css_class("drop-after");
                }
            }
        };

        // On the list, as its rows are drawn anew whenever a count changes.
        let source = gtk::DragSource::builder()
            .actions(gdk::DragAction::MOVE)
            .build();
        let (w, taken) = (Rc::downgrade(self), carried.clone());
        source.connect_prepare(move |_, x, y| {
            let w = w.upgrade()?;
            let row = w.mailboxes.row_at_y(y as i32)?;
            let item = w.rail().into_iter().nth(row.index() as usize)?;
            let (group, id) = movable(&item)?;
            if w.rail_group(group).len() < 2 {
                return None;
            }
            let at = row.compute_bounds(&w.mailboxes)?;
            let held = (x as i32 - at.x() as i32, y as i32 - at.y() as i32);
            taken.replace(Some(Carried {
                group,
                id,
                row,
                held,
            }));
            Some(gdk::ContentProvider::for_value(&DraggedIcon.to_value()))
        });
        let taken = carried.clone();
        source.connect_drag_begin(move |source, _| {
            if let Some(Carried { row, held, .. }) = &*taken.borrow() {
                // As it looks now, before it dims.
                let picture = gtk::WidgetPaintable::new(Some(row)).current_image();
                source.set_icon(Some(&picture), held.0, held.1);
                row.add_css_class("dragging");
            }
        });
        let (taken, clear) = (carried.clone(), unmark.clone());
        source.connect_drag_end(move |_, _, _| {
            clear();
            if let Some(carried) = taken.take() {
                carried.row.remove_css_class("dragging");
            }
        });
        self.mailboxes.add_controller(source);

        // On what scrolls, so an icon held at an end stays there as the
        // others go by.
        let target = gtk::DropTarget::new(DraggedIcon::static_type(), gdk::DragAction::MOVE);
        let over: Rc<Cell<Option<f64>>> = Rc::default();
        let land = {
            let (w, scroll, taken) = (Rc::downgrade(self), scroll.downgrade(), carried.clone());
            move |y: f64| {
                let (w, scroll) = (w.upgrade()?, scroll.upgrade()?);
                let at = gtk::graphene::Point::new(0.0, y as f32);
                let at = scroll.compute_point(&w.mailboxes, &at)?;
                let taken = taken.borrow();
                let taken = taken.as_ref()?;
                let (step, there) = w.rail_landing(taken, f64::from(at.y()))?;
                Some((w, taken.group, taken.id.clone(), step, there))
            }
        };
        let mark = {
            let (land, unmark, over) = (land.clone(), unmark.clone(), over.clone());
            Rc::new(move || {
                unmark();
                if let Some((.., step, there)) = over.get().and_then(&land) {
                    there.add_css_class(if step < 0 {
                        "drop-before"
                    } else {
                        "drop-after"
                    });
                    marked.replace(Some(there));
                }
            })
        };
        let moved = mark.clone();
        scroll.vadjustment().connect_value_changed(move |_| moved());
        let (at, scrolled, marks) = (over.clone(), scroll.downgrade(), mark.clone());
        target.connect_enter(move |_, _, y| {
            let entered = at.replace(Some(y)).is_none();
            marks();
            if let Some(scroll) = scrolled.upgrade().filter(|_| entered) {
                let at = at.clone();
                scroll.add_tick_callback(move |scroll, _| {
                    let Some(y) = at.get() else {
                        return glib::ControlFlow::Break;
                    };
                    let moving = scroll.vadjustment();
                    if y < EDGE {
                        moving.set_value(moving.value() - STEP);
                    } else if y > f64::from(scroll.height()) - EDGE {
                        moving.set_value(moving.value() + STEP);
                    }
                    glib::ControlFlow::Continue
                });
            }
            gdk::DragAction::MOVE
        });
        let at = over.clone();
        target.connect_motion(move |_, _, y| {
            at.set(Some(y));
            mark();
            gdk::DragAction::MOVE
        });
        let (at, clear) = (over.clone(), unmark.clone());
        target.connect_leave(move |_| {
            at.set(None);
            clear();
        });
        target.connect_drop(move |_, _, _, y| {
            over.set(None);
            unmark();
            let Some((w, group, id, step, _)) = land(y) else {
                return false;
            };
            match group {
                Group::Views => w.move_view(&id, step as isize),
                Group::Boards => w.move_board(&id, step),
                Group::Accounts => w.move_account(&id, step),
            }
            true
        });
        scroll.add_controller(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_icon_lands_where_it_is_let_go() {
        let middles = [120.0, 172.0, 224.0];
        // Over itself, or not past the middle of the next.
        assert_eq!(landing(&middles, 0, 125.0), 0);
        assert_eq!(landing(&middles, 0, 170.0), 0);
        assert_eq!(landing(&middles, 0, 180.0), 1);
        assert_eq!(landing(&middles, 2, 125.0), -1);
        // Beyond its group, at the nearest end.
        assert_eq!(landing(&middles, 1, 0.0), -1);
        assert_eq!(landing(&middles, 1, 900.0), 1);
    }

    #[test]
    fn the_unified_inbox_and_all_chats_stay_on_top() {
        assert!(movable(&Rail::Unified).is_none() && movable(&Rail::Chats).is_none());
        let account = json!({ "id": "a" });
        let of = Some((Group::Accounts, "a".to_string()));
        assert_eq!(movable(&Rail::Account(account.clone())), of);
        assert_eq!(movable(&Rail::Chat(account)), of);
    }
}
