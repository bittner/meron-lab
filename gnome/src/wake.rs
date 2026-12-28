//! Tells the core when the computer wakes, or is online again: connections it
//! held look alive but are dead, and new mail would wait on them.

use super::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const LOGIN: &str = "org.freedesktop.login1";

/// How long the network has to settle, and for signs of the same waking.
const SETTLES: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Wake {
    waits: Cell<bool>,
    online: Cell<bool>,
    sleeping: RefCell<Option<gio::SignalSubscription>>,
}

impl Window {
    pub fn wire_wake(self: &Rc<Self>) {
        let network = gio::NetworkMonitor::default();
        self.wake.online.set(network.is_network_available());
        let w = Rc::downgrade(self);
        network.connect_network_changed(move |_, online| {
            // Told of every change, as of a container's own network too.
            if let Some(w) = w.upgrade()
                && !w.wake.online.replace(online)
                && online
            {
                w.woke();
            }
        });
        let w = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // Without it, there is no sleep to be told of.
            let Ok(system) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            let Some(this) = w.upgrade() else { return };
            let told = system.subscribe_to_signal(
                Some(LOGIN),
                Some("org.freedesktop.login1.Manager"),
                Some("PrepareForSleep"),
                Some("/org/freedesktop/login1"),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    // True as it goes to sleep.
                    if signal.parameters.get::<(bool,)>() == Some((false,))
                        && let Some(w) = w.upgrade()
                    {
                        w.woke();
                    }
                },
            );
            this.wake.sleeping.replace(Some(told));
        });
    }

    fn woke(self: &Rc<Self>) {
        if self.wake.waits.replace(true) {
            return;
        }
        let w = self.clone();
        glib::timeout_add_local_once(SETTLES, move || {
            w.wake.waits.set(false);
            glib::spawn_future_local(async move {
                // Of this computer's core: a server has its own connections.
                if let Err(err) = w.core.call_here("system.resumed", json!({})).await {
                    eprintln!("meron-gnome: system.resumed: {err}");
                }
            });
        });
    }
}
