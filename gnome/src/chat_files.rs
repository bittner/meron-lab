//! The files waiting to be sent in chats, kept for the next start. The core
//! keeps a chat's draft without them, and what was recorded or pasted is
//! nowhere else: it stays in a folder of the profile until it is sent or
//! taken out.

use super::attachments::Attached;
use super::recorder::Voice;
use super::{Window, ask, chats, str_of};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The files of each chat, as drafts are named.
type Waiting = BTreeMap<String, Vec<(Attached, Option<Voice>)>>;

#[derive(Default)]
pub struct ChatFiles {
    /// Those of the last run whose chat wasn't opened yet.
    left: RefCell<Waiting>,
    /// The list as it is on disk.
    written: RefCell<String>,
    /// Whether that was read: until then, writing would drop what it names.
    known: Cell<bool>,
    /// Whose chats these are: a server's, by its ID, or this computer's.
    /// Accounts and chats of two of them may have the same IDs.
    place: RefCell<String>,
}

fn list_in(folder: &Path) -> PathBuf {
    folder.join("files.json")
}

fn to_json(waiting: &Waiting) -> Value {
    let file = |(file, voice): &(Attached, Option<Voice>)| {
        json!({
            "path": file.path,
            "name": file.name,
            "mime": file.mime,
            "voice_ms": voice.as_ref().map(|voice| voice.duration_ms),
        })
    };
    waiting
        .iter()
        .map(|(key, files)| (key.clone(), files.iter().map(file).collect::<Value>()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The files of `list`, also those not there now: their drive may be back by
/// the time their chat is opened.
fn from_json(list: &Value) -> Waiting {
    let file = |file: &Value| {
        let path = str_of(file, "path");
        let mime = str_of(file, "mime");
        let voice = file["voice_ms"].as_i64().map(|duration_ms| Voice {
            path: path.clone().into(),
            mime: mime.clone(),
            duration_ms,
        });
        let attached = Attached {
            path,
            name: str_of(file, "name"),
            mime,
            size: 0,
        };
        (attached, voice)
    };
    let mut waiting = Waiting::new();
    for (key, files) in list.as_object().into_iter().flatten() {
        let files: Vec<_> = files.as_array().into_iter().flatten().collect();
        let files: Vec<_> = files.into_iter().map(file).collect();
        if !files.is_empty() {
            waiting.insert(key.clone(), files);
        }
    }
    waiting
}

/// Remove what was made in `folder` for messages sent or given up since. Each
/// file is in a folder of its own there.
fn prune(folder: &Path, waiting: &Waiting) {
    let kept: HashSet<&Path> = waiting
        .values()
        .flatten()
        .filter_map(|(file, _)| Path::new(&file.path).parent())
        .collect();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() && !kept.contains(path.as_path()) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

impl ChatFiles {
    /// Read what the last run left in `folder`.
    pub fn read(&self, folder: &Path) {
        let list = match std::fs::read_to_string(list_in(folder)) {
            Ok(list) => list,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            // It may name files that are nowhere else.
            Err(err) => return eprintln!("meron-gnome: the files of chats: {err}"),
        };
        let waiting = if list.is_empty() {
            Waiting::new()
        } else {
            match serde_json::from_str(&list) {
                Ok(list) => from_json(&list),
                Err(err) => return eprintln!("meron-gnome: the files of chats: {err}"),
            }
        };
        prune(folder, &waiting);
        self.left.replace(waiting);
        self.written.replace(list);
        self.known.set(true);
    }

    /// The chats from here on are those of `place`.
    pub fn set_place(&self, place: String) {
        self.place.replace(place);
    }

    fn placed(&self, key: &str) -> String {
        match self.place.borrow().as_str() {
            "" => key.to_string(),
            place => format!("{place}\n{key}"),
        }
    }

    /// The files left in the chat drafts are named `key` for, and the paths of
    /// those that aren't there any more.
    pub fn take(&self, key: &str) -> (Vec<(Attached, Option<Voice>)>, Vec<String>) {
        let key = self.placed(key);
        let left = self.left.borrow_mut().remove(&key).unwrap_or_default();
        let (mut files, mut missing) = (Vec::new(), Vec::new());
        for (mut file, voice) in left {
            match std::fs::metadata(&file.path) {
                Ok(found) if found.is_file() => {
                    file.size = found.len();
                    files.push((file, voice));
                }
                _ => missing.push(file.path),
            }
        }
        (files, missing)
    }

    /// Remove what is left for the chats of `account`, and what was made in
    /// `folder` for them or for `files`.
    pub fn forget(&self, folder: &Path, account: &str, files: Vec<Attached>) {
        let own = self.placed(&format!("{account}:"));
        let mut gone = files;
        self.left.borrow_mut().retain(|key, left| {
            let kept = !key.starts_with(&own);
            if !kept {
                gone.extend(left.drain(..).map(|(file, _)| file));
            }
            kept
        });
        for file in gone {
            // The user's own files are elsewhere.
            if let Some(made) = Path::new(&file.path).parent()
                && made.parent() == Some(folder)
            {
                let _ = std::fs::remove_dir_all(made);
            }
        }
    }

    fn write(
        &self,
        folder: &Path,
        unsent: &HashMap<String, chats::Unsent>,
        voices: &HashMap<String, Voice>,
    ) {
        if !self.known.get() {
            return;
        }
        let mut waiting = self.left.borrow().clone();
        for (key, unsent) in unsent.iter().filter(|(_, unsent)| !unsent.files.is_empty()) {
            let files = unsent.files.iter();
            let files = files.map(|file| (file.clone(), voices.get(&file.path).cloned()));
            waiting.entry(self.placed(key)).or_default().extend(files);
        }
        let list = to_json(&waiting).to_string();
        // Never written, and nothing to write.
        if list == *self.written.borrow() || (waiting.is_empty() && !list_in(folder).exists()) {
            return;
        }
        let made = std::fs::create_dir_all(folder);
        match made.and_then(|()| ask::write_whole(&list_in(folder), list.as_bytes(), true)) {
            Ok(()) => {
                self.written.replace(list);
            }
            Err(err) => eprintln!("meron-gnome: the files of chats: {err}"),
        }
    }
}

impl Window {
    /// Note which files wait in chats, where that changed.
    pub fn save_chat_files(&self) {
        let chats = &self.chats;
        chats.files.write(
            &self.core.profile.chat_files(),
            &chats.unsent.borrow(),
            &chats.voices.borrow(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_recorded_waits_for_the_next_start() {
        let folder = std::env::temp_dir().join(format!("meron-chat-files-{}", std::process::id()));
        let made = |name: &str| {
            let folder = folder.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let path = folder.join("voice.m4a");
            std::fs::write(&path, b"sound").unwrap();
            path.to_string_lossy().into_owned()
        };
        let (kept, sent) = (made("kept"), made("sent"));
        let voice = Voice {
            path: kept.clone().into(),
            mime: "audio/mp4".into(),
            duration_ms: 1500,
        };
        let attached = Attached {
            path: kept.clone(),
            name: "voice.m4a".into(),
            mime: "audio/mp4".into(),
            size: 5,
        };
        let unsent = chats::Unsent {
            files: vec![attached.clone()],
            ..Default::default()
        };
        let before = ChatFiles::default();
        // Not read yet, the list isn't replaced.
        std::fs::write(list_in(&folder), "{").unwrap();
        before.read(&folder);
        before.write(&folder, &HashMap::new(), &HashMap::new());
        assert_eq!(std::fs::read_to_string(list_in(&folder)).unwrap(), "{");
        assert!(Path::new(&sent).exists());
        std::fs::remove_file(list_in(&folder)).unwrap();
        before.known.set(true);
        before.write(
            &folder,
            &HashMap::from([("chat".to_string(), unsent)]),
            &HashMap::from([(kept.clone(), voice.clone())]),
        );

        let after = ChatFiles::default();
        after.read(&folder);
        assert!(Path::new(&kept).exists());
        assert!(!Path::new(&sent).exists());
        // A server's chat of the same name isn't given it.
        after.set_place("server".into());
        assert_eq!(after.take("chat"), (vec![], vec![]));
        // Its chat not opened, it goes on waiting as another's change.
        after.write(&folder, &HashMap::new(), &HashMap::new());
        let again = ChatFiles::default();
        again.read(&folder);
        assert_eq!(again.take("chat"), (vec![(attached, Some(voice))], vec![]));
        // On a drive that isn't there at the start, it is still known.
        let away = Path::new(&kept).with_extension("away");
        std::fs::rename(&kept, &away).unwrap();
        let late = ChatFiles::default();
        late.read(&folder);
        late.write(&folder, &HashMap::new(), &HashMap::new());
        std::fs::rename(&away, &kept).unwrap();
        assert_eq!(late.take("chat").0.len(), 1);
        let gone = ChatFiles::default();
        gone.read(&folder);
        std::fs::rename(&kept, &away).unwrap();
        assert_eq!(gone.take("chat"), (vec![], vec![kept.clone()]));
        std::fs::rename(&away, &kept).unwrap();
        // Taken out of the message, it goes with the next start.
        again.write(&folder, &HashMap::new(), &HashMap::new());
        ChatFiles::default().read(&folder);
        assert!(!Path::new(&kept).exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_waits_goes_with_its_account() {
        let folder = std::env::temp_dir().join(format!("meron-chat-gone-{}", std::process::id()));
        let made = |name: &str| {
            let path = folder.join(name).join("a.png");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"image").unwrap();
            let path = path.to_string_lossy().into_owned();
            let (name, mime) = ("a.png".into(), "image/png".into());
            (
                Attached {
                    path,
                    name,
                    mime,
                    size: 5,
                },
                None,
            )
        };
        let (gone, open, kept) = (made("gone"), made("open"), made("kept"));
        let files = ChatFiles::default();
        files.left.replace(Waiting::from([
            ("a:1".to_string(), vec![gone.clone()]),
            ("ab:1".to_string(), vec![kept.clone()]),
        ]));
        files.forget(&folder, "a", vec![open.0.clone()]);
        let there = |file: &(Attached, Option<Voice>)| Path::new(&file.0.path).exists();
        assert!(!there(&gone) && !there(&open) && there(&kept));
        assert_eq!(files.take("a:1"), (vec![], vec![]));
        assert_eq!(files.take("ab:1").0, [kept]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
