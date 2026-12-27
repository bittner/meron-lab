//! A web page over all of the window while it is fullscreen, as for a video.
//! WebKit has the window fill the screen, but leaves the page in its column.

use adw::prelude::*;
use webkit::prelude::*;

/// Let `page` fill the screen, and go back to `slot` after.
pub fn fill_the_screen(page: &webkit::WebView, slot: &adw::Bin) {
    page.connect_enter_fullscreen(|page| {
        let window = page.root().and_downcast::<adw::ApplicationWindow>();
        let over = window.and_then(|window| window.content());
        if let (Some(over), Some(slot)) = (
            over.and_downcast::<gtk::Overlay>(),
            page.parent().and_downcast::<adw::Bin>(),
        ) {
            slot.set_child(None::<&gtk::Widget>);
            over.add_overlay(page);
            page.grab_focus();
        }
        false
    });
    let back = slot.downgrade();
    page.connect_leave_fullscreen(move |page| {
        if let (Some(over), Some(slot)) = (cover_of(page), back.upgrade()) {
            over.remove_overlay(page);
            slot.set_child(Some(page));
            page.grab_focus();
        }
        false
    });
    // The app went elsewhere, as when a notification was clicked.
    let page = page.downgrade();
    slot.connect_unmap(move |_| {
        if let Some(page) = page.upgrade() {
            uncover(&page);
        }
    });
}

/// What `page` is over the window in, when it is.
fn cover_of(page: &webkit::WebView) -> Option<gtk::Overlay> {
    page.parent().and_downcast()
}

/// Have `page` no longer fill the screen: WebKit leaves with the window.
pub fn uncover(page: &webkit::WebView) {
    if cover_of(page).is_some()
        && let Some(window) = page.root().and_downcast::<gtk::Window>()
    {
        window.unfullscreen();
    }
}

/// Take `page` off the window for good, if it is over it.
pub fn take_away(page: &webkit::WebView) {
    if let Some(over) = cover_of(page) {
        uncover(page);
        over.remove_overlay(page);
    }
}
