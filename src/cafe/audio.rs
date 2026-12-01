//! Audio output for Cafe OS.
//!
//! The core hands over 16-bit stereo blocks at the game's sample rate (usually 32 kHz).
//! This first version only counts them; the AX voice output replaces `push` later.

// 32-bit counter: the Espresso has no 64-bit atomics. It wraps after ~37 hours at 32 kHz.
use std::sync::atomic::{AtomicU32, Ordering};

static SAMPLES: AtomicU32 = AtomicU32::new(0);

/// Queues `samples` (interleaved L/R) for playback at `frequency` Hz.
pub fn push(samples: &[i16], _frequency: u64) {
    SAMPLES.fetch_add(samples.len() as u32 / 2, Ordering::Relaxed);
}

/// Stereo frames received since start, for diagnostics.
pub fn frames_received() -> u32 {
    SAMPLES.load(Ordering::Relaxed)
}
