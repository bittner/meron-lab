//! What My Tasks says after a task is ticked off or deleted, and how the
//! notice's Undo takes the change back. Meron's spec/tasks.json describes this
//! for every frontend; the tests below replay it.

use super::i18n::t;
use serde_json::{Value, json};

/// A notice over My Tasks: what it says and, when the change can be taken
/// back, the core call its Undo makes.
#[derive(Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    pub undo: Option<(&'static str, Value)>,
}

/// After ticking a task off or taking it back. Only a tick says anything: the
/// task drops into the folded Completed section, out of sight, so the notice
/// says where it went and offers it back.
pub fn after_tick(task_id: &str, done: bool) -> Option<Notice> {
    done.then(|| Notice {
        text: t("tasks.taskCompleted").to_string(),
        undo: Some((
            "tasks.setDone",
            json!({ "task_id": task_id, "done": false }),
        )),
    })
}

/// After a delete. Tasks live only on this device, so Undo hands the core back
/// whatever it gave to restore; without that, the notice only says so.
pub fn after_delete(answer: &Value) -> Notice {
    let restore = &answer["restore"];
    Notice {
        text: t("tasks.taskDeleted").to_string(),
        undo: (!restore.is_null()).then(|| ("tasks.restore", json!({ "restore": restore }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A core holding one list, where a task keeps its place through every
    /// change. Tasks are known by their titles, with when they were ticked
    /// off (0 while open): like the real one, it lists the completed tasks
    /// most recently ticked first.
    struct Core {
        tasks: Vec<(String, u32)>,
        removed: Vec<(usize, (String, u32))>,
        ticks: u32,
        undoable: bool,
    }

    impl Core {
        fn call(&mut self, method: &str, params: &Value) -> Value {
            let id = params["task_id"].as_str().unwrap_or_default().to_string();
            match method {
                "tasks.setDone" => {
                    let done = params["done"].as_bool().expect("done");
                    self.ticks += 1;
                    for task in &mut self.tasks {
                        if task.0 == id {
                            task.1 = if done { self.ticks } else { 0 };
                        }
                    }
                    json!({})
                }
                "tasks.delete" => {
                    let at = self
                        .tasks
                        .iter()
                        .position(|task| task.0 == id)
                        .expect("task");
                    self.removed.push((at, self.tasks.remove(at)));
                    let restore = if self.undoable {
                        json!({ "task_id": id })
                    } else {
                        Value::Null
                    };
                    json!({ "ok": true, "restore": restore })
                }
                "tasks.restore" => {
                    let id = params["restore"]["task_id"].as_str().expect("restore");
                    let index = self
                        .removed
                        .iter()
                        .position(|(_, task)| task.0 == id)
                        .expect("removed");
                    let (at, task) = self.removed.remove(index);
                    self.tasks.insert(at, task);
                    json!({ "ok": true, "restored": 1 })
                }
                other => panic!("unexpected call {other}"),
            }
        }

        fn titles(&self, done: bool) -> Vec<String> {
            let mut tasks: Vec<&(String, u32)> = self
                .tasks
                .iter()
                .filter(|task| (task.1 > 0) == done)
                .collect();
            tasks.sort_by_key(|task| std::cmp::Reverse(task.1));
            tasks.into_iter().map(|task| task.0.clone()).collect()
        }
    }

    fn titles(value: &Value) -> Vec<String> {
        value
            .as_array()
            .expect("titles")
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect()
    }

    /// Meron's spec/tasks.json, from the checkout this is built against.
    fn spec() -> Value {
        let path = concat!(env!("MERON_DIR"), "/spec/tasks.json");
        let text = std::fs::read_to_string(path).unwrap_or_else(|err| {
            panic!("{path}: {err}; build against a Meron commit that has it (see meron.rev)")
        });
        serde_json::from_str(&text).expect("spec/tasks.json is JSON")
    }

    #[test]
    fn notices_follow_merons_spec() {
        let spec = spec();
        let scenarios = spec["scenarios"].as_array().expect("scenarios");
        assert!(!scenarios.is_empty());
        for scenario in scenarios {
            let elsewhere = scenario["frontends"]
                .as_array()
                .is_some_and(|names| !names.iter().any(|name| name == "gnome"));
            if elsewhere {
                continue;
            }
            let name = scenario["name"].as_str().unwrap_or_default();
            let start = &scenario["start"];
            // `start` lists the completed tasks most recently ticked first.
            let completed = titles(&start["completed"]);
            let ticks = completed.len() as u32;
            let mut core = Core {
                tasks: titles(&start["open"])
                    .into_iter()
                    .map(|title| (title, 0))
                    .chain(completed.into_iter().zip((1..=ticks).rev()))
                    .collect(),
                removed: Vec::new(),
                ticks,
                undoable: scenario["undoable"].as_bool().unwrap_or(true),
            };
            let mut shown: Option<Notice> = None;
            for (index, step) in scenario["steps"]
                .as_array()
                .expect("steps")
                .iter()
                .enumerate()
            {
                let action = step["do"].as_str().expect("do");
                let task = step["task"].as_str().unwrap_or_default();
                let at = format!("{name}: step {} ({action})", index + 1);
                shown = match action {
                    "tick" | "untick" => {
                        let done = action == "tick";
                        core.call("tasks.setDone", &json!({ "task_id": task, "done": done }));
                        after_tick(task, done)
                    }
                    "delete" => Some(after_delete(
                        &core.call("tasks.delete", &json!({ "task_id": task })),
                    )),
                    "undo" => {
                        let notice = shown
                            .take()
                            .unwrap_or_else(|| panic!("{at}: no notice to undo"));
                        let (method, params) =
                            notice.undo.unwrap_or_else(|| panic!("{at}: no Undo"));
                        core.call(method, &params);
                        None
                    }
                    other => panic!("unknown step {other}"),
                };
                assert_eq!(core.titles(false), titles(&step["open"]), "{at}: open");
                assert_eq!(
                    core.titles(true),
                    titles(&step["completed"]),
                    "{at}: completed"
                );
                let want = &step["notice"];
                match &shown {
                    None => assert!(want.is_null(), "{at}: no notice, but {want} expected"),
                    Some(notice) => {
                        assert_eq!(
                            Some(notice.text.as_str()),
                            want["text"].as_str(),
                            "{at}: notice"
                        );
                        assert_eq!(
                            Some(notice.undo.is_some()),
                            want["undo"].as_bool(),
                            "{at}: Undo"
                        );
                    }
                }
            }
        }
    }
}
