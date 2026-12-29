//! Files going out with a message: picked in a file dialog or dropped on the
//! message, shown as chips to take out again, and handed to the core's
//! `send` by path, so the core reads them itself as it sends.

use super::boards::one_line;
use super::i18n::{t, tf};
use super::str_of;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// What a message can carry, as in Meron's other apps: past these, the app
/// stalls on the file and no mail server takes it.
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 150 * 1024 * 1024;

/// The tallest the chips get before they scroll, so many files never push
/// the message's own controls off the screen.
const STRIP_MAX_HEIGHT: i32 = 96;

/// How long a file may take to look at before it counts as unreadable, so
/// one on a mount that stopped answering never holds the message up.
const LOOK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

const ATTRIBUTES: &str =
    "standard::type,standard::size,standard::content-type,standard::display-name,access::can-read";

/// One file attached.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    /// Where the core reads it, as text: the core takes paths as JSON
    /// strings, so a file whose path isn't UTF-8 isn't attached.
    pub path: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
}

impl Attached {
    /// What the core's `send` takes for it.
    pub fn param(&self) -> Value {
        json!({ "filename": self.name, "mime": self.mime, "path": self.path })
    }
}

/// Which of `sizes` still fit a message already carrying `attached` bytes,
/// taken in order: each must fit by itself and with those before it.
pub fn within_limits(sizes: &[u64], attached: u64) -> Vec<bool> {
    let mut total = attached;
    sizes
        .iter()
        .map(|&size| {
            let fits = size <= MAX_FILE_BYTES && total + size <= MAX_TOTAL_BYTES;
            if fits {
                total += size;
            }
            fits
        })
        .collect()
}

/// A file as it is on disk now, if it can be attached: a regular file that
/// can be read, at a local path the core can be given.
async fn look_at(file: &gio::File) -> Option<Attached> {
    // Checked before anything is read: a location with no local path (a
    // remote one) never is.
    let path = file.path()?.to_str()?.to_string();
    // Given up on, the query is dropped, which cancels it.
    let query = file.query_info_future(
        ATTRIBUTES,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
    );
    let info = glib::future_with_timeout(LOOK_TIMEOUT, query)
        .await
        .ok()?
        .ok()?;
    let readable = !info.has_attribute("access::can-read") || info.boolean("access::can-read");
    if info.file_type() != gio::FileType::Regular || !readable {
        return None;
    }
    let mime = info
        .content_type()
        .and_then(|kind| gio::content_type_get_mime_type(&kind))
        .map(|mime| mime.to_string())
        .unwrap_or_else(|| "application/octet-stream".to_string());
    Some(Attached {
        name: info.display_name().to_string(),
        path,
        mime,
        size: info.size().max(0) as u64,
    })
}

/// The clipboard's picture as a file under `root`, or None if it has none.
/// An app that never hands it over is given up on: the message waits for it.
async fn pasted_picture(
    clipboard: &gdk::Clipboard,
    root: PathBuf,
) -> Result<Option<PathBuf>, String> {
    let picture = glib::future_with_timeout(LOOK_TIMEOUT, clipboard.read_texture_future())
        .await
        .map_err(|_| t("errors.timeout").to_string())?
        .map_err(|err| err.to_string())?;
    let Some(picture) = picture else {
        return Ok(None);
    };
    match gio::spawn_blocking(move || keep_picture(&picture, &root)).await {
        Ok(kept) => kept.map(Some).map_err(|err| err.to_string()),
        Err(_) => Err(t("mcp.failed").to_string()),
    }
}

struct Inner {
    files: RefCell<Vec<Attached>>,
    strip: adw::WrapBox,
    view: gtk::ScrolledWindow,
    /// Told whenever files come or go.
    changed: RefCell<Option<Box<dyn Fn()>>>,
    /// While the message is sending, its files can't change.
    locked: Cell<bool>,
    /// Files being looked at before they are attached.
    pending: Cell<usize>,
}

/// A message's attachments and the chips that show them, wrapping onto more
/// lines as needed. Hidden while there are none.
#[derive(Clone)]
pub struct Attachments(Rc<Inner>);

/// Attachments held by what they own themselves (their chips, their change
/// callback), so neither keeps the other alive.
#[derive(Clone)]
pub struct WeakAttachments(Weak<Inner>);

impl WeakAttachments {
    pub fn upgrade(&self) -> Option<Attachments> {
        self.0.upgrade().map(Attachments)
    }
}

