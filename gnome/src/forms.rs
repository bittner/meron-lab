//! Finishing a form from the keyboard, the same in every form, as Meron
//! does: in a field of more than one line Enter starts a new line, so
//! Ctrl+Enter presses the form's main button (Send, Done) instead, from any
//! of its fields, and not while that button is disabled. Meron's
//! spec/forms.json describes this for every frontend; the tests below replay
//! it against [`outcome`], and check that every form goes through
//! [`submit_on_shortcut`] rather than a key check of its own.

use gtk::prelude::*;
use gtk::{gdk, glib};

/// What a key pressed in a form does.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// Presses the main button.
    Submit,
    /// Taken, so no line break is typed, but the button stays unpressed.
    Nothing,
    /// Left to the field: Enter types a line break there.
    Field,
}

/// Whether `key` with `modifiers` is the shortcut: Ctrl+Enter, with no other
/// modifier, so Shift+Ctrl+Enter is not.
fn is_shortcut(key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    let held = modifiers
        & (gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK
            | gdk::ModifierType::META_MASK);
    matches!(
        key,
        gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter
    ) && held == gdk::ModifierType::CONTROL_MASK
}

/// What the key does, given whether an input method took it, composing a
/// character, and whether the main button is enabled.
fn outcome(key: gdk::Key, modifiers: gdk::ModifierType, composing: bool, enabled: bool) -> Outcome {
    if !is_shortcut(key, modifiers) {
        Outcome::Field
    } else if composing || !enabled {
        Outcome::Nothing
    } else {
        Outcome::Submit
    }
}

/// Makes Ctrl+Enter anywhere in `form` press `button`, as a click would: the
/// one place every form in this app finishes from the keyboard.
pub fn submit_on_shortcut(form: &impl IsA<gtk::Widget>, button: &impl IsA<gtk::Button>) {
    let keys = gtk::EventControllerKey::new();
    // Ahead of the text view, which would type Ctrl+Enter as a line break.
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let button = button.upcast_ref::<gtk::Button>().downgrade();
    keys.connect_key_pressed(move |keys, key, _, modifiers| {
        let Some(button) = button.upgrade() else {
            return glib::Propagation::Proceed;
        };
        if !is_shortcut(key, modifiers) {
            return glib::Propagation::Proceed;
        }
        // An input method composing a character keeps its keys: offered
        // them first, as the text view itself would.
        let composing = keys
            .widget()
            .and_then(|form| form.root())
            .and_then(|root| root.focus())
            .and_then(|focus| focus.downcast::<gtk::TextView>().ok())
            .zip(keys.current_event())
            .is_some_and(|(text, event)| text.im_context_filter_keypress(event));
        if outcome(key, modifiers, composing, button.is_sensitive()) == Outcome::Submit {
            button.emit_clicked();
        }
        glib::Propagation::Stop
    });
    form.add_controller(keys);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Meron's spec/forms.json, from the checkout this is built against.
    fn spec() -> Value {
        let path = concat!(env!("MERON_DIR"), "/spec/forms.json");
        let text = std::fs::read_to_string(path).unwrap_or_else(|err| {
            panic!("{path}: {err}; build against a Meron commit that has it (see meron.rev)")
        });
        serde_json::from_str(&text).expect("spec/forms.json is JSON")
    }

    fn applies(item: &Value) -> bool {
        item["frontends"]
            .as_array()
            .is_none_or(|frontends| frontends.iter().any(|name| name == "gnome"))
    }

    /// "Shift+Ctrl+Enter" and the like, as GTK reports them.
    fn keys(press: &str) -> (gdk::Key, gdk::ModifierType) {
        let mut modifiers = gdk::ModifierType::empty();
        let mut key = gdk::Key::VoidSymbol;
        for part in press.split('+') {
            match part {
                "Ctrl" => modifiers |= gdk::ModifierType::CONTROL_MASK,
                "Shift" => modifiers |= gdk::ModifierType::SHIFT_MASK,
                "Alt" => modifiers |= gdk::ModifierType::ALT_MASK,
                "Enter" => key = gdk::Key::Return,
                other => panic!("unknown key {other}"),
            }
        }
        (key, modifiers)
    }

    #[test]
    fn keys_follow_merons_spec() {
        let spec = spec();
        for scenario in spec["keys"]
            .as_array()
            .expect("keys")
            .iter()
            .filter(|s| applies(s))
        {
            let name = scenario["name"].as_str().unwrap_or_default();
            let (key, modifiers) = keys(scenario["press"].as_str().expect("press"));
            let composing = scenario["composing"].as_bool().unwrap_or(false);
            let enabled = scenario["button"].as_str() != Some("disabled");
            let expected = match scenario["result"].as_str() {
                Some("submit") => Outcome::Submit,
                // Enter is left to the field, which types the line break.
                Some("newLine") => Outcome::Field,
                Some("nothing") => {
                    // Not the shortcut at all, or taken without pressing.
                    if is_shortcut(key, modifiers) {
                        Outcome::Nothing
                    } else {
                        Outcome::Field
                    }
                }
                other => panic!("{name}: unknown result {other:?}"),
            };
            assert_eq!(
                outcome(key, modifiers, composing, enabled),
                expected,
                "{name}"
            );
        }
    }

    /// Where each of the spec's forms is here.
    const FORMS: &[(&str, &str)] = &[
        ("new mail", "compose.rs"),
        ("quick reply", "reader.rs"),
        ("task details", "task_editor.rs"),
    ];
    /// The spec's forms this app doesn't have yet.
    const NOT_HERE: &[&str] = &[
        "contact note",
        "contact",
        "calendar event",
        "rule import",
        "sync join code",
    ];

    fn source(file: &str) -> String {
        let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path}: {err}"))
    }

    #[test]
    fn every_form_in_merons_spec_goes_through_the_shared_handling() {
        let spec = spec();
        for form in spec["forms"]
            .as_array()
            .expect("forms")
            .iter()
            .filter(|f| applies(f))
        {
            let name = form["name"].as_str().expect("name");
            if NOT_HERE.contains(&name) {
                continue;
            }
            let (_, file) = FORMS
                .iter()
                .find(|(form, _)| *form == name)
                .unwrap_or_else(|| panic!("{name}: say where it is, or that it isn't here"));
            assert!(
                source(file).contains("forms::submit_on_shortcut("),
                "{name} ({file}) finishes on Ctrl+Enter through forms::submit_on_shortcut"
            );
        }
    }

    #[test]
    fn every_field_of_several_lines_is_in_a_listed_form() {
        let dir = format!("{}/src", env!("CARGO_MANIFEST_DIR"));
        let mut unlisted = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("src") {
            let file = entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("name");
            if !file.ends_with(".rs") || file == "forms.rs" {
                continue;
            }
            let text = source(&file);
            let several_lines =
                text.contains("gtk::TextView::builder()") || text.contains("gtk::TextView::new(");
            if several_lines && !FORMS.iter().any(|(_, listed)| *listed == file) {
                unlisted.push(file);
            }
        }
        assert!(
            unlisted.is_empty(),
            "fields of several lines outside a listed form: {unlisted:?}"
        );
    }
}
