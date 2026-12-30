//! Pictures seen in the app, one at a time, as in Meron: those of a whole
//! conversation, or of one formatted message, with keys to go through them,
//! zooming, and a way to save or copy each.

use super::i18n::{because, plain, t, tf};
use super::menus::{self, Item};
use super::{Window, ask, label, str_of};
use adw::prelude::*;
use base64::Engine as _;
use gtk::subclass::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::pin::Pin;
use std::rc::Rc;

/// As far as a picture is magnified over filling its place.
const MOST_ZOOM: f64 = 8.0;
/// How much one step of a mouse wheel, or a key, magnifies.
const STEP: f64 = 1.25;
/// The most pixels a picture is read with each way: more only takes memory.
const MOST_PIXELS: i32 = 8192;

type Reading = Pin<Box<dyn Future<Output = Result<Vec<u8>, String>>>>;

/// A picture to show.
#[derive(Clone)]
pub struct Shot {
    /// The core's name for its file, where it is one.
    pub key: String,
    pub name: String,
    /// Said below it.
    pub caption: String,
    /// Reads the file.
    read: Rc<dyn Fn() -> Reading>,
}

/// Whether an attachment is a picture that is here to be shown.
pub fn is_picture(file: &Value) -> bool {
    str_of(file, "mime").starts_with("image/") && !str_of(file, "key").is_empty()
}

/// What stands below a picture: the text it came with, on one line, or else
/// its name.
fn caption(message: &Value, name: &str) -> String {
    let text = str_of(message, "body");
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        name.to_string()
    } else {
        line.chars().take(300).collect()
    }
}

/// The same place from the middle as `offset` was of a picture magnified by
/// `scale`, once by `to`, with what is at `at` staying there.
fn zoomed(offset: (f64, f64), at: (f64, f64), scale: f64, to: f64) -> (f64, f64) {
    let by = to / scale;
    (at.0 - (at.0 - offset.0) * by, at.1 - (at.1 - offset.1) * by)
}

/// How far from the middle a picture `shown` long may be, in a place `room`
/// long: no further than its edge.
fn held(offset: f64, shown: f64, room: f64) -> f64 {
    let most = ((shown - room) / 2.0).max(0.0);
    offset.clamp(-most, most)
}

