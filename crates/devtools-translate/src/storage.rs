//! 宿主持有协调器，模块关闭、重新开启都不能绕过进行中的清理。
use crate::{HostServices, TranslateEvent};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageClearKind {
    Cache,
    All,
}
impl StorageClearKind {
    pub fn success_message(self) -> &'static str {
        match self {
            Self::Cache => "缓存已清除，登录态已保留",
            Self::All => "全部翻译网页数据已重置",
        }
    }
}

struct Task {
    id: u64,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub struct StorageCoordinator {
    next: AtomicU64,
    task: Mutex<Option<Task>>,
    result: Mutex<Option<String>>,
}

impl StorageCoordinator {
    pub fn is_busy(&self) -> bool {
        self.task.lock().unwrap().is_some()
    }
    pub fn message(&self) -> Option<String> {
        self.result.lock().unwrap().clone()
    }
    pub(crate) fn begin(&self) -> anyhow::Result<(u64, Arc<AtomicBool>)> {
        let mut task = self.task.lock().unwrap();
        anyhow::ensure!(task.is_none(), "网页数据正在清理，请稍后再试");
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        *task = Some(Task {
            id,
            cancel: cancel.clone(),
            worker: None,
        });
        *self.result.lock().unwrap() = None;
        Ok((id, cancel))
    }
    #[cfg(any(windows, test))]
    pub(crate) fn complete(&self, id: u64) {
        let mut task = self.task.lock().unwrap();
        if task.as_ref().is_some_and(|task| task.id == id) {
            *task = None;
        }
    }
    pub(crate) fn finish(
        self: &Arc<Self>,
        id: u64,
        module_generation: u64,
        kind: StorageClearKind,
        host: &Arc<dyn HostServices>,
        error: Option<String>,
    ) {
        let mut task = self.task.lock().unwrap();
        if !task.as_ref().is_some_and(|task| task.id == id) {
            return;
        }
        *self.result.lock().unwrap() = Some(
            error
                .clone()
                .unwrap_or_else(|| kind.success_message().into()),
        );
        *task = None;
        drop(task);
        host.post_event(TranslateEvent::StorageCleared {
            module_generation,
            task_id: id,
            kind,
            error,
        });
    }
    #[cfg(windows)]
    pub(crate) fn reset_windows(
        self: &Arc<Self>,
        path: std::path::PathBuf,
        generation: u64,
        host: Arc<dyn HostServices>,
    ) -> anyhow::Result<u64> {
        let (id, cancel) = self.begin()?;
        let this = self.clone();
        // 持锁登记线程，防止任务已完成后重新写回过期句柄。
        let mut task = self.task.lock().unwrap();
        let worker = std::thread::spawn(move || {
            let mut result = Ok(());
            for attempt in 0..40 {
                if cancel.load(Ordering::Acquire) {
                    result = Err("网页数据重置已取消".into());
                    break;
                }
                match std::fs::remove_dir_all(&path) {
                    Ok(()) => {
                        result = Ok(());
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        result = Ok(());
                        break;
                    }
                    Err(error) => {
                        result = Err(format!("网页数据仍被占用：{error}"));
                    }
                }
                std::thread::sleep(Duration::from_millis(100 + attempt * 10));
            }
            this.finish(id, generation, StorageClearKind::All, &host, result.err());
        });
        task.as_mut().unwrap().worker = Some(worker);
        Ok(id)
    }
    /// 退出时停止目录删除重试并有界等待；WK 异步任务由系统负责结束。
    pub fn shutdown(&self, deadline: Instant) {
        if let Some(task) = self.task.lock().unwrap().as_ref() {
            task.cancel.store(true, Ordering::Release);
        }
        loop {
            let finished = self
                .task
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|task| task.worker.as_ref())
                .is_none_or(|worker| worker.is_finished());
            if finished || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn in_flight_reset_survives_module_replacement_and_ignores_old_completion() {
        let host_owned = Arc::new(StorageCoordinator::default());
        let old_module = host_owned.clone();
        let (first, _) = old_module.begin().unwrap();
        drop(old_module);
        let new_module = host_owned.clone();
        assert!(new_module.is_busy());
        assert!(new_module.begin().is_err());
        new_module.complete(first);
        let (second, _) = new_module.begin().unwrap();
        new_module.complete(first);
        assert!(new_module.is_busy());
        new_module.complete(second);
        assert!(!new_module.is_busy());
    }
}