impl Attachments {
    pub fn new(files: Vec<Attached>) -> Attachments {
        let strip = adw::WrapBox::new();
        strip.set_child_spacing(6);
        strip.set_line_spacing(6);
        let view = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(STRIP_MAX_HEIGHT)
            .child(&strip)
            .visible(false)
            .build();
        view.add_css_class("attaching");
        let this = Attachments(Rc::new(Inner {
            files: RefCell::new(files),
            strip,
            view,
            changed: RefCell::default(),
            locked: Cell::new(false),
            pending: Cell::new(0),
        }));
        this.redraw();
        this
    }

    /// The chips, to place in the message.
    pub fn widget(&self) -> &gtk::ScrolledWindow {
        &self.0.view
    }

    pub fn downgrade(&self) -> WeakAttachments {
        WeakAttachments(Rc::downgrade(&self.0))
    }

    pub fn files(&self) -> Vec<Attached> {
        self.0.files.borrow().clone()
    }

    pub fn is_empty(&self) -> bool {
        self.0.files.borrow().is_empty()
    }

    /// Files are still being looked at: the message mustn't go out or move
    /// without them.
    pub fn is_pending(&self) -> bool {
        self.0.pending.get() > 0
    }

    /// Tell the user why the message waits, if it does.
    pub fn wait_for_pending(&self, toasts: &adw::ToastOverlay) -> bool {
        if self.is_pending() {
            toasts.add_toast(adw::Toast::new(t("common.loading")));
        }
        self.is_pending()
    }

    /// Run `then` as files come or go. It mustn't hold these attachments
    /// strongly (see `downgrade`).
    pub fn connect_changed(&self, then: impl Fn() + 'static) {
        self.0.changed.replace(Some(Box::new(then)));
    }

    /// Keep the files as they are while the message sends.
    pub fn set_locked(&self, locked: bool) {
        self.0.locked.set(locked);
        self.0.view.set_sensitive(!locked);
    }

    /// Take everything out, as the message is sent or moved elsewhere.
    pub fn clear(&self) {
        self.0.files.borrow_mut().clear();
        self.redraw();
    }

    /// The files as they are on disk now, with sizes read again: one changed
    /// since it was attached must still fit, and one gone can't be sent.
    pub async fn checked(&self) -> Result<Vec<Attached>, String> {
        let mut now = Vec::new();
        for file in self.files() {
            let Some(current) = look_at(&gio::File::for_path(&file.path)).await else {
                return Err(tf(
                    "chat.couldNotOpenAttachment",
                    &[("filename", &file.name)],
                ));
            };
            now.push(Attached {
                name: file.name,
                ..current
            });
        }
        let sizes: Vec<u64> = now.iter().map(|file| file.size).collect();
        if let Some(at) = within_limits(&sizes, 0).iter().position(|fits| !fits) {
            return Err(tf(
                "composer.attachmentGrewTooLarge",
                &[("name", &now[at].name)],
            ));
        }
        Ok(now)
    }

    /// Let the user pick files to attach.
    pub fn pick(&self, parent: &impl IsA<gtk::Window>, toasts: &adw::ToastOverlay) {
        if self.0.locked.get() {
            return;
        }
        let dialog = gtk::FileDialog::builder()
            .title(t("composer.actions.attachFiles"))
            .accept_label(t("composer.actions.attachFiles"))
            .modal(true)
            .build();
        let (this, toasts) = (self.downgrade(), toasts.clone());
        dialog.open_multiple(Some(parent), None::<&gio::Cancellable>, move |chosen| {
            // Nothing chosen: the dialog was canceled.
            let (Ok(chosen), Some(this)) = (chosen, this.upgrade()) else {
                return;
            };
            let files: Vec<gio::File> = (0..chosen.n_items())
                .filter_map(|at| chosen.item(at).and_downcast::<gio::File>())
                .collect();
            this.add(files, toasts);
        });
    }

    /// Take what is dropped: whether it is attached.
    fn take_dropped(&self, value: &glib::Value, toasts: &adw::ToastOverlay) -> bool {
        let Ok(list) = value.get::<gdk::FileList>() else {
            return false;
        };
        if self.0.locked.get() {
            return false;
        }
        self.add(list.files(), toasts.clone());
        true
    }

    /// Take files dragged from elsewhere in the app onto `card`, the box a
    /// reply is written in. Those from other apps go to its `drop_area`.
    pub fn accept_own_drops(&self, card: &impl IsA<gtk::Widget>, toasts: &adw::ToastOverlay) {
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        // Before the text, which would take them as their paths.
        target.set_propagation_phase(gtk::PropagationPhase::Capture);
        target.connect_accept(|_, drop| is_own(drop) && carries_files(drop));
        let this = self.downgrade();
        answer_drags(&target, move || this.upgrade());
        let (this, toasts) = (self.downgrade(), toasts.clone());
        target.connect_drop(move |_, value, _, _| {
            this.upgrade()
                .is_some_and(|this| this.take_dropped(value, &toasts))
        });
        card.add_controller(target);
    }