/// What `text` stands for, each `%` before two hex digits with them read as a
/// byte. Any other is itself, as in a browser.
fn unescaped(text: &str) -> Vec<u8> {
    let digit = |byte: Option<&u8>| byte.and_then(|byte| char::from(*byte).to_digit(16));
    let from = text.as_bytes();
    let mut bytes = Vec::with_capacity(from.len());
    let mut at = 0;
    while at < from.len() {
        match (from[at], digit(from.get(at + 1)), digit(from.get(at + 2))) {
            (b'%', Some(high), Some(low)) => {
                bytes.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    bytes
}

/// The bytes of a `data:` address, read as WebKit does: what it shows is here
/// to be seen larger.
fn data_of(address: &str) -> Option<Vec<u8>> {
    let scheme = address.get(..5)?;
    if !scheme.eq_ignore_ascii_case("data:") {
        return None;
    }
    let (kind, data) = address[5..].split_once(',')?;
    // What follows a # is a place in it.
    let data = unescaped(data.split('#').next().unwrap_or_default());
    let packed = kind
        .rsplit_once(';')
        .is_some_and(|(_, last)| last.trim().eq_ignore_ascii_case("base64"));
    if !packed {
        return Some(data);
    }
    let packed: Vec<u8> = data
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    LENIENT.decode(packed).ok()
}

/// Reads base64 as WebKit does: what it shows may lack its padding.
const LENIENT: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    base64::engine::GeneralPurposeConfig::new()
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Whether a file with this extension is a picture's.
fn is_of_picture(ext: &str) -> bool {
    matches!(
        ext.to_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "svg" | "avif" | "heic"
    )
}

/// What a picture is offered to be saved as. Its name is the mail's own words
/// for it: never a path, and with the extension of what it is.
fn saved_name(name: &str, key: &str, bytes: &[u8]) -> String {
    let (kind, _) = gio::content_type_guess(None::<&std::path::Path>, Some(bytes));
    let mime = gio::content_type_get_mime_type(&kind).unwrap_or_default();
    let (stem, own) = match name.rsplit_once('.') {
        Some((stem, ext)) if is_of_picture(ext) => (stem, Some(ext)),
        _ => (name, None),
    };
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" if own.is_some_and(|own| own.eq_ignore_ascii_case("jpeg")) => "jpeg",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/heif" | "image/heic" => "heic",
        _ => own
            .or_else(|| key.rsplit_once('.').map(|(_, ext)| ext))
            .filter(|ext| is_of_picture(ext))
            .unwrap_or("img"),
    };
    ask::file_name(stem, ext)
}

/// A picture read from its file's bytes. Off the main thread.
fn decode(bytes: &[u8]) -> Option<gdk::Texture> {
    let loader = gdk_pixbuf::PixbufLoader::new();
    loader.connect_size_prepared(|loader, width, height| {
        let longest = width.max(height);
        if longest > MOST_PIXELS {
            let fit = |side: i32| {
                let side = i64::from(side) * i64::from(MOST_PIXELS) / i64::from(longest);
                (side as i32).max(1)
            };
            loader.set_size(fit(width), fit(height));
        }
    });
    let written = loader.write(bytes);
    // Closed whichever way it went, as it must be.
    let closed = loader.close();
    written.ok()?;
    closed.ok()?;
    let read = loader.pixbuf()?;
    // Turned the way the camera was held.
    let read = read.apply_embedded_orientation().unwrap_or(read);
    Some(crate::details::texture_of(&read))
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Zoom {
        pub picture: RefCell<Option<gdk::Texture>>,
        /// Over filling its place, and how far from the middle it is.
        pub scale: Cell<f64>,
        pub offset: Cell<(f64, f64)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Zoom {
        const NAME: &'static str = "MeronZoom";
        type Type = super::Zoom;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Zoom {}

    impl WidgetImpl for Zoom {
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            self.obj().hold();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(picture) = self.picture.borrow().clone() else {
                return;
            };
            let zoom = self.obj();
            let (x, y, width, height) = zoom.place();
            let all = (zoom.width() as f32, zoom.height() as f32);
            snapshot.push_clip(&gtk::graphene::Rect::new(0.0, 0.0, all.0, all.1));
            snapshot.append_scaled_texture(
                &picture,
                gtk::gsk::ScalingFilter::Trilinear,
                &gtk::graphene::Rect::new(x as f32, y as f32, width as f32, height as f32),
            );
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    /// A picture as large as there is room for, to magnify and move about.
    pub struct Zoom(ObjectSubclass<imp::Zoom>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Zoom {
    fn new() -> Zoom {
        let this: Zoom = glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::Img)
            .build();
        this.set_hexpand(true);
        this.set_vexpand(true);
        this.imp().scale.set(1.0);
        this.wire();
        this
    }

    fn show(&self, picture: Option<gdk::Texture>) {
        self.imp().picture.replace(picture);
        self.reset();
    }

    fn picture(&self) -> Option<gdk::Texture> {
        self.imp().picture.borrow().clone()
    }

    fn reset(&self) {
        self.imp().scale.set(1.0);
        self.imp().offset.set((0.0, 0.0));
        self.set_cursor(None);
        self.queue_draw();
    }

    fn is_zoomed(&self) -> bool {
        self.imp().scale.get() > 1.0
    }

    /// How large the picture is drawn. A small one isn't blown up by itself.
    fn shown(&self) -> (f64, f64) {
        let Some(picture) = self.picture() else {
            return (0.0, 0.0);
        };
        let (width, height) = (f64::from(picture.width()), f64::from(picture.height()));
        let room = (f64::from(self.width()), f64::from(self.height()));
        let fit = (room.0 / width).min(room.1 / height).min(1.0);
        let scale = fit * self.imp().scale.get();
        (width * scale, height * scale)
    }

    /// Where the picture is drawn: its corner, and its size.
    fn place(&self) -> (f64, f64, f64, f64) {
        let (width, height) = self.shown();
        let offset = self.imp().offset.get();
        (
            (f64::from(self.width()) - width) / 2.0 + offset.0,
            (f64::from(self.height()) - height) / 2.0 + offset.1,
            width,
            height,
        )
    }

    fn is_on_picture(&self, x: f64, y: f64) -> bool {
        let (left, top, width, height) = self.place();
        x >= left && x <= left + width && y >= top && y <= top + height
    }

    /// Keep it from being moved away.
    fn hold(&self) {
        let (width, height) = self.shown();
        let offset = self.imp().offset.get();
        self.imp().offset.set((
            held(offset.0, width, f64::from(self.width())),
            held(offset.1, height, f64::from(self.height())),
        ));
    }

    fn move_to(&self, offset: (f64, f64)) {
        self.imp().offset.set(offset);
        self.hold();
        self.queue_draw();
    }

    /// Magnify by `to` in all, around a place in the widget.
    fn zoom_to(&self, to: f64, (x, y): (f64, f64)) {
        let scale = self.imp().scale.get();
        let to = to.clamp(1.0, MOST_ZOOM);
        let at = (
            x - f64::from(self.width()) / 2.0,
            y - f64::from(self.height()) / 2.0,
        );
        let offset = zoomed(self.imp().offset.get(), at, scale, to);
        self.imp().scale.set(to);
        self.set_cursor_from_name(self.is_zoomed().then_some("grab"));
        self.move_to(offset);
    }

    fn zoom_by(&self, by: f64) {
        let middle = (
            f64::from(self.width()) / 2.0,
            f64::from(self.height()) / 2.0,
        );
        self.zoom_to(self.imp().scale.get() * by, middle);
    }

    fn wire(&self) {
        let pointer = Rc::new(Cell::new((0.0, 0.0)));
        let motion = gtk::EventControllerMotion::new();
        let at = pointer.clone();
        motion.connect_motion(move |_, x, y| at.set((x, y)));
        self.add_controller(motion);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let weak = self.downgrade();
        wheel.connect_scroll(move |wheel, dx, dy| {
            let Some(zoom) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let steps = wheel.unit() == gdk::ScrollUnit::Wheel;
            let held = wheel.current_event_state();
            if held.contains(gdk::ModifierType::CONTROL_MASK) {
                let steps = if steps { dy } else { dy / 40.0 };
                zoom.zoom_to(zoom.imp().scale.get() * STEP.powf(-steps), pointer.get());
            } else if zoom.is_zoomed() {
                let by = if steps { 60.0 } else { 1.0 };
                let offset = zoom.imp().offset.get();
                zoom.move_to((offset.0 - dx * by, offset.1 - dy * by));
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        });
        self.add_controller(wheel);

        let pinch = gtk::GestureZoom::new();
        let from = Rc::new(Cell::new(1.0));
        let (weak, began) = (self.downgrade(), from.clone());
        pinch.connect_begin(move |_, _| {
            if let Some(zoom) = weak.upgrade() {
                began.set(zoom.imp().scale.get());
            }
        });
        let weak = self.downgrade();
        pinch.connect_scale_changed(move |pinch, by| {
            if let (Some(zoom), Some(at)) = (weak.upgrade(), pinch.bounding_box_center()) {
                zoom.zoom_to(from.get() * by, at);
            }
        });
        self.add_controller(pinch);

        let drag = gtk::GestureDrag::new();
        let from = Rc::new(Cell::new((0.0, 0.0)));
        let (weak, began) = (self.downgrade(), from.clone());
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(zoom) = weak.upgrade() {
                began.set(zoom.imp().offset.get());
            }
        });
        let weak = self.downgrade();
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(zoom) = weak.upgrade().filter(Zoom::is_zoomed) {
                let from = from.get();
                zoom.move_to((from.0 + dx, from.1 + dy));
            }
        });
        self.add_controller(drag);
    }
}

/// The pictures shown, and the one in front.
struct Gallery {
    shots: Vec<Shot>,
    at: Cell<usize>,
    /// The picture asked for last: a slow one doesn't come over it.
    turn: Cell<u64>,
    bytes: RefCell<Option<Vec<u8>>>,
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    title: adw::WindowTitle,
    pages: gtk::Stack,
    zoom: Zoom,
    caption: gtk::Label,
    before: gtk::Button,
    after: gtk::Button,
    save: gtk::Button,
}

impl Gallery {
    fn say(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        self.toasts.add_toast(toast);
    }

    fn shot(&self) -> &Shot {
        &self.shots[self.at.get()]
    }

    /// Go on by `by` pictures, where there are that many.
    fn go(self: &Rc<Self>, by: isize) {
        let to = self.at.get().checked_add_signed(by);
        if let Some(to) = to.filter(|to| *to < self.shots.len()) {
            self.at.set(to);
            self.show();
        }
    }

    /// Turn a button on or off. One turned off gives the focus to the picture:
    /// with none, the arrows and Escape would go nowhere.
    fn offer_button(&self, button: &gtk::Button, on: bool) {
        if !on && button.is_focus() {
            self.pages.grab_focus();
        }
        button.set_sensitive(on);
    }

    fn show(self: &Rc<Self>) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        let (at, count) = (self.at.get(), self.shots.len());
        let shot = self.shot().clone();
        self.title.set_title(&shot.name);
        let place = format!("{} / {count}", at + 1);
        self.title.set_subtitle(if count > 1 { &place } else { "" });
        self.caption.set_label(&shot.caption);
        self.caption
            .set_visible(!shot.caption.is_empty() && shot.caption != shot.name);
        self.zoom
            .update_property(&[gtk::accessible::Property::Label(&shot.name)]);
        let save = tf("chat.saveFile", &[("filename", &shot.name)]);
        self.save.set_tooltip_text(Some(&save));
        for (button, more) in [(&self.before, at > 0), (&self.after, at + 1 < count)] {
            button.set_visible(count > 1);
            self.offer_button(button, more);
        }
        self.bytes.replace(None);
        self.zoom.show(None);
        self.offer_button(&self.save, false);
        self.pages.set_visible_child_name("waiting");
        let this = self.clone();
        glib::spawn_future_local(async move {
            let read = (shot.read)().await;
            if this.turn.get() != turn {
                return;
            }
            let bytes = match read {
                Ok(bytes) => bytes,
                Err(err) => {
                    this.pages.set_visible_child_name("failed");
                    return this.say(&plain(&err));
                }
            };
            let kept = bytes.clone();
            let picture = gio::spawn_blocking(move || decode(&bytes)).await;
            if this.turn.get() != turn {
                return;
            }
            // One that can't be shown can still be saved.
            this.bytes.replace(Some(kept));
            this.save.set_sensitive(true);
            let picture = picture.ok().flatten();
            this.pages
                .set_visible_child_name(if picture.is_some() { "shown" } else { "failed" });
            this.zoom.show(picture);
        });
    }

    fn save(self: &Rc<Self>) {
        let Some(bytes) = self.bytes.borrow().clone() else {
            return;
        };
        let this = self.clone();
        let name = saved_name(&self.shot().name, &self.shot().key, &bytes);
        glib::spawn_future_local(async move {
            let Some(window) = this.dialog.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let title = tf("chat.saveFile", &[("filename", &name)]);
            let Some(path) = ask::save_as(&window, &title, &name).await else {
                return;
            };
            match ask::write_file(&path, bytes, false).await {
                Ok(()) => {
                    let saved = path.file_name().unwrap_or_default().to_string_lossy();
                    this.say(&tf("chat.savedAttachment", &[("filename", &saved)]));
                }
                Err(err) => this.say(&because(
                    &tf("chat.couldNotSaveAttachment", &[("filename", &name)]),
                    &err,
                )),
            }
        });
    }

    fn copy(&self) {
        match self.zoom.picture() {
            Some(picture) => {
                self.dialog.clipboard().set_texture(&picture);
                self.say(t("chat.imageCopied"));
            }
            None => self.say(t("chat.couldNotCopyImage")),
        }
    }

    fn offer(self: &Rc<Self>, x: f64, y: f64) {
        let item = |icon, text: &str, run: fn(&Rc<Gallery>)| {
            let this = Rc::downgrade(self);
            Item::new(icon, text, move || {
                if let Some(this) = this.upgrade() {
                    run(&this);
                }
            })
        };
        let menu = menus::popover(&vec![vec![
            item(
                "document-save-symbolic",
                t("chat.actions.saveImage"),
                Gallery::save,
            )
            .enabled(self.bytes.borrow().is_some()),
            item("edit-copy-symbolic", t("chat.actions.copyImage"), |this| {
                this.copy()
            })
            .enabled(self.zoom.picture().is_some()),
        ]]);
        menus::show_in(&menu, self.zoom.upcast_ref(), (x, y));
    }

    fn key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        // Where a script goes the other way, so do the pictures.
        let onward = if self.zoom.direction() == gtk::TextDirection::Rtl {
            -1
        } else {
            1
        };
        match key {
            gdk::Key::Left | gdk::Key::KP_Left => self.go(-onward),
            gdk::Key::Right | gdk::Key::KP_Right => self.go(onward),
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => self.zoom.zoom_by(STEP),
            gdk::Key::minus | gdk::Key::KP_Subtract => self.zoom.zoom_by(1.0 / STEP),
            gdk::Key::_0 | gdk::Key::KP_0 => self.zoom.reset(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn wire(self: &Rc<Self>) {
        let on = |button: &gtk::Button, run: fn(&Rc<Gallery>)| {
            let this = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = this.upgrade() {
                    run(&this);
                }
            });
        };
        on(&self.before, |this| this.go(-1));
        on(&self.after, |this| this.go(1));
        on(&self.save, Gallery::save);

        let keys = gtk::EventControllerKey::new();
        // Before the buttons, which the arrows would go between.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let this = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, held| match this.upgrade() {
            Some(this) if !held.contains(gdk::ModifierType::ALT_MASK) => this.key(key),
            _ => glib::Propagation::Proceed,
        });
        self.dialog.add_controller(keys);

        // Double-clicked, as large as fits again; beside it, closed.
        let click = gtk::GestureClick::new();
        let this = Rc::downgrade(self);
        click.connect_released(move |_, presses, x, y| {
            let Some(this) = this.upgrade() else { return };
            if presses == 2 {
                this.zoom.reset();
            } else if presses == 1 && !this.zoom.is_zoomed() && !this.zoom.is_on_picture(x, y) {
                this.dialog.close();
            }
        });
        self.zoom.add_controller(click);
        let click = gtk::GestureClick::builder().button(3).build();
        let this = Rc::downgrade(self);
        click.connect_pressed(move |click, _, x, y| {
            if let Some(this) = this.upgrade() {
                click.set_state(gtk::EventSequenceState::Claimed);
                this.offer(x, y);
            }
        });
        self.zoom.add_controller(click);
        let press = gtk::GestureLongPress::builder().touch_only(true).build();
        let this = Rc::downgrade(self);
        press.connect_pressed(move |_, x, y| {
            if let Some(this) = this.upgrade() {
                this.offer(x, y);
            }
        });
        self.zoom.add_controller(press);
    }
}

