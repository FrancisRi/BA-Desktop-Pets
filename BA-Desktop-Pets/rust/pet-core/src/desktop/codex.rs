use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const PAGE_SCAN: Duration = Duration::from_millis(1500);
const POLL: Duration = Duration::from_millis(75);
const FOLDER_SCAN: Duration = Duration::from_millis(375);
const STALE: Duration = Duration::from_secs(3600);
const BLOCK: usize = 64 * 1024;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Link {
    pub turn: String,
    pub session: String,
    pub transcript: PathBuf,
    pub composer_prediction: bool,
}

pub fn is_prediction_hook(value: &Value) -> bool {
    if [
        "thread_source",
        "turn_trigger",
        "threadSource",
        "turnTrigger",
    ]
    .iter()
    .any(|key| value[key].as_str() == Some("composer_predictions"))
    {
        return true;
    }
    // Desktop's thread/sample marks its source on the RPC. Current command hooks
    // omit that metadata, but send the prediction prompt on UserPromptSubmit.
    if value["hook_event_name"] != "UserPromptSubmit"
        || value["transcript_path"]
            .as_str()
            .is_some_and(|p| !p.is_empty())
    {
        return false;
    }
    let Some(prompt) = value["prompt"].as_str() else {
        return false;
    };
    if let Some((_, schema)) = prompt.rsplit_once("\n\nReturn only JSON matching this schema: ")
        && let Ok(schema) = serde_json::from_str::<Value>(schema.trim().trim_end_matches('.'))
        && schema["properties"].get("suggestion").is_some()
        && schema["required"] == serde_json::json!(["suggestion"])
    {
        return true;
    }
    // The service may supply a complete prompt with its own output instructions.
    // Only apply this fallback to transient hooks without a transcript.
    let lower = prompt.to_ascii_lowercase();
    lower.contains("\"suggestion\"")
        && (lower.contains("predict")
            || lower.contains("confidence_score")
            || lower.contains("p_iqv3_low"))
}

pub struct Update {
    pub text: String,
    pub finished: bool,
}

pub struct Codex {
    sessions: Option<PathBuf>,
    watcher: Option<Watcher>,
}

impl Default for Codex {
    fn default() -> Self {
        let sessions = env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("USERPROFILE").map(|profile| PathBuf::from(profile).join(".codex"))
            })
            .map(|home| home.join("sessions"));
        Self {
            sessions,
            watcher: None,
        }
    }
}

struct Watcher {
    requests: mpsc::SyncSender<Request>,
    updates: mpsc::Receiver<Update>,
}

struct Request {
    turn: String,
    path: Option<PathBuf>,
    session: Option<String>,
    completion: Option<String>,
}

impl Watcher {
    fn start(root: PathBuf) -> std::io::Result<Self> {
        let (requests, input) = mpsc::sync_channel::<Request>(128);
        let (output, updates) = mpsc::sync_channel(128);
        thread::Builder::new()
            .name("codex-transcripts".into())
            .spawn(move || Self::watch(root, input, output))?;
        Ok(Self { requests, updates })
    }

    fn watch(root: PathBuf, input: mpsc::Receiver<Request>, output: mpsc::SyncSender<Update>) {
        let mut trackers = HashMap::<String, Track>::new();
        loop {
            // Park indefinitely when idle. New hooks wake the reader even
            // if it was waiting for the next transcript check.
            let request = match trackers.values().map(|t| t.next_poll).min() {
                None => match input.recv() {
                    Ok(request) => Some(request),
                    Err(_) => break,
                },
                Some(deadline) => {
                    match input.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(request) => Some(request),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            };
            let now = Instant::now();
            for request in request.into_iter().chain(input.try_iter().take(127)) {
                let track = trackers
                    .entry(request.turn)
                    .or_insert_with(|| Track::new(now));
                if track.session.is_none() {
                    track.session = request.session;
                }
                if track.path.is_none() {
                    track.path = request.path;
                }
                if request.completion.is_some() {
                    track.completion = request.completion;
                }
                track.next_poll = now;
            }
            let mut batch = Vec::new();
            trackers.retain(|turn, track| {
                if now < track.next_poll {
                    return true;
                }
                // One chunk per turn per pass, then immediately continue
                // any backlog without holding up other turns or painting.
                let caught_up = track.poll(&root, turn, now, &mut batch);
                if caught_up && let Some(text) = track.completion.take() {
                    batch.push(Update {
                        text,
                        finished: true,
                    });
                    return false;
                }
                track.next_poll = if track.ended {
                    track.touched + STALE
                } else if track.path.is_none() {
                    track.next_page
                } else if caught_up {
                    now + POLL
                } else {
                    now
                };
                now.duration_since(track.touched) < STALE
            });
            for update in batch {
                if output.send(update).is_err() {
                    return;
                }
            }
        }
    }
}

impl Codex {
    pub fn track(&mut self, link: Link, completion: Option<String>) -> bool {
        if link.turn.is_empty() || link.turn.len() > 256 {
            return false;
        }
        let Some(root) = self.sessions.as_ref() else {
            return false;
        };
        let path = permitted(root, &link.transcript);
        let session = valid_uuid(&link.session).then_some(link.session);
        if path.is_none() && session.is_none() {
            return false;
        }
        if self.watcher.is_none() {
            self.watcher = Watcher::start(root.clone()).ok();
        }
        let Some(watcher) = &self.watcher else {
            return false;
        };
        // Never block the window thread. If unavailable, the caller can
        // still enqueue the hook's original completion directly.
        let request = Request {
            turn: link.turn,
            path,
            session,
            completion,
        };
        match watcher.requests.try_send(request) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => false,
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.watcher = None;
                false
            }
        }
    }

    pub fn read(&self) -> Vec<Update> {
        self.watcher
            .iter()
            .flat_map(|w| w.updates.try_iter())
            .take(128)
            .collect()
    }
}