    // feature: compose.paste-images
    /// Attach a picture pasted into `text`, kept under `root`, whose files go
    /// when the app next starts. Text beside it is pasted as text.
    pub fn accept_images(&self, text: &gtk::TextView, root: PathBuf, toasts: &adw::ToastOverlay) {
        let (this, toasts) = (self.downgrade(), toasts.clone());
        text.connect_paste_clipboard(move |text| {
            let clipboard = text.clipboard();
            let formats = clipboard.formats();
            if !formats.contains_type(gdk::Texture::static_type())
                || formats.contains_type(glib::Type::STRING)
            {
                return;
            }
            // The view itself has nothing to paste then.
            let (weak, toasts, root) = (this.clone(), toasts.clone(), root.clone());
            let Some(this) = weak.upgrade() else { return };
            // The message waits for it from now on, not once it is a file.
            this.begin_looking();
            drop(this);
            glib::spawn_future_local(async move {
                let kept = pasted_picture(&clipboard, root).await;
                let Some(this) = weak.upgrade() else { return };
                match kept {
                    Ok(Some(path)) => this.add(vec![gio::File::for_path(path)], toasts),
                    Ok(None) => {}
                    Err(err) => {
                        toasts.add_toast(adw::Toast::new(t("chat.filesNotAttached")));
                        eprintln!("meron-gnome: cannot paste a picture: {err}");
                    }
                }
                this.end_looking();
                this.notify();
            });
        });
    }

    fn begin_looking(&self) {
        self.0.pending.set(self.0.pending.get() + 1);
        self.notify();
    }

    fn end_looking(&self) {
        self.0.pending.set(self.0.pending.get() - 1);
    }

    /// Attach `files`, leaving out what isn't a readable local file or would
    /// make the message too large, and say so. The files are looked at away
    /// from drawing, so a slow disk doesn't hold up the window.
    pub fn add(&self, files: Vec<gio::File>, toasts: adw::ToastOverlay) {
        // Chosen in a dialog that was open as sending began.
        if self.0.locked.get() {
            toasts.add_toast(adw::Toast::new(t("composer.status.sending")));
            return;
        }
        self.begin_looking();
        let this = self.downgrade();
        glib::spawn_future_local(async move {
            let mut found = Vec::new();
            let mut left_out = 0;
            for file in &files {
                match look_at(file).await {
                    Some(attached) => found.push(attached),
                    None => left_out += 1,
                }
            }
            // The message closed meanwhile. It can't have begun sending:
            // that waits for files being looked at.
            let Some(this) = this.upgrade() else { return };
            this.end_looking();
            {
                let mut files = this.0.files.borrow_mut();
                // A file already attached isn't attached twice.
                found.retain(|new| !files.iter().any(|old| old.path == new.path));
                let attached = files.iter().map(|file| file.size).sum();
                let sizes: Vec<u64> = found.iter().map(|file| file.size).collect();
                for (file, fits) in found.into_iter().zip(within_limits(&sizes, attached)) {
                    if fits {
                        files.push(file);
                    } else {
                        left_out += 1;
                    }
                }
            }
            if left_out > 0 {
                // The limits as Meron's other apps state them.
                toasts.add_toast(adw::Toast::new(&tf(
                    "composer.attachmentsUnreadable",
                    &[("count", &left_out)],
                )));
            }
            this.redraw();
        });
    }

    fn redraw(&self) {
        let strip = &self.0.strip;
        while let Some(chip) = strip.first_child() {
            strip.remove(&chip);
        }
        for (at, file) in self.0.files.borrow().iter().enumerate() {
            let icon = kind_icon(&file.mime);
            let chip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            chip.add_css_class("attachment-chip");
            chip.append(&gtk::Image::from_gicon(&icon));
            let name = gtk::Label::builder()
                .label(&file.name)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(24)
                .build();
            chip.append(&name);
            let size = gtk::Label::new(Some(&glib::format_size(file.size)));
            size.add_css_class("dim-label");
            size.add_css_class("caption");
            chip.append(&size);
            let remove = gtk::Button::from_icon_name("window-close-symbolic");
            remove.set_tooltip_text(Some(&tf(
                "composer.actions.removeRecipient",
                &[("recipient", &file.name)],
            )));
            remove.add_css_class("flat");
            remove.add_css_class("circular");
            // The chip belongs to the attachments: it holds them weakly.
            let this = self.downgrade();
            remove.connect_clicked(move |_| {
                let Some(this) = this.upgrade() else { return };
                if this.0.locked.get() {
                    return;
                }
                this.0.files.borrow_mut().remove(at);
                this.redraw();
            });
            chip.append(&remove);
            chip.set_tooltip_text(Some(&file.path));
            strip.append(&chip);
        }
        self.0.view.set_visible(!self.0.files.borrow().is_empty());
        self.notify();
    }

