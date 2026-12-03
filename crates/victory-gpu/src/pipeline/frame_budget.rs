//! Admit speculative pipeline work according to the most recent game frame.
//! Driver calls already in progress run to completion.
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

static TARGET: LazyLock<Option<Duration>> = LazyLock::new(|| {
    let us = std::env::var("VICTORY_PSO_FRAME_BUDGET_US").ok()?.parse::<u64>().ok()?;
    (1_000..=1_000_000).contains(&us).then(|| Duration::from_micros(us))
});

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum Mode {
    Loading,
    Headroom,
    Pressure,
}

#[derive(Debug)]
struct History {
    mode: Mode,
    light_frames: u8,
    fast_frames: u8,
}

impl History {
    const fn new() -> Self {
        Self { mode: Mode::Loading, light_frames: 0, fast_frames: 0 }
    }

    fn frame(&mut self, draws: u32, elapsed: Duration, target: Duration) {
        // Op-lite uses 500 draws for the first world frame. Require several
        // consecutive light frames before treating a transition as loading.
        if draws < 500 {
            self.light_frames = self.light_frames.saturating_add(1);
            self.fast_frames = 0;
            if self.light_frames >= 12 {
                self.mode = Mode::Loading;
            }
            return;
        }
        self.light_frames = 0;
        if elapsed >= target {
            self.mode = Mode::Pressure;
            self.fast_frames = 0;
        } else if self.mode != Mode::Pressure {
            self.mode = Mode::Headroom;
        } else {
            if elapsed < target * 9 / 10 {
                self.fast_frames = self.fast_frames.saturating_add(1);
            } else {
                self.fast_frames = 0;
            }
            if self.fast_frames >= 8 {
                self.mode = Mode::Headroom;
            }
        }
    }
}

static MODE: AtomicU8 = AtomicU8::new(Mode::Loading as u8);

/// When admission changes, wake workers waiting on an early-only queue.
pub(super) fn observe(draws: u32) -> bool {
    let Some(target) = *TARGET else { return false };
    static HISTORY: Mutex<(History, Option<Instant>)> = Mutex::new((History::new(), None));
    let mut state = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let Some(previous) = state.1.replace(now) else { return false };
    let elapsed = now.duration_since(previous);
    let old = state.0.mode;
    state.0.frame(draws, elapsed, target);
    let mode = state.0.mode;
    if mode == old { return false; }
    MODE.store(mode as u8, Ordering::Relaxed);
    tracing::info!(?mode, draws, elapsed_us = elapsed.as_micros() as u64, target_us = target.as_micros() as u64,
        "PSO speculative admission changed");
    true
}

fn early_workers(mode: u8, general_workers: usize) -> usize {
    // Keep one ordinary worker available for newly demanded non-screen PSOs.
    let available = general_workers.saturating_sub(1).max(1);
    if mode == Mode::Pressure as u8 {
        1
    } else if mode == Mode::Headroom as u8 {
        available.div_ceil(2)
    } else {
        available
    }
}

pub(super) fn demand_lane(rank: usize) -> bool {
    TARGET.is_some() && rank == 0
}

/// Reserve rank zero for draw-time requests on pools of two or more. Its CPU
/// placement and priority remain suitable for requests even if another worker
/// could not be created. A pool with one worker must handle both classes.
pub(super) fn admission(worker: usize, general_workers: usize) -> (bool, bool) {
    if TARGET.is_none() {
        return (true, false);
    }
    if general_workers <= 1 {
        return (true, false);
    }
    let count = early_workers(MODE.load(Ordering::Relaxed), general_workers);
    ((1..=count).contains(&worker), worker == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavy_frames_throttle_and_recovery_has_hysteresis() {
        let ms = Duration::from_millis;
        let mut state = History::new();
        state.frame(6000, ms(50), ms(33));
        assert_eq!(state.mode, Mode::Pressure);
        for _ in 0..7 { state.frame(6000, ms(25), ms(33)); }
        assert_eq!(state.mode, Mode::Pressure);
        state.frame(6000, ms(32), ms(33));
        for _ in 0..8 { state.frame(6000, ms(24), ms(33)); }
        assert_eq!(state.mode, Mode::Headroom);
        for _ in 0..11 { state.frame(10, ms(33), ms(33)); }
        assert_eq!(state.mode, Mode::Headroom);
        state.frame(10, ms(33), ms(33));
        assert_eq!(state.mode, Mode::Loading);
    }

    #[test]
    fn admission_keeps_background_progress_and_a_demand_lane() {
        for workers in 1..=64 {
            for mode in [Mode::Loading, Mode::Headroom, Mode::Pressure] {
                let early = early_workers(mode as u8, workers);
                assert!(early >= 1 && early <= workers);
                assert!(workers == 1 || early < workers);
            }
        }
        assert_eq!(early_workers(Mode::Pressure as u8, 16), 1);
        assert_eq!(early_workers(Mode::Headroom as u8, 16), 8);
        assert_eq!(early_workers(Mode::Loading as u8, 16), 15);
    }
}
