//! What was sent and received, kept across restarts for the Activity
//! screen: one line per file in `activity.txt` beside the identity, newest
//! first. Recorded here, where every event passes, so files that move while
//! no window is open (Android's background service) are kept too.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::api::nudge::{AppEvent, HistoryEntry};

/// Finished files kept.
const KEEP: usize = 300;
const FILE: &str = "activity.txt";
/// Files to or from the same device starting within this long of the last
/// one ending count as one send (as the window groups them).
const SAME_SEND: Duration = Duration::from_secs(4);

pub(crate) struct History {
    path: PathBuf,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Finished, newest first.
    done: Vec<HistoryEntry>,
    /// Still moving, by transfer ID.
    live: HashMap<i64, HistoryEntry>,
    /// Per device and direction: the current send's group, files of it
    /// still moving, and when the last one ended.
    sends: HashMap<(String, bool), (i64, usize, Option<Instant>)>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl History {
    pub(crate) fn load(dir: PathBuf) -> Self {
        let path = dir.join(FILE);
        let done = std::fs::read_to_string(&path)
            .map(|text| text.lines().filter_map(parse).take(KEEP).collect())
            .unwrap_or_default();
        Self {
            path,
            inner: Mutex::new(Inner {
                done,
                ..Default::default()
            }),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Finished files, newest first.
    pub(crate) fn list(&self) -> Vec<HistoryEntry> {
        self.inner().done.clone()
    }

    pub(crate) fn forget(&self, keys: &[String]) {
        let mut inner = self.inner();
        inner.done.retain(|e| !keys.contains(&e.key));
        self.save(&inner);
    }

    pub(crate) fn clear(&self) {
        let mut inner = self.inner();
        inner.done.clear();
        self.save(&inner);
    }

    /// Follow one event. `name` gives a device's name from its ID.
    pub(crate) fn observe(&self, event: &AppEvent, name: impl FnOnce(&str) -> Option<String>) {
        let mut inner = self.inner();
        match event {
            AppEvent::TransferStarted {
                id,
                device_id,
                incoming,
                file_name,
                size,
            } => {
                let started = now_ms();
                let send = inner
                    .sends
                    .entry((device_id.clone(), *incoming))
                    .or_insert((started, 0, None));
                let same = send.1 > 0 || send.2.is_some_and(|t| t.elapsed() < SAME_SEND);
                if !same {
                    send.0 = started;
                }
                send.1 += 1;
                let group = send.0;
                inner.live.insert(
                    *id,
                    HistoryEntry {
                        key: format!("{started}-{id}"),
                        group,
                        device_id: device_id.clone(),
                        device_name: name(device_id).unwrap_or_default(),
                        incoming: *incoming,
                        file_name: file_name.clone(),
                        size: *size,
                        started_ms: started,
                        ended_ms: 0,
                        outcome: String::new(),
                        asked: false,
                        accepted: false,
                        path: String::new(),
                    },
                );
            }
            AppEvent::TransferPending { id } | AppEvent::TransferDelivered { id } => {
                if let Some(e) = inner.live.get_mut(id) {
                    e.asked = true;
                }
            }
            AppEvent::TransferAccepted { id } => {
                if let Some(e) = inner.live.get_mut(id) {
                    e.accepted = true;
                }
            }
            AppEvent::TransferDone { id, path, .. } => {
                self.finish(&mut inner, *id, "done", path);
            }
            AppEvent::TransferFailed { id, error } => {
                self.finish(&mut inner, *id, error, "");
            }
            _ => {}
        }
    }

    fn finish(&self, inner: &mut Inner, id: i64, outcome: &str, path: &str) {
        let Some(mut entry) = inner.live.remove(&id) else { return };
        entry.ended_ms = now_ms();
        entry.outcome = outcome.to_owned();
        entry.path = path.to_owned();
        if let Some(send) = inner.sends.get_mut(&(entry.device_id.clone(), entry.incoming)) {
            send.1 = send.1.saturating_sub(1);
            send.2 = Some(Instant::now());
        }
        inner.done.insert(0, entry);
        inner.done.truncate(KEEP);
        self.save(inner);
    }

    fn save(&self, inner: &Inner) {
        let text: String = inner.done.iter().map(line).collect();
        let tmp = self.path.with_extension("tmp");
        if std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &self.path)).is_err() {
            log::warn!("couldn't save the activity history");
        }
    }
}

/// Tabs and line breaks would break the line format.
fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

fn line(e: &HistoryEntry) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        clean(&e.key),
        e.group,
        clean(&e.device_id),
        clean(&e.device_name),
        u8::from(e.incoming),
        e.size,
        e.started_ms,
        e.ended_ms,
        clean(&e.outcome),
        u8::from(e.asked),
        u8::from(e.accepted),
        clean(&e.path),
        clean(&e.file_name),
    )
}

fn parse(line: &str) -> Option<HistoryEntry> {
    let f: Vec<&str> = line.split('\t').collect();
    if f.len() != 13 {
        return None;
    }
    Some(HistoryEntry {
        key: f[0].to_owned(),
        group: f[1].parse().ok()?,
        device_id: f[2].to_owned(),
        device_name: f[3].to_owned(),
        incoming: f[4] == "1",
        size: f[5].parse().ok()?,
        started_ms: f[6].parse().ok()?,
        ended_ms: f[7].parse().ok()?,
        outcome: f[8].to_owned(),
        asked: f[9] == "1",
        accepted: f[10] == "1",
        path: f[11].to_owned(),
        file_name: f[12].to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(id: i64, device: &str, name: &str) -> AppEvent {
        AppEvent::TransferStarted {
            id,
            device_id: device.into(),
            incoming: false,
            file_name: name.into(),
            size: 10,
        }
    }

    #[test]
    fn keeps_finished_files_across_restarts_grouped_by_send() {
        let dir = std::env::temp_dir().join(format!("nudge-history-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join(FILE));
        let h = History::load(dir.clone());
        let named = |_: &str| Some("Laptop".to_owned());
        h.observe(&started(1, "a", "one\tname.jpg"), named);
        h.observe(&started(2, "a", "two.jpg"), named);
        h.observe(&AppEvent::TransferPending { id: 1 }, named);
        h.observe(&AppEvent::TransferAccepted { id: 1 }, named);
        h.observe(
            &AppEvent::TransferDone { id: 1, path: "/x/one.jpg".into(), bytes: 10, seconds: 1.0, resumed_from: 0 },
            named,
        );
        h.observe(&AppEvent::TransferFailed { id: 2, error: "they cancelled".into() }, named);
        // Still moving: not listed yet.
        h.observe(&started(3, "b", "three.jpg"), named);

        let again = History::load(dir.clone());
        let list = again.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].outcome, "they cancelled");
        assert_eq!(list[1].file_name, "one name.jpg");
        assert!(list[1].asked && list[1].accepted);
        assert_eq!(list[1].device_name, "Laptop");
        assert_eq!(list[0].group, list[1].group, "one send");

        again.forget(&[list[0].key.clone()]);
        assert_eq!(History::load(dir.clone()).list().len(), 1);
        again.clear();
        assert!(History::load(dir.clone()).list().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