    fn notify(&self) {
        if let Some(changed) = &*self.0.changed.borrow() {
            changed();
        }
    }
}

/// Whether a drag began in this app.
fn is_own(drop: &gdk::Drop) -> bool {
    drop.drag().is_some()
}

/// Whether a drag may carry files to copy. One from another app may turn out to be of
/// links, which come as the same type; the app's own say what they are.
fn carries_files(drop: &gdk::Drop) -> bool {
    if !drop.actions().contains(gdk::DragAction::COPY) {
        return false;
    }
    let formats = drop.formats();
    let formats = if is_own(drop) {
        formats
    } else {
        formats.union_deserialize_types()
    };
    formats.contains_type(gdk::FileList::static_type())
}

/// Have `target` say whether the message `into` gives takes files now. While
/// it doesn't, the drag is refused but not let go of, or the text beneath
/// would take the files as their paths.
fn answer_drags(target: &gtk::DropTarget, into: impl Fn() -> Option<Attachments> + 'static) {
    let answer = Rc::new(move || match into() {
        Some(files) if !files.0.locked.get() => gdk::DragAction::COPY,
        _ => gdk::DragAction::empty(),
    });
    let entered = answer.clone();
    target.connect_enter(move |_, _, _| entered());
    target.connect_motion(move |_, _, _| answer());
}

/// Whether what is dragged is an address, as from a browser, not a file.
fn is_link(file: &gio::File) -> bool {
    ["http", "https", "mailto", "tel"]
        .iter()
        .any(|scheme| file.has_uri_scheme(scheme))
}

/// Which drags of files a `drop_area` takes.
#[derive(Clone, Copy, PartialEq)]
pub enum Drags {
    /// Also from elsewhere in the app, such as a message in another window.
    Any,
    /// Only from other apps: the area has files of its own to drag out.
    FromOutside,
}

/// Have files dropped anywhere on `area` go to the message `into` gives, if
/// any. While they are over it a frame says so, as in Meron. To call once all
/// else floats over `area`, which the frame covers.
pub fn drop_area(
    area: &gtk::Overlay,
    drags: Drags,
    toasts: &adw::ToastOverlay,
    into: impl Fn() -> Option<Attachments> + 'static,
) {
    let says = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    says.set_halign(gtk::Align::Center);
    says.set_valign(gtk::Align::Center);
    says.set_hexpand(true);
    says.append(&gtk::Image::from_icon_name("mail-attachment-symbolic"));
    says.append(&gtk::Label::new(Some(t("chat.dropToAttach"))));
    // It takes the pointer, so nothing beneath it, a web page included,
    // answers the drag.
    let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    frame.add_css_class("drop-frame");
    frame.append(&says);
    frame.set_visible(false);
    area.add_css_class("drop-area");
    area.add_overlay(&frame);

    let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    // Before the text, which would take files as their paths.
    target.set_propagation_phase(gtk::PropagationPhase::Capture);
    // Read as they come over the area, to tell files from links.
    target.set_preload(true);
    let into = Rc::new(into);
    let onto = into.clone();
    target.connect_accept(move |_, drop| {
        (drags == Drags::Any || !is_own(drop)) && carries_files(drop) && onto().is_some()
    });
    let onto = into.clone();
    answer_drags(&target, move || onto());
    // There from when the files are known until they leave or are dropped.
    let (onto, shown) = (into.clone(), frame.downgrade());
    target.connect_value_notify(move |target| {
        let Some(frame) = shown.upgrade() else { return };
        let list = target
            .value()
            .and_then(|value| value.get::<gdk::FileList>().ok());
        let Some(list) = list else {
            return frame.set_visible(false);
        };
        if list.files().iter().all(is_link) {
            // Left to the text, which takes them as they are.
            return target.reject();
        }
        // Unseen while the message takes none, yet still over its text.
        let takes = onto().is_some_and(|files| !files.0.locked.get());
        frame.set_opacity(if takes { 1.0 } else { 0.0 });
        frame.set_visible(true);
    });
    let toasts = toasts.clone();
    target.connect_drop(move |_, value, _, _| {
        into().is_some_and(|files| files.take_dropped(value, &toasts))
    });
    area.add_controller(target);
}

