//! High level graphics RSP, work in progress.
//!
//! Most of the emulator's time goes to running graphics microcode (F3DEX and friends) on the
//! interpreted RSP. This module is where a native version of that microcode will live. For now
//! it only reads: it parses the task the game hands to the RSP and walks its display list, so
//! the formats can be checked against real games before anything is replaced.

// Work in progress: the structures are complete before everything reads them.
#![allow(dead_code)]

pub mod dl;
pub mod task;

/// Reads a big-endian word of the N64 address space from RDRAM, as the games wrote it.
///
/// RDRAM keeps each 32-bit word in host byte order, so a native read gives the word value.
pub fn rdram_word(rdram: &[u8], address: u32) -> u32 {
    let at = (address & 0x00FF_FFFC) as usize;
    rdram
        .get(at..at + 4)
        .map_or(0, |b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
}

/// Diagnostic scan of every graphics task, enabled with `GOPHER64_HLE_SCAN=1` in a build with the
/// `hle-rsp` feature. It keeps totals per microcode and prints a report to stderr every 600 tasks.
#[cfg(feature = "hle-rsp")]
pub fn scan(device: &crate::device::Device) {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    type Totals = (task::Family, dl::Stats, u64, u64);
    static AGG: Mutex<(BTreeMap<String, Totals>, u64)> = Mutex::new((BTreeMap::new(), 0));
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("GOPHER64_HLE_SCAN").is_some()) {
        return;
    }
    let t = task::OsTask::from_dmem(&device.rsp.mem[..0x1000]);
    if t.ty != task::M_GFXTASK {
        return;
    }
    let ucode = t.ucode_name(&device.rdram.mem);
    let family = task::OsTask::family(&ucode);
    let mut one = dl::Stats::default();
    dl::walk(&device.rdram.mem, family, t.data_ptr, &mut one);
    let mut guard = AGG.lock().unwrap();
    let (map, total_tasks) = &mut *guard;
    let (_, stats, tasks, cut) = map
        .entry(ucode)
        .or_insert_with(|| (family, dl::Stats::default(), 0, 0));
    // Lists that ran away are only counted, so their garbage does not hide what clean ones show.
    if one.truncated {
        stats.truncated = true;
        *cut += 1;
    } else {
        for i in 0..256 {
            stats.counts[i] += one.counts[i];
            stats.unknown[i] += one.unknown[i];
        }
        stats.commands += one.commands;
    }
    *tasks += 1;
    *total_tasks += 1;
    if *total_tasks % 600 == 0 {
        for (name, (family, stats, tasks, cut)) in map.iter() {
            let unknown: Vec<(String, u64)> = (0..256)
                .filter(|i| stats.unknown[*i] > 0)
                .map(|i| (format!("{i:02X}"), stats.unknown[i]))
                .collect();
            let tri = |op: u8| stats.counts[op as usize];
            eprintln!(
                "[hle-scan] {:?} {:?} tasks={} runaway={} commands={} unknown={:?} vtx={} tri1={} tri2={}",
                name,
                family,
                tasks,
                cut,
                stats.commands,
                unknown,
                stats
                    .counts
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| dl::geo(*family, *i as u8) == Some(dl::Geo::Vtx))
                    .map(|(_, c)| c)
                    .sum::<u64>(),
                (0..=255u8)
                    .filter(|o| dl::geo(*family, *o) == Some(dl::Geo::Tri1))
                    .map(tri)
                    .sum::<u64>(),
                (0..=255u8)
                    .filter(|o| dl::geo(*family, *o) == Some(dl::Geo::Tri2))
                    .map(tri)
                    .sum::<u64>(),
            );
        }
    }
}