impl Window {
    /// Show `shots`, beginning at one of them.
    pub fn look_at(self: &Rc<Self>, shots: Vec<Shot>, at: usize) {
        if at >= shots.len() {
            return;
        }
        let button = |icon: &str, text: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(text)
                .valign(gtk::Align::Center)
                .build()
        };
        let before = button("go-previous-symbolic", t("chat.previousImage"));
        before.set_halign(gtk::Align::Start);
        let after = button("go-next-symbolic", t("chat.nextImage"));
        after.set_halign(gtk::Align::End);
        let zoom = Zoom::new();
        // Takes the focus, as the buttons can't always.
        let pages = gtk::Stack::builder().focusable(true).build();
        pages.add_named(&adw::Spinner::new(), Some("waiting"));
        let failed = adw::StatusPage::builder()
            .icon_name("image-missing-symbolic")
            .title(t("mobile.status.imageDecodeFailed"))
            .build();
        pages.add_named(&failed, Some("failed"));
        pages.add_named(&zoom, Some("shown"));
        let over = gtk::Overlay::builder().child(&pages).build();
        for button in [&before, &after] {
            button.set_css_classes(&["osd", "circular", "gallery-turn"]);
            over.add_overlay(button);
        }
        let caption = label("", &["gallery-caption"]);
        caption.set_xalign(0.5);
        let title = adw::WindowTitle::new("", "");
        let save = button("document-save-symbolic", "");
        let head = adw::HeaderBar::builder().title_widget(&title).build();
        head.pack_start(&save);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&head);
        view.set_content(Some(&over));
        view.add_bottom_bar(&caption);
        // What a menu is shown over.
        let whole = gtk::Box::new(gtk::Orientation::Vertical, 0);
        whole.append(&view);
        let toasts = adw::ToastOverlay::new();
        toasts.add_css_class("gallery");
        toasts.set_child(Some(&whole));
        let dialog = adw::Dialog::builder()
            .title(t("chat.media"))
            .child(&toasts)
            .build();
        // Over nearly all of the window it is asked for in.
        let front = self.front();
        let room = front.root().unwrap_or_else(|| self.window.clone().upcast());
        dialog.set_content_width(room.width().max(360));
        dialog.set_content_height(room.height().max(360));
        let gallery = Rc::new(Gallery {
            shots,
            at: Cell::new(at),
            turn: Cell::new(0),
            bytes: RefCell::default(),
            dialog: dialog.clone(),
            toasts,
            title,
            pages,
            zoom,
            caption,
            before,
            after,
            save,
        });
        let focus = gallery.pages.clone();
        gallery.wire();
        gallery.show();
        // Kept for as long as it is open.
        let kept = RefCell::new(Some(gallery));
        dialog.connect_closed(move |_| {
            if let Some(gallery) = kept.take() {
                // One still being read has nowhere to go.
                gallery.turn.set(gallery.turn.get() + 1);
            }
        });
        dialog.set_focus(Some(&focus));
        dialog.present(Some(&front));
    }

    /// A picture in one of the core's files.
    pub fn file_shot(self: &Rc<Self>, key: &str, name: &str, caption: &str) -> Shot {
        let (w, of) = (Rc::downgrade(self), key.to_string());
        Shot {
            key: key.to_string(),
            name: if name.is_empty() {
                t("chat.attachment").to_string()
            } else {
                name.to_string()
            },
            caption: caption.to_string(),
            read: Rc::new(move || {
                let (w, key) = (w.clone(), of.clone());
                Box::pin(async move {
                    let Some(w) = w.upgrade() else {
                        return Err(t("mobile.status.attachmentNotCached").to_string());
                    };
                    let path = w.core.fetch_media(&key).await?;
                    ask::read_bytes(&path).await
                })
            }),
        }
    }

    /// Show the picture with `key`, among all those of `messages`.
    pub fn show_attached(self: &Rc<Self>, messages: &[Value], key: &str) {
        let mut shots: Vec<Shot> = Vec::new();
        for message in messages {
            let files = message["attachments"].as_array().into_iter().flatten();
            for file in files.filter(|file| is_picture(file)) {
                let (key, name) = (str_of(file, "key"), str_of(file, "filename"));
                shots.push(self.file_shot(&key, &name, &caption(message, &name)));
            }
        }
        if let Some(at) = shots.iter().position(|shot| shot.key == key) {
            self.look_at(shots, at);
        }
    }

    // feature: mail.copy-image
    /// Let the pictures in a formatted message be clicked to see them larger,
    /// each among the others in it.
    pub fn enlarge_pictures(self: &Rc<Self>, web: &webkit::WebView) {
        use webkit::prelude::*;
        let Some(content) = web.user_content_manager() else {
            return;
        };
        content.add_script(&webkit::UserScript::new(
            PICTURES_SCRIPT,
            webkit::UserContentInjectedFrames::TopFrame,
            webkit::UserScriptInjectionTime::End,
            &[],
            &[],
        ));
        // Those from elsewhere are only in the page, which has them already:
        // nothing is asked of their servers again.
        let loaded: Rc<RefCell<Vec<(String, webkit::WebResource)>>> = Rc::default();
        let resources = loaded.clone();
        web.connect_resource_load_started(move |_, resource, request| {
            let asked = request.uri().map(|uri| uri.to_string());
            if let Some(asked) = asked.filter(|uri| uri.starts_with("http")) {
                resources.borrow_mut().push((asked, resource.clone()));
            }
        });
        content.register_script_message_handler("meronPicture", None);
        let w = Rc::downgrade(self);
        content.connect_script_message_received(Some("meronPicture"), move |_, value| {
            let Some(w) = w.upgrade() else { return };
            let told = value.to_json(0).unwrap_or_default();
            let told: Value = serde_json::from_str(&told).unwrap_or_default();
            let shots: Vec<Shot> = told["pictures"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|picture| {
                    let name = match str_of(picture, "name") {
                        name if name.trim().is_empty() => t("mobile.status.imageTitle").to_string(),
                        name => name.trim().to_string(),
                    };
                    w.page_shot(&str_of(picture, "src"), &name, &loaded.borrow())
                })
                .collect();
            w.look_at(shots, told["at"].as_u64().unwrap_or(0) as usize);
        });
    }

    /// A picture of a page, by its address.
    fn page_shot(
        self: &Rc<Self>,
        address: &str,
        name: &str,
        loaded: &[(String, webkit::WebResource)],
    ) -> Shot {
        if let Some(key) = crate::mail_web::media_key(address) {
            return Shot {
                caption: String::new(),
                ..self.file_shot(&key, name, "")
            };
        }
        let resource = loaded
            .iter()
            .rev()
            .find(|(asked, _)| asked == address)
            .map(|(_, resource)| resource.clone());
        let address = address.to_string();
        Shot {
            key: String::new(),
            name: name.to_string(),
            caption: String::new(),
            read: Rc::new(move || {
                let (resource, data) = (resource.clone(), data_of(&address));
                Box::pin(async move {
                    if let Some(data) = data {
                        return Ok(data);
                    }
                    let failed = || t("common.downloadFailed").to_string();
                    let resource = resource.ok_or_else(failed)?;
                    let data = resource.data_future().await;
                    data.map(|data| data.to_vec())
                        .map_err(|err| err.message().to_string())
                })
            }),
        }
    }
}

