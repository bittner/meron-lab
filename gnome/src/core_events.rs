//! What the core tells as it happens, and who in the window hears of it.

use super::startup::Startup;
use super::{Window, core, server};
use gtk::glib;
use std::rc::Rc;

impl Window {
    /// Act on the core's events for as long as it runs.
    pub(super) fn follow_core(self: &Rc<Self>, startup: Rc<Startup>) {
        let events = self.core.events.clone();
        let w = Rc::downgrade(self);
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
    }
}
