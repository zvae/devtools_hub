use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingText {
    pub revision: u64,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub text_revision: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Session {
    pub generation: u64,
    pub pending: Option<PendingText>,
    pub visible: bool,
    hidden_since: Option<Instant>,
    next_text: u64,
    next_request: u64,
    requests: HashMap<String, Request>,
}

impl Session {
    pub fn set_text(&mut self, text: Option<String>) {
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            self.next_text += 1;
            self.pending = Some(PendingText {
                revision: self.next_text,
                text,
            });
        }
    }
    pub fn request(&mut self, engine: &str) -> Request {
        self.next_request += 1;
        let request = Request {
            id: self.next_request,
            text_revision: self.pending.as_ref().map(|text| text.revision),
        };
        self.requests.insert(engine.into(), request);
        request
    }
    pub fn accepts(&self, generation: u64, engine: &str, request: Request) -> bool {
        self.generation == generation && self.requests.get(engine) == Some(&request)
    }
    pub fn filled(&mut self, generation: u64, engine: &str, request: Request, filled: bool) {
        if filled
            && self.accepts(generation, engine, request)
            && self
                .pending
                .as_ref()
                .is_some_and(|text| Some(text.revision) == request.text_revision)
        {
            self.pending = None;
        }
    }
    pub fn forget_tab(&mut self, engine: &str) {
        self.requests.remove(engine);
    }
    pub fn shown(&mut self) {
        self.visible = true;
        self.hidden_since = None;
    }
    pub fn hidden(&mut self, now: Instant) {
        self.visible = false;
        self.hidden_since = Some(now);
    }
    pub fn idle_remaining(&self, now: Instant, timeout: Duration) -> Option<Duration> {
        self.hidden_since
            .map(|since| timeout.saturating_sub(now.saturating_duration_since(since)))
    }
    pub fn recycled(&mut self) {
        self.generation += 1;
        self.requests.clear();
        self.pending = None;
        self.hidden_since = None;
        self.visible = false;
    }
}

/// 规范路径派生稳定且符合 UUID variant/version 位约束的 16 字节标识。
pub fn data_store_identifier(dir: &Path) -> anyhow::Result<[u8; 16]> {
    let path = std::fs::canonicalize(dir)?;
    let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
    let mut id: [u8; 16] = digest[..16].try_into().unwrap();
    id[6] = (id[6] & 0x0f) | 0x50;
    id[8] = (id[8] & 0x3f) | 0x80;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_callbacks_cannot_clear_new_selection_or_recycled_tabs() {
        let mut session = Session::default();
        session.set_text(Some("old".into()));
        let old = session.request("bing");
        session.set_text(Some("new".into()));
        let current = session.request("google");
        session.filled(0, "bing", old, true);
        assert_eq!(session.pending.as_ref().unwrap().text, "new");
        session.filled(0, "google", current, false);
        assert!(session.pending.is_some(), "导航成功或填词失败都要保留原文");
        session.filled(0, "google", current, true);
        assert!(session.pending.is_none());
        session.recycled();
        session.set_text(Some("reopened".into()));
        session.filled(0, "google", current, true);
        assert!(session.pending.is_some());
    }
    #[test]
    fn reopening_cancels_idle_recycling() {
        let now = Instant::now();
        let mut session = Session::default();
        session.hidden(now);
        assert_eq!(
            session.idle_remaining(now + Duration::from_secs(20), Duration::from_secs(10)),
            Some(Duration::ZERO)
        );
        session.shown();
        assert_eq!(session.idle_remaining(now, Duration::ZERO), None);
        session.hidden(now);
        session.recycled();
        assert_eq!(session.idle_remaining(now, Duration::ZERO), None);
    }
    #[test]
    fn storage_is_stable_per_canonical_data_directory() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let id = data_store_identifier(first.path()).unwrap();
        assert_eq!(id, data_store_identifier(&first.path().join(".")).unwrap());
        assert_ne!(id, data_store_identifier(second.path()).unwrap());
    }
}
