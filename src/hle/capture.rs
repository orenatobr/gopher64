//! Records the RDP command words the emulated RSP sends during a graphics task, so the high
//! level code can be compared with them.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static WORDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Starts (or stops) recording. Recording is off until the shadow check turns it on.
pub fn set_active(on: bool) {
    ACTIVE.store(on, Ordering::Relaxed);
}

/// Called with every batch of command words the RDP fetches. Costs one atomic load when off.
pub fn record(words: &[u32]) {
    if ACTIVE.load(Ordering::Relaxed) {
        WORDS.lock().unwrap().extend_from_slice(words);
    }
}

/// Returns what was recorded since the last call and clears the buffer.
pub fn take() -> Vec<u32> {
    std::mem::take(&mut *WORDS.lock().unwrap())
}

/// Length in doublewords of the RDP command with this 6-bit opcode (see `softrdp::cmd`).
pub fn command_len(op: u8) -> usize {
    match op {
        0x08..=0x0F => [4, 6, 12, 14, 12, 14, 20, 22][(op - 0x08) as usize],
        0x24 | 0x25 => 2,
        _ => 1,
    }
}

/// One RDP command: its 6-bit opcode and all its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub op: u8,
    pub words: Vec<u32>,
}

/// Splits a word stream into commands. A command cut off at the end is dropped.
pub fn parse(words: &[u32]) -> Vec<Command> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 1 < words.len() {
        let op = ((words[at] >> 24) & 0x3F) as u8;
        let len = command_len(op) * 2;
        if at + len > words.len() {
            break;
        }
        out.push(Command {
            op,
            words: words[at..at + len].to_vec(),
        });
        at += len;
    }
    out
}

/// True for the triangle commands (opcodes 0x08 to 0x0F).
pub fn is_triangle(op: u8) -> bool {
    (0x08..=0x0F).contains(&op)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_stream_into_commands_of_the_right_length() {
        // A sync (1 doubleword), a flat triangle (4), a texture rectangle (2), a sync.
        let mut w = vec![0xE700_0000, 0];
        w.extend([0xC800_0000, 0, 0, 0, 0, 0, 0, 0]);
        w.extend([0xE400_0000, 0, 0, 0]);
        w.extend([0xE900_0000, 0]);
        let c = parse(&w);
        let ops: Vec<u8> = c.iter().map(|c| c.op).collect();
        assert_eq!(ops, vec![0x27, 0x08, 0x24, 0x29]);
        assert!(is_triangle(c[1].op) && !is_triangle(c[0].op));
    }

    #[test]
    fn a_cut_off_command_is_dropped() {
        let c = parse(&[0xE400_0000, 0]); // needs four words
        assert!(c.is_empty());
    }
}