struct Track {
    session: Option<String>,
    path: Option<PathBuf>,
    offset: u64,
    line: Vec<u8>,
    too_long: bool,
    owns_turn: bool,
    ended: bool,
    seen: HashSet<String>,
    touched: Instant,
    next_page: Instant,
    next_poll: Instant,
    completion: Option<String>,
}

impl Track {
    fn new(now: Instant) -> Self {
        Self {
            session: None,
            path: None,
            offset: 0,
            line: Vec::new(),
            too_long: false,
            owns_turn: false,
            ended: false,
            seen: HashSet::new(),
            touched: now,
            next_page: now,
            next_poll: now,
            completion: None,
        }
    }

    fn poll(&mut self, root: &Path, turn: &str, now: Instant, updates: &mut Vec<Update>) -> bool {
        if self.ended {
            return true;
        }
        let caught_up = self.read_page(turn, now, updates);
        if !caught_up || self.ended {
            return self.ended;
        }
        if let Some(session) = &self.session
            && (now >= self.next_page || self.completion.is_some())
        {
            let folder = self.path.as_ref().and_then(|path| path.parent());
            self.next_page = now
                + if folder.is_some() {
                    FOLDER_SCAN
                } else {
                    PAGE_SCAN
                };
            if let Some(page) = newest(root, folder, session)
                && self.path.as_ref() != Some(&page)
            {
                self.path = Some(page);
                self.offset = 0;
                self.line.clear();
                self.too_long = false;
                self.owns_turn = false;
                return self.read_page(turn, now, updates);
            }
        }
        true
    }

