// Appended to each diagnostic source copy. Never compiled into release builds.
#[allow(dead_code)]
mod benchphase {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::time::Instant;

    /// Each process starts cold. The Vulkan and viewer copies progress independently.
    pub const WARMUP: u64 = 20;
    static COMPLETED: AtomicU64 = AtomicU64::new(0);
    /// One slot per label in the probe's dump order. Event counts use totals only.
    static TOTALS: [AtomicU64; 15] = [const { AtomicU64::new(0) }; 15];
    /// Counts actual timed intervals, including any additional attempts after a retry.
    static SAMPLES: [AtomicU64; 15] = [const { AtomicU64::new(0) }; 15];

    /// Number of successful frames preceding the current iteration.
    pub fn completed() -> u64 {
        COMPLETED.load(Relaxed)
    }

    /// Called inside the loop, before the enclosing loop timer drops.
    pub fn advance() {
        COMPLETED.fetch_add(1, Relaxed);
    }

    /// Record an instantaneous event, such as the number of draws or bytes copied.
    pub fn add(slot: usize, value: u64) {
        if completed() >= WARMUP {
            TOTALS[slot].fetch_add(value, Relaxed);
        }
    }

    /// Eligibility belongs to the iteration that started the interval.
    pub struct Timer {
        /// Index of the measurement in the probe's label list.
        slot: usize,
        /// Warmup intervals never read the clock or contribute samples.
        start: Option<Instant>,
    }

    /// A timer for frame 20 stays excluded even after advance runs.
    pub fn timer(slot: usize) -> Timer {
        Timer {
            slot,
            start: (completed() >= WARMUP).then(Instant::now),
        }
    }

    impl Drop for Timer {
        fn drop(&mut self) {
            if let Some(start) = self.start {
                TOTALS[self.slot].fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
                SAMPLES[self.slot].fetch_add(1, Relaxed);
            }
        }
    }

    /// Report raw sums and denominators separately so the reader can reject retries.
    pub fn dump(names: &str) {
        eprintln!("stats frames {}", completed().saturating_sub(WARMUP));
        for (slot, name) in names.split_whitespace().enumerate() {
            eprintln!("stats {name} {}", TOTALS[slot].load(Relaxed));
            let count = SAMPLES[slot].load(Relaxed);
            if count != 0 {
                eprintln!("stats {name}_samples {count}");
            }
        }
    }

    /// Match the viewer's order. Recording ends before advance and the loop ends after it.
    #[test]
    fn warmup_excludes_the_same_iterations_for_both_timers() {
        for frame in 1..=1020 {
            let whole_loop = timer(0);
            drop(timer(1));
            advance();
            drop(whole_loop);
            let expected = match frame {
                20 => 0,
                21 => 1,
                1020 => 1000,
                _ => continue,
            };
            assert_eq!(SAMPLES[0].load(Relaxed), expected);
            assert_eq!(SAMPLES[1].load(Relaxed), expected);
        }
    }
}
