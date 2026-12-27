use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use tokio::sync::Notify;

/// 已写盘字节的原子累计，供录制线程之外（如 Web 接口）读取实时速率。
#[derive(Debug, Clone, Default)]
pub struct ByteCounter(Arc<CounterInner>);

#[derive(Debug, Default)]
struct CounterInner {
    total: AtomicU64,
    watchers: AtomicUsize,
    grown: Notify,
}

impl ByteCounter {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn add(&self, bytes: u64) {
        self.0.total.fetch_add(bytes, Ordering::SeqCst);
        if self.0.watchers.load(Ordering::SeqCst) > 0 {
            self.0.grown.notify_waiters();
        }
    }

    pub fn total(&self) -> u64 {
        self.0.total.load(Ordering::Relaxed)
    }

    pub fn watch(&self) -> ByteWatch {
        self.0.watchers.fetch_add(1, Ordering::SeqCst);
        ByteWatch(self.0.clone())
    }
}

/// [`ByteCounter::watch`] 的句柄，drop 时退订。
#[derive(Debug)]
pub struct ByteWatch(Arc<CounterInner>);

impl ByteWatch {
    /// 等到累计字节数超过 `seen`，返回新的累计值；已经超过就立即返回。
    pub async fn grown_since(&self, seen: u64) -> u64 {
        loop {
            let notified = self.0.grown.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let total = self.0.total.load(Ordering::SeqCst);
            if total > seen {
                return total;
            }
            notified.await;
        }
    }

    pub fn total(&self) -> u64 {
        self.0.total.load(Ordering::Relaxed)
    }
}

impl Drop for ByteWatch {
    fn drop(&mut self) {
        self.0.watchers.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::ByteCounter;

    #[tokio::test]
    async fn watches_growth() {
        let counter = ByteCounter::new();
        let watch = counter.watch();
        assert_eq!(counter.total(), 0);
        counter.add(10);
        assert_eq!(watch.grown_since(0).await, 10);
    }
}