/// Tells of a click on a picture, with all there are in the mail. One that
/// is a link goes where it leads, and one a dot in size only counts readers.
const PICTURES_SCRIPT: &str = r#"(() => {
  const seen = (image) =>
    image.complete && image.naturalWidth > 1 && image.naturalHeight > 1 && image.offsetParent;
  const own = () => [...document.images].filter(seen);
  const mark = () => {
    for (const image of own()) {
      if (!image.closest('a[href]')) image.style.setProperty('cursor', 'zoom-in');
    }
  };
  mark();
  document.addEventListener('load', mark, true);
  document.addEventListener('click', (event) => {
    const image = event.target;
    if (event.button !== 0 || !(image instanceof HTMLImageElement)) return;
    if (!seen(image) || image.closest('a[href]')) return;
    const all = own();
    window.webkit.messageHandlers.meronPicture.postMessage({
      at: all.indexOf(image),
      pictures: all.map((one) => ({ src: one.currentSrc || one.src, name: one.alt || one.title })),
    });
  });
})()"#;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_pointed_at_stays_there() {
        // A point of the picture `p` from its middle is drawn at
        // `offset + p * scale`.
        let (at, offset) = ((30.0, -20.0), (5.0, 10.0));
        let (scale, to) = (2.0, 5.0);
        let p = ((at.0 - offset.0) / scale, (at.1 - offset.1) / scale);
        let now = zoomed(offset, at, scale, to);
        assert!((now.0 + p.0 * to - at.0).abs() < 1e-9);
        assert!((now.1 + p.1 * to - at.1).abs() < 1e-9);
    }

    #[test]
    fn a_picture_is_moved_no_further_than_its_edge() {
        assert_eq!(held(500.0, 300.0, 200.0), 50.0);
        assert_eq!(held(-500.0, 300.0, 200.0), -50.0);
        // One that fits stays in the middle.
        assert_eq!(held(40.0, 100.0, 200.0), 0.0);
    }

    #[test]
    fn a_picture_in_the_page_itself_is_read() {
        assert_eq!(
            data_of("data:image/png;base64,aGk%3D"),
            Some(b"hi".to_vec())
        );
        assert_eq!(
            data_of("data:image/png;base64,aG\nk="),
            Some(b"hi".to_vec())
        );
        assert_eq!(
            data_of("data:image/svg+xml,%3Csvg/%3E"),
            Some(b"<svg/>".to_vec())
        );
        assert_eq!(data_of("https://example.org/a.png"), None);
        assert_eq!(data_of("data:image/png;BASE64,aGk="), Some(b"hi".to_vec()));
        // A bare % is itself.
        assert_eq!(
            data_of("data:image/svg+xml;utf8,<svg width='100%' a='%zz%41'/>#x"),
            Some(b"<svg width='100%' a='%zzA'/>".to_vec())
        );
        assert_eq!(data_of("data:,100%"), Some(b"100%".to_vec()));
        // Without its padding, as WebKit takes it.
        assert_eq!(data_of("data:image/png;base64,aGk"), Some(b"hi".to_vec()));
    }

    #[test]
    fn a_mail_does_not_choose_where_a_picture_goes() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        for name in [
            "../etc/x",
            "/var/tmp/y",
            "50% off / today",
            "~/.bashrc",
            "~",
        ] {
            let saved = saved_name(name, "", png);
            assert!(
                !saved.contains('/') && !saved.starts_with(['.', '~']),
                "{saved}"
            );
            assert!(saved.ends_with(".png"), "{saved}");
        }
        assert_eq!(saved_name("a.png", "", png), "a.png");
        assert_eq!(saved_name("run.sh", "", png), "run.sh.png");
        assert_eq!(saved_name("Logo", "acc/1.webp", b"?"), "Logo.webp");
        assert_eq!(saved_name("Logo", "", b"?"), "Logo.img");
    }

    #[test]
    fn a_caption_is_the_text_on_one_line() {
        let message = json!({ "body": "Look \n at  this" });
        assert_eq!(caption(&message, "a.png"), "Look at this");
        assert_eq!(caption(&json!({ "body": " \n" }), "a.png"), "a.png");
    }

    #[test]
    fn what_is_no_picture_is_not_decoded() {
        assert!(decode(b"not a picture").is_none());
    }
}