/// Write a pasted picture under `root`, in a folder only the user can read,
/// named by when it was pasted.
fn keep_picture(picture: &gdk::Texture, root: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let folder = root.join(glib::uuid_string_random().as_str());
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let name = chrono::Local::now().format("Pasted %Y-%m-%d %H.%M.%S.png");
    let path = folder.join(name.to_string());
    std::fs::write(&path, picture.save_to_png_bytes())?;
    Ok(path)
}

/// The icon of a file's kind.
fn kind_icon(mime: &str) -> gio::Icon {
    gio::content_type_from_mime_type(mime)
        .map(|kind| gio::content_type_get_symbolic_icon(&kind))
        .unwrap_or_else(|| gio::ThemedIcon::new("text-x-generic-symbolic").upcast())
}

/// How many files a thread's row names before it counts the rest.
const NAMED: usize = 2;

/// The names and kinds of the first files of a thread, and how many more
/// there are.
fn named_files(thread: &Value) -> (Vec<(String, String)>, usize) {
    let files = thread["files"].as_array().map_or(&[][..], Vec::as_slice);
    let named = files.iter().take(NAMED).map(|file| {
        let name = one_line(&str_of(file, "filename"));
        (name, str_of(file, "mime"))
    });
    (named.collect(), files.len().saturating_sub(NAMED))
}

/// The files of a thread under its row, as in Meron: a click on one is on the
/// row. None without any.
pub fn row_chips(thread: &Value) -> Option<gtk::Box> {
    let (named, more) = named_files(thread);
    if named.is_empty() {
        return None;
    }
    let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    chips.add_css_class("row-files");
    for (name, mime) in named {
        let icon = gtk::Image::from_gicon(&kind_icon(&mime));
        icon.set_pixel_size(12);
        let says = gtk::Label::builder()
            .label(&name)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(18)
            .build();
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        chip.add_css_class("row-file");
        chip.set_tooltip_text(Some(&name));
        chip.append(&icon);
        chip.append(&says);
        chips.append(&chip);
    }
    if more > 0 {
        let rest = gtk::Label::new(Some(&format!("+{more}")));
        rest.add_css_class("dim-label");
        chips.append(&rest);
    }
    Some(chips)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn takes_files_while_they_fit() {
        assert_eq!(within_limits(&[MB, 2 * MB], 0), [true, true]);
        // Too large by itself, yet the next one still fits.
        assert_eq!(within_limits(&[101 * MB, MB], 0), [false, true]);
        // The message already carries 100 MB: 50 more fit, then no more.
        assert_eq!(
            within_limits(&[50 * MB, MB, 0], 100 * MB),
            [true, false, true]
        );
        assert!(within_limits(&[], 0).is_empty());
    }

    #[test]
    fn tells_links_from_files() {
        let link = |uri: &str| is_link(&gio::File::for_uri(uri));
        assert!(link("https://example.org/plan.pdf"));
        assert!(link("mailto:a@example.org"));
        assert!(!link("file:///home/me/plan.pdf"));
        assert!(!link("sftp://example.org/plan.pdf"));
    }

    #[test]
    fn hands_the_core_a_path() {
        let file = Attached {
            path: "/home/me/plan.pdf".into(),
            name: "plan.pdf".into(),
            mime: "application/pdf".into(),
            size: 10,
        };
        assert_eq!(
            file.param(),
            json!({ "filename": "plan.pdf", "mime": "application/pdf", "path": "/home/me/plan.pdf" })
        );
    }

    #[test]
    fn a_row_names_two_files_and_counts_the_rest() {
        let file = |name: &str| json!({ "filename": name, "mime": "text/plain" });
        let named = |thread: &Value| {
            let (named, more) = named_files(thread);
            let names: Vec<_> = named.into_iter().map(|(name, _)| name).collect();
            (names.join(","), more)
        };
        let none = json!({ "files": [] });
        assert_eq!(named(&json!({})), (String::new(), 0));
        assert_eq!(named(&none), (String::new(), 0));
        let one = json!({ "files": [file("a")] });
        assert_eq!(named(&one), ("a".into(), 0));
        let four = json!({ "files": [file("a"), file("b"), file("c"), file("d")] });
        assert_eq!(named(&four), ("a,b".into(), 2));
    }
}
