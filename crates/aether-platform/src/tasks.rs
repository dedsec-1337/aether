//! Background task system. Blocking work runs off the UI thread; progress is observable and
//! every task can be cancelled cooperatively.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub state: TaskState,
}

impl Progress {
    /// 0.0 to 1.0; 0 while the total is unknown.
    pub fn fraction(&self) -> f64 {
        if self.total == 0 {
            if self.state == TaskState::Done {
                1.0
            } else {
                0.0
            }
        } else {
            (self.done as f64 / self.total as f64).min(1.0)
        }
    }
}

/// Handed to the running task so it can report progress and notice cancellation.
pub struct TaskContext {
    tx: watch::Sender<Progress>,
    cancel: Arc<AtomicBool>,
}

impl TaskContext {
    pub fn set_total(&self, total: u64) {
        self.tx.send_modify(|p| p.total = total);
    }

    pub fn advance(&self, n: u64) {
        self.tx.send_modify(|p| p.done = p.done.saturating_add(n));
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Call between units of work; returns `Err(Cancelled)` once cancellation was requested.
    pub fn checkpoint(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

pub struct TaskHandle {
    pub id: TaskId,
    rx: watch::Receiver<Progress>,
    cancel: Arc<AtomicBool>,
    join: JoinHandle<Result<()>>,
}

impl TaskHandle {
    pub fn progress(&self) -> Progress {
        *self.rx.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<Progress> {
        self.rx.clone()
    }

    /// Ask the task to stop at its next checkpoint.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub async fn wait(self) -> Result<()> {
        self.join.await.map_err(|e| Error::Join(e.to_string()))?
    }
}

#[derive(Debug, Clone)]
pub struct TaskInfo {
    pub id: TaskId,
    pub name: String,
    pub progress: Progress,
}

#[derive(Default)]
pub struct TaskManager {
    next: AtomicU64,
    known: Mutex<Vec<(TaskId, String, watch::Receiver<Progress>)>>,
}

impl TaskManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `work` on the blocking pool. Must be called inside a tokio runtime.
    pub fn spawn<F>(&self, name: impl Into<String>, work: F) -> TaskHandle
    where
        F: FnOnce(&TaskContext) -> Result<()> + Send + 'static,
    {
        let id = TaskId(self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let (tx, rx) = watch::channel(Progress {
            done: 0,
            total: 0,
            state: TaskState::Running,
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = TaskContext {
            tx,
            cancel: Arc::clone(&cancel),
        };
        if let Ok(mut k) = self.known.lock() {
            k.push((id, name.into(), rx.clone()));
        }
        let join = tokio::task::spawn_blocking(move || {
            let result = work(&ctx);
            let state = match &result {
                Ok(()) => TaskState::Done,
                Err(Error::Cancelled) => TaskState::Cancelled,
                Err(_) => TaskState::Failed,
            };
            ctx.tx.send_modify(|p| p.state = state);
            result
        });
        TaskHandle { id, rx, cancel, join }
    }

    /// Every task started so far, with current progress.
    pub fn list(&self) -> Vec<TaskInfo> {
        self.known
            .lock()
            .map(|k| {
                k.iter()
                    .map(|(id, name, rx)| TaskInfo {
                        id: *id,
                        name: name.clone(),
                        progress: *rx.borrow(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Forget tasks that are no longer running.
    pub fn prune_finished(&self) {
        if let Ok(mut k) = self.known.lock() {
            k.retain(|(_, _, rx)| rx.borrow().state == TaskState::Running);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn reports_progress_and_completes() {
        let m = TaskManager::new();
        let h = m.spawn("count", |ctx| {
            ctx.set_total(3);
            for _ in 0..3 {
                ctx.advance(1);
            }
            Ok(())
        });
        let rx = h.subscribe();
        h.wait().await.unwrap();
        let p = *rx.borrow();
        assert_eq!((p.done, p.total, p.state), (3, 3, TaskState::Done));
        assert!((p.fraction() - 1.0).abs() < f64::EPSILON);
    }

    #[tokio::test]
    async fn cancellation_is_cooperative() {
        let m = TaskManager::new();
        let h = m.spawn("spin", |ctx| loop {
            ctx.checkpoint()?;
            std::thread::sleep(Duration::from_millis(2));
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        h.cancel();
        let rx = h.subscribe();
        assert!(matches!(h.wait().await, Err(Error::Cancelled)));
        assert_eq!(rx.borrow().state, TaskState::Cancelled);
    }

    #[tokio::test]
    async fn failure_is_reported_and_listed() {
        let m = TaskManager::new();
        let h = m.spawn("boom", |_| Err(Error::InvalidSpec("x".into())));
        let id = h.id;
        assert!(h.wait().await.is_err());
        let info = m.list();
        assert_eq!(info.len(), 1);
        assert_eq!((info[0].id, info[0].progress.state), (id, TaskState::Failed));
        m.prune_finished();
        assert!(m.list().is_empty());
    }
}
