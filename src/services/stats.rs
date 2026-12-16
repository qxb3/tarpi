//! Counters behind `TARPI_ASYNC_STATS`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;


/// Counters behind `TARPI_ASYNC_STATS`: draw cost, generation
/// batching, stamp drops, job failures, lane waits. Printed on quit.
#[derive(Default)]
pub struct Stats {
    draws: AtomicU64,
    draw_ms_total: AtomicU64,
    draw_ms_max: AtomicU64,
    gen_chunks_in: AtomicU64,
    gen_batches_out: AtomicU64,
    stamp_drops: AtomicU64,
    job_failures: AtomicU64,
    lane_waits: AtomicU64,
    reporter_drops: AtomicU64,
    flush_pendings: AtomicU64,
}

impl Stats {
    pub fn new() -> Stats {
        Stats::default()
    }

    pub fn record_draw(&self, d: Duration) {
        self.draws.fetch_add(1, Ordering::Relaxed);
        let ms = d.as_millis() as u64;
        self.draw_ms_total.fetch_add(ms, Ordering::Relaxed);
        self.draw_ms_max.fetch_max(ms, Ordering::Relaxed);
    }

    pub fn inc_gen_chunk(&self) {
        self.gen_chunks_in.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_gen_batch(&self) {
        self.gen_batches_out.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_stamp_drop(&self) {
        self.stamp_drops.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_job_failures(&self, n: u64) {
        self.job_failures.fetch_add(n, Ordering::Relaxed);
    }

    pub fn inc_lane_wait(&self) {
        self.lane_waits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_reporter_drop(&self) {
        self.reporter_drops.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_flush_pending(&self) {
        self.flush_pendings.fetch_add(1, Ordering::Relaxed);
    }

    pub fn summary(&self) -> String {
        let draws = self.draws.load(Ordering::Relaxed);
        let avg = if draws > 0 {
            self.draw_ms_total.load(Ordering::Relaxed) as f64 / draws as f64
        } else {
            0.0
        };
        format!(
            "draws={} draw_ms_avg={:.2} draw_ms_max={} gen_chunks_in={} \
             gen_batches_out={} stamp_drops={} job_failures={} lane_waits={} reporter_drops={} flush_pendings={}",
            draws,
            avg,
            self.draw_ms_max.load(Ordering::Relaxed),
            self.gen_chunks_in.load(Ordering::Relaxed),
            self.gen_batches_out.load(Ordering::Relaxed),
            self.stamp_drops.load(Ordering::Relaxed),
            self.job_failures.load(Ordering::Relaxed),
            self.lane_waits.load(Ordering::Relaxed),
            self.reporter_drops.load(Ordering::Relaxed),
            self.flush_pendings.load(Ordering::Relaxed),
        )
    }

    pub fn print(&self) {
        eprintln!("[async-stats] {}", self.summary());
    }
}

