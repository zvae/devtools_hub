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

/// 文本是否已提交给标签与网页当前地址相互独立，登录跳转不改变已带入版本。
pub(crate) struct TabNavigation {
    applied_text_revision: Option<u64>,
    issued: Request,
    loading: Option<Request>,
    pub ready: bool,
}
impl TabNavigation {
    pub fn new(request: Request, accepts_text: bool) -> Self {
        Self {
            applied_text_revision: if accepts_text {
                request.text_revision
            } else {
                None
            },
            issued: request,
            loading: None,
            ready: false,
        }
    }
    pub fn needs_text(&self, revision: Option<u64>, accepts_text: bool) -> bool {
        accepts_text && revision.is_some() && self.applied_text_revision != revision
    }
    pub fn issued(&mut self, request: Request) {
        self.issued = request;
    }
    pub fn applied(&mut self, revision: Option<u64>) {
        self.applied_text_revision = revision;
    }
    pub fn started(&mut self) -> Request {
        self.ready = false;
        self.loading = Some(self.issued);
        self.issued
    }
    pub fn finished(&mut self) -> Option<Request> {
        self.ready = true;
        self.loading.take()
    }
}

#[derive(Default)]
pub(crate) struct Session {
    pub generation: u64,
    pub pending: Option<PendingText>,
    /// 成功填词后仍保留当前选区，切换引擎时继续带入；不落盘。
    pub source: Option<PendingText>,
    pub visible: bool,
    hidden_since: Option<Instant>,
    next_text: u64,
    next_request: u64,
    requests: HashMap<String, Request>,
    applied: HashMap<String, u64>,
}

impl Session {
    pub fn set_text(&mut self, text: Option<String>) {
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            self.next_text += 1;
            self.pending = Some(PendingText {
                revision: self.next_text,
                text,
            });
            self.source = self.pending.clone();
        }
    }
    pub fn request(&mut self, engine: &str) -> Request {
        self.next_request += 1;
        let request = Request {
            id: self.next_request,
            text_revision: self.source.as_ref().map(|text| text.revision),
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
                .source
                .as_ref()
                .is_some_and(|text| Some(text.revision) == request.text_revision)
        {
            self.applied
                .insert(engine.into(), request.text_revision.unwrap());
            self.pending = None;
        }
    }
    pub fn sync_pending(&mut self, engine: &str) {
        self.pending = self
            .source
            .as_ref()
            .filter(|text| self.applied.get(engine) != Some(&text.revision))
            .cloned();
    }
    pub fn dismiss_text(&mut self) {
        self.pending = None;
        self.source = None;
    }
    pub fn forget_tab(&mut self, engine: &str) {
        self.requests.remove(engine);
        self.reset_applied(engine);
    }
    pub fn reset_applied(&mut self, engine: &str) {
        self.applied.remove(engine);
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
        self.applied.clear();
        self.pending = None;
        self.source = None;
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
    fn text_revisions_preserve_login_and_reapply_identical_new_selections() {
        let old = Request {
            id: 1,
            text_revision: Some(1),
        };
        let mut navigation = TabNavigation::new(old, true);
        navigation.issued(Request { id: 2, ..old }); // OAuth，不改变带入版本
        assert!(!navigation.needs_text(Some(1), true));
        assert!(navigation.needs_text(Some(2), true)); // 相同文本的新选区也必须重新带入
        assert!(!navigation.needs_text(Some(2), false)); // 国内 SPA 不因选词反复加载
        navigation.applied(Some(2));
        assert!(!navigation.needs_text(Some(2), true));
    }
    #[test]
    fn redirect_completion_keeps_the_request_captured_at_load_start() {
        let first = Request {
            id: 1,
            text_revision: Some(1),
        };
        let second = Request {
            id: 2,
            text_revision: Some(2),
        };
        let mut navigation = TabNavigation::new(first, true);
        navigation.started();
        navigation.issued(second);
        // Finished 不再对重定向后的 URL 做相等比较，也不盗用后发请求。
        assert_eq!(navigation.finished(), Some(first));
        navigation.started();
        assert_eq!(navigation.finished(), Some(second));
        assert_eq!(navigation.finished(), None);
    }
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
