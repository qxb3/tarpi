//! Worker lanes: permit budgets gating blocking sections.

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::stats::Stats;

/// A worker lane: a permit budget gating entry into a blocking
/// section. Save permits are reserved for writers/serialization.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    Save,
    Prompt,
    Scan,
    Parse,
    External,
    Tool,
    Build,
}

#[derive(Clone)]
pub struct Lanes {
    save: Arc<Semaphore>,
    prompt: Arc<Semaphore>,
    scan: Arc<Semaphore>,
    parse: Arc<Semaphore>,
    external: Arc<Semaphore>,
    tool: Arc<Semaphore>,
    build: Arc<Semaphore>,
}

impl Lanes {
    pub fn new() -> Lanes {
        Lanes {
            save: Arc::new(Semaphore::new(2)),
            prompt: Arc::new(Semaphore::new(2)),
            scan: Arc::new(Semaphore::new(1)),
            parse: Arc::new(Semaphore::new(2)),
            external: Arc::new(Semaphore::new(1)),
            tool: Arc::new(Semaphore::new(1)),
            build: Arc::new(Semaphore::new(1)),
        }
    }

    fn sem(&self, lane: Lane) -> &Arc<Semaphore> {
        match lane {
            Lane::Save => &self.save,
            Lane::Prompt => &self.prompt,
            Lane::Scan => &self.scan,
            Lane::Parse => &self.parse,
            Lane::External => &self.external,
            Lane::Tool => &self.tool,
            Lane::Build => &self.build,
        }
    }

    #[cfg(test)]
    pub fn permits(&self, lane: Lane) -> usize {
        self.sem(lane).available_permits()
    }

    pub async fn acquire(&self, lane: Lane, stats: &Stats) -> OwnedSemaphorePermit {
        let sem = self.sem(lane).clone();
        if sem.available_permits() == 0 {
            stats.inc_lane_wait();
        }
        sem.acquire_owned().await.expect("lane semaphore closed")
    }
}

impl Default for Lanes {
    fn default() -> Self {
        Lanes::new()
    }
}
