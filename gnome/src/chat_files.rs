//! The files waiting to be sent in chats, kept for the next start. The core
//! keeps a chat's draft without them, and what was recorded or pasted is
//! nowhere else: it stays in a folder of the profile until it is sent or
//! taken out.

use super::attachments::Attached;
use super::recorder::Voice;
use super::{Window, ask, chats, str_of};
use serde_json::{Value, json};
use std::cell::RefCell;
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

/// The files of `list` that are still there.
fn from_json(list: &Value) -> Waiting {
    let file = |file: &Value| {
        let path = str_of(file, "path");
        let found = std::fs::metadata(&path)
            .ok()
            .filter(|found| found.is_file())?;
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
            size: found.len(),
        };
        Some((attached, voice))
    };
    let mut waiting = Waiting::new();
    for (key, files) in list.as_object().into_iter().flatten() {
        let files: Vec<_> = files.as_array().into_iter().flatten().collect();
        let files: Vec<_> = files.into_iter().filter_map(file).collect();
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
    }

    /// The files left in the chat drafts are named `key` for.
    pub fn take(&self, key: &str) -> Vec<(Attached, Option<Voice>)> {
        self.left.borrow_mut().remove(key).unwrap_or_default()
    }

    fn write(
        &self,
        folder: &Path,
        unsent: &HashMap<String, chats::Unsent>,
        voices: &HashMap<String, Voice>,
    ) {
        let mut waiting = self.left.borrow().clone();
        for (key, unsent) in unsent.iter().filter(|(_, unsent)| !unsent.files.is_empty()) {
            let files = unsent.files.iter();
            let files = files.map(|file| (file.clone(), voices.get(&file.path).cloned()));
            waiting.entry(key.clone()).or_default().extend(files);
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
        before.write(
            &folder,
            &HashMap::from([("chat".to_string(), unsent)]),
            &HashMap::from([(kept.clone(), voice.clone())]),
        );

        let after = ChatFiles::default();
        after.read(&folder);
        assert!(Path::new(&kept).exists());
        assert!(!Path::new(&sent).exists());
        // Its chat not opened, it goes on waiting as another's change.
        after.write(&folder, &HashMap::new(), &HashMap::new());
        let again = ChatFiles::default();
        again.read(&folder);
        assert_eq!(again.take("chat"), [(attached, Some(voice))]);
        // Taken out of the message, it goes with the next start.
        again.write(&folder, &HashMap::new(), &HashMap::new());
        ChatFiles::default().read(&folder);
        assert!(!Path::new(&kept).exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