    fn read_page(&mut self, turn: &str, now: Instant, updates: &mut Vec<Update>) -> bool {
        let Some(path) = &self.path else {
            return true;
        };
        // The common idle case needs neither an open handle nor a read buffer.
        let Ok(metadata) = path.metadata() else {
            return true;
        };
        if metadata.len() == self.offset {
            return true;
        }
        let Ok(mut file) = File::open(path) else {
            return true;
        };
        if metadata.len() < self.offset {
            self.offset = 0;
            self.line.clear();
            self.too_long = false;
            self.owns_turn = false;
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return true;
        }
        let mut buffer = [0; BLOCK];
        for _ in 0..4 {
            let Ok(n) = file.read(&mut buffer) else {
                return true;
            };
            if n == 0 {
                return true;
            }
            self.offset += n as u64;
            self.touched = now;
            for chunk in buffer[..n].split_inclusive(|&byte| byte == b'\n') {
                let complete = chunk.last() == Some(&b'\n');
                self.too_long |= self.line.len() + chunk.len() > BLOCK;
                if !self.too_long {
                    self.line.extend_from_slice(chunk);
                }
                if complete {
                    if !self.too_long
                        && let Ok(record) = serde_json::from_slice::<Value>(&self.line)
                    {
                        self.record(turn, &record, updates);
                    }
                    self.line.clear();
                    self.too_long = false;
                    if self.ended {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn record(&mut self, turn: &str, record: &Value, updates: &mut Vec<Update>) {
        let payload = &record["payload"];
        match (record["type"].as_str(), payload["type"].as_str()) {
            (Some("event_msg"), Some("task_started" | "turn_started")) => {
                self.owns_turn = payload["turn_id"] == turn
            }
            (Some("event_msg"), Some("task_complete" | "turn_aborted")) => {
                self.ended |= payload["turn_id"] == turn
            }
            (Some("response_item"), Some("message"))
                if payload["role"] == "assistant" && payload["phase"] == "commentary" =>
            {
                let owner =
                    payload["internal_chat_message_metadata_passthrough"]["turn_id"].as_str();
                if !owner.map_or(self.owns_turn, |owner| owner == turn) {
                    return;
                }
                let Some(content) = payload["content"].as_array() else {
                    return;
                };
                let text = content
                    .iter()
                    .filter(|item| item["type"] == "output_text")
                    .filter_map(|item| item["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.trim().is_empty() && self.seen.insert(text.clone()) {
                    updates.push(Update {
                        text: text.chars().take(1600).collect(),
                        finished: false,
                    });
                }
            }
            _ => {}
        }
    }
}

fn permitted(root: &Path, path: &Path) -> Option<PathBuf> {
    if !path.is_absolute()
        || path.extension()?.to_str()? != "jsonl"
        || !path.file_name()?.to_str()?.starts_with("rollout-")
    {
        return None;
    }
    let directory = root.canonicalize().ok()?;
    let result = path.canonicalize().ok()?;
    result.starts_with(directory).then_some(result)
}

fn valid_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn matches_session(path: &Path, session: &str) -> bool {
    if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
        return false;
    }
    let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
        return false;
    };
    if !name.starts_with("rollout-") {
        return false;
    }
    let stem = name.rsplit_once('_').map_or(
        name,
        |(stem, tail)| if valid_uuid(tail) { stem } else { name },
    );
    stem.get(stem.len().saturating_sub(37)..)
        .is_some_and(|tail| tail.starts_with('-') && tail[1..].eq_ignore_ascii_case(session))
}

fn newest(root: &Path, folder: Option<&Path>, session: &str) -> Option<PathBuf> {
    let start = folder.unwrap_or(root);
    let mut pending = vec![start.to_path_buf()];
    let mut latest = None;
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && folder.is_none() {
                pending.push(entry.path());
            } else if kind.is_file()
                && matches_session(&entry.path(), session)
                && let Ok(modified) = entry.metadata().and_then(|info| info.modified())
            {
                let candidate = (modified, entry.path());
                if latest.as_ref().is_none_or(|old| candidate > *old) {
                    latest = Some(candidate);
                }
            }
        }
    }
    latest.and_then(|(_, path)| permitted(root, &path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn progress(text: &str) -> String {
        serde_json::json!({"type":"response_item","payload":{
            "type":"message","role":"assistant","phase":"commentary",
            "content":[{"type":"output_text","text":text}]
        }})
        .to_string()
    }

    #[test]
    fn backlog_delivers_only_this_turn_once_before_completion() {
        let root = env::temp_dir().join(format!("ba-codex-burst-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("rollout-test.jsonl");
        let mut file = File::create(&path).unwrap();
        writeln!(file, "{}", progress("other turn")).unwrap();
        file.write_all(&vec![b'x'; BLOCK * 12]).unwrap();
        writeln!(
            file,
            "\n{}",
            serde_json::json!({"type":"event_msg","payload":{
                "type":"task_started","turn_id":"current"
            }})
        )
        .unwrap();
        for text in ["one", "one", "two"] {
            writeln!(file, "{}", progress(text)).unwrap();
        }
        drop(file);
        let mut codex = Codex {
            sessions: Some(root.clone()),
            watcher: None,
        };
        let link = Link {
            turn: "current".into(),
            transcript: path,
            ..Default::default()
        };
        assert!(codex.track(link.clone(), None));
        assert!(codex.track(link, Some("done".into())));
        let updates = &codex.watcher.as_ref().unwrap().updates;
        for (text, finished) in [("one", false), ("two", false), ("done", true)] {
            let actual = updates.recv_timeout(Duration::from_secs(4)).unwrap();
            assert_eq!((actual.text.as_str(), actual.finished), (text, finished));
        }
        drop(codex);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn partial_line_survives_idle_polls_and_truncation_resets_cursor() {
        let path = env::temp_dir().join(format!("rollout-partial-{}.jsonl", std::process::id()));
        let now = Instant::now();
        let mut track = Track::new(now);
        track.path = Some(path.clone());
        track.owns_turn = true;
        let line = progress("partial");
        fs::write(&path, &line[..20]).unwrap();
        let mut updates = Vec::new();
        for _ in 0..2 {
            assert!(track.read_page("current", now, &mut updates));
            assert!(updates.is_empty());
        }
        writeln!(
            fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "{}",
            &line[20..]
        )
        .unwrap();
        assert!(track.read_page("current", now, &mut updates));
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].text, "partial");
        fs::write(&path, b"").unwrap();
        assert!(track.read_page("current", now, &mut updates));
        assert_eq!(track.offset, 0);
        assert!(!track.owns_turn);
        fs::remove_file(path).unwrap();
    }
}
