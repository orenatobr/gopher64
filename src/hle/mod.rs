//! High level graphics RSP, work in progress.
//!
//! Most of the emulator's time goes to running graphics microcode (F3DEX and friends) on the
//! interpreted RSP. This module is where a native version of that microcode will live. For now
//! it only reads: it parses the task the game hands to the RSP and walks its display list, so
//! the formats can be checked against real games before anything is replaced.

// Work in progress: the structures are complete before everything reads them.
#![allow(dead_code)]

pub mod capture;
pub mod dl;
pub mod gfx;
// The runner feeds the software RDP and the RSP interface, which exist for the feature only.
#[cfg(feature = "hle-rsp")]
pub mod run;
pub mod setup;
pub mod shadow;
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

/// A triangle command as the real RSP sent it.
#[cfg(feature = "hle-rsp")]
struct RealTri {
    y: (i32, i32, i32),
    edges: [u32; 8],
    /// The 6-bit opcode, which says which blocks follow the edges.
    op: u8,
    shade: Option<[u32; 16]>,
    /// Every word of the command, for the blocks after the shade block.
    words: Vec<u32>,
}

/// What the shadow check keeps between tasks.
///
/// The RDP can still be reading the list of one task when the next one starts, so the two streams
/// are compared as running sequences and consumed together, not task by task.
#[cfg(feature = "hle-rsp")]
#[derive(Default)]
struct Shadow {
    /// Opcodes the high level code predicts, not yet matched against the real stream.
    expected: std::collections::VecDeque<u8>,
    /// The words of each of those commands (empty when the prediction does not build them).
    expected_words: std::collections::VecDeque<Vec<u32>>,
    /// Opcodes the emulated RSP really sent, not yet matched.
    real: std::collections::VecDeque<u8>,
    real_cmd_words: std::collections::VecDeque<Vec<u32>>,
    /// Matched non-triangle commands whose words are equal, and those that differ.
    words_ok: u64,
    words_bad: u64,
    matched: u64,
    mismatches: u64,
    tasks: u64,
    shown: u32,
    /// What the high level code did with each triangle command, not yet matched.
    tri_expected: std::collections::VecDeque<gfx::Tri>,
    /// The Y coordinates (yh, ym, yl) of the triangles the real RSP sent, not yet matched.
    tri_real: std::collections::VecDeque<RealTri>,
    /// Matched triangles whose RDP opcode agrees, and those that do not.
    op_ok: u64,
    op_bad: u64,
    /// Matched shaded triangles whose colour planes agree, and those that do not.
    shade_ok: u64,
    shade_bad: u64,
    /// Matched textured triangles whose texture planes agree, and those that do not.
    tex_ok: u64,
    tex_bad: u64,
    /// Matched triangles with depth whose depth planes agree, and those that do not.
    z_ok: u64,
    z_bad: u64,
    /// Matched triangles whose edge coefficients also agree, and those that do not.
    edges_ok: u64,
    edges_bad: u64,
    tri_matched: u64,
    tri_missed: u64,
    tri_extra: u64,
    tri_clipped: u64,
}

#[cfg(feature = "hle-rsp")]
static SHADOW: std::sync::Mutex<Option<Shadow>> = std::sync::Mutex::new(None);

/// Whether the edge words of a predicted triangle agree with the real ones: the same side for the
/// long edge, X within half a pixel, and slopes within 5 percent (or a small absolute step).
#[cfg(feature = "hle-rsp")]
fn edges_close(expected: &[u32; 8], real: &[u32; 8]) -> bool {
    let x_ok = |a: u32, b: u32| (i64::from(a as i32) - i64::from(b as i32)).abs() <= 0x8000;
    let slope_ok = |a: u32, b: u32| {
        let (a, b) = (i64::from(a as i32), i64::from(b as i32));
        (a - b).abs() <= (b.abs() / 20).max(0x800)
    };
    // An edge of zero height is never walked, so its numbers carry no information.
    let yh = real[1] & 0x3FFF;
    let ym = (real[1] >> 16) & 0x3FFF;
    let yl = real[0] & 0x3FFF;
    let middle_used = ym != yh;
    let lower_used = ym != yl;
    (expected[0] ^ real[0]) & 0x80_0000 == 0
        && x_ok(expected[4], real[4])
        && slope_ok(expected[5], real[5])
        && (!lower_used || (x_ok(expected[2], real[2]) && slope_ok(expected[3], real[3])))
        && (!middle_used || (x_ok(expected[6], real[6]) && slope_ok(expected[7], real[7])))
}

/// Whether two shade blocks agree: each channel's base within 6 levels of 255 and its slopes
/// within 10 percent (or a small absolute step). The planes are anchored at XH, so the predicted
/// base is moved to the real XH first (`xh_delta`, in s15.16), which separates a plane that is wrong
/// from an edge that is a little off.
#[cfg(feature = "hle-rsp")]
fn shade_close(expected: &[u32; 16], real: &[u32; 16], xh_delta: i64) -> bool {
    // Channel k of a quantity: integer half in `int_at`, fraction half in `frac_at`.
    let value = |w: &[u32; 16], int_at: usize, frac_at: usize, channel: usize| -> i64 {
        let (int_word, frac_word) = (w[int_at + channel / 2], w[frac_at + channel / 2]);
        let (int, frac) = if channel.is_multiple_of(2) {
            (int_word >> 16, frac_word >> 16)
        } else {
            (int_word & 0xFFFF, frac_word & 0xFFFF)
        };
        i64::from(((int << 16) | frac) as i32)
    };
    (0..4).all(|c| {
        let moved = value(expected, 0, 4, c) + ((value(expected, 2, 6, c) * xh_delta) >> 16);
        let base_ok = (moved - value(real, 0, 4, c)).abs() <= 6 << 16;
        let slope_ok = |int_at: usize, frac_at: usize| {
            let (a, b) = (
                value(expected, int_at, frac_at, c),
                value(real, int_at, frac_at, c),
            );
            (a - b).abs() <= (b.abs() / 10).max(0x1800)
        };
        base_ok && slope_ok(2, 6) && slope_ok(10, 14)
    })
}

/// Whether two texture blocks agree: S and T within 3 percent of their size or half a texel, W
/// within 3 percent, slopes within 8 percent (or a small step). Like the shade check it moves the
/// predicted base to the real top edge first.
#[cfg(feature = "hle-rsp")]
fn texture_close(expected: &[u32; 16], real: &[u32; 16], xh_delta: i64) -> bool {
    // Channel 0 is S, 1 is T (in the first slots), 2 is W (the third channel).
    let value = |w: &[u32; 16], int_at: usize, frac_at: usize, channel: usize| -> i64 {
        let (int_word, frac_word) = (w[int_at + channel / 2], w[frac_at + channel / 2]);
        let (int, frac) = if channel.is_multiple_of(2) {
            (int_word >> 16, frac_word >> 16)
        } else {
            (int_word & 0xFFFF, frac_word & 0xFFFF)
        };
        i64::from(((int << 16) | frac) as i32)
    };
    // Half a texel in S/T units, with W near 0.5: 2^21 * 0.5 * 0.5.
    const HALF_TEXEL: i64 = 1 << 19;
    (0..3).all(|c| {
        let moved = value(expected, 0, 4, c) + ((value(expected, 2, 6, c) * xh_delta) >> 16);
        let real_base = value(real, 0, 4, c);
        let floor = if c == 2 { 1 << 22 } else { HALF_TEXEL };
        let base_ok = (moved - real_base).abs() <= (real_base.abs() / 33).max(floor);
        let slope_ok = |int_at: usize, frac_at: usize| {
            let (a, b) = (
                value(expected, int_at, frac_at, c),
                value(real, int_at, frac_at, c),
            );
            (a - b).abs() <= (b.abs() / 12).max(floor / 8)
        };
        base_ok && slope_ok(2, 6) && slope_ok(10, 14)
    })
}

/// Whether two depth blocks (`[base, dx, de, dy]`) agree: the base within 0.5 percent or two
/// depth units, the slopes within 8 percent or a small step. The base is moved to the real top edge.
#[cfg(feature = "hle-rsp")]
fn depth_close(expected: &[u32; 4], real: &[u32], xh_delta: i64) -> bool {
    const UNIT: i64 = 1 << 21;
    let v = |w: u32| i64::from(w as i32);
    let moved = v(expected[0]) + ((v(expected[1]) * xh_delta) >> 16);
    let base_ok = (moved - v(real[0])).abs() <= (v(real[0]).abs() / 200).max(2 * UNIT);
    let slope_ok =
        |i: usize| (v(expected[i]) - v(real[i])).abs() <= (v(real[i]).abs() / 12).max(UNIT / 64);
    base_ok && slope_ok(1) && slope_ok(2) && slope_ok(3)
}

/// Matches the predicted triangles with the real ones, in order. Triangles the prediction culls
/// are skipped, and one it says would be clipped may have become several real ones, so after it the
/// search for the next match looks a few triangles ahead.
#[cfg(feature = "hle-rsp")]
fn match_triangles(sh: &mut Shadow) {
    const TOLERANCE: i32 = 3;
    const LOOKAHEAD: usize = 96;
    let close = |a: (i32, i32, i32), b: (i32, i32, i32)| {
        (a.0 - b.0).abs() <= TOLERANCE
            && (a.1 - b.1).abs() <= TOLERANCE
            && (a.2 - b.2).abs() <= TOLERANCE
    };
    let mut after_clip = false;
    while let Some(&front) = sh.tri_expected.front() {
        match front {
            gfx::Tri::Culled => {
                sh.tri_expected.pop_front();
            }
            gfx::Tri::Clipped => {
                sh.tri_expected.pop_front();
                sh.tri_clipped += 1;
                after_clip = true;
            }
            gfx::Tri::Drawn {
                yh,
                ym,
                yl,
                op: want_op,
                edges,
                shade,
                texture,
                depth,
                attrs: _,
            } => {
                if sh.tri_real.is_empty() {
                    break;
                }
                let want = (yh, ym, yl);
                let window = if after_clip { LOOKAHEAD } else { LOOKAHEAD / 2 };
                match sh.tri_real.iter().take(window).position(|r| {
                    // The same triangle: close in height, the same kind, and its top edge
                    // within two pixels (a different triangle at the same height differs).
                    close(r.y, want)
                        && r.op == want_op
                        && (i64::from(r.edges[4] as i32) - i64::from(edges[4] as i32)).abs()
                            <= 0x2_0000
                }) {
                    Some(at) => {
                        sh.tri_extra += at as u64;
                        let real = &sh.tri_real[at];
                        let (edges_good, op_good) =
                            (edges_close(&edges, &real.edges), want_op == real.op);
                        let shade_good = match (&shade, &real.shade) {
                            (Some(a), Some(b)) => Some(shade_close(
                                a,
                                b,
                                i64::from(real.edges[4] as i32) - i64::from(edges[4] as i32),
                            )),
                            _ => None,
                        };
                        sh.edges_ok += u64::from(edges_good);
                        sh.edges_bad += u64::from(!edges_good);
                        sh.op_ok += u64::from(op_good);
                        sh.op_bad += u64::from(!op_good);
                        let tex_good = match (&texture, want_op & 2 != 0) {
                            (Some(a), true) => {
                                let off = 8 + if real.op & 4 != 0 { 16 } else { 0 };
                                let mut b = [0u32; 16];
                                b.copy_from_slice(&real.words[off..off + 16]);
                                Some(texture_close(
                                    a,
                                    &b,
                                    i64::from(real.edges[4] as i32) - i64::from(edges[4] as i32),
                                ))
                            }
                            _ => None,
                        };
                        if let Some(good) = tex_good {
                            sh.tex_ok += u64::from(good);
                            sh.tex_bad += u64::from(!good);
                        }
                        if let (Some(a), true) = (&depth, want_op & 1 != 0) {
                            let off = 8
                                + if real.op & 4 != 0 { 16 } else { 0 }
                                + if real.op & 2 != 0 { 16 } else { 0 };
                            let good = depth_close(
                                a,
                                &real.words[off..off + 4],
                                i64::from(real.edges[4] as i32) - i64::from(edges[4] as i32),
                            );
                            sh.z_ok += u64::from(good);
                            sh.z_bad += u64::from(!good);
                        }
                        if let Some(good) = shade_good {
                            sh.shade_ok += u64::from(good);
                            sh.shade_bad += u64::from(!good);
                        }
                        sh.tri_real.drain(..=at);
                        sh.tri_matched += 1;
                    }
                    None => sh.tri_missed += 1,
                }
                sh.tri_expected.pop_front();
                after_clip = false;
            }
        }
    }
    if sh.tri_real.len() > 20_000 {
        sh.tri_real.clear();
    }
}

/// What the high level code predicts for a task: the non-triangle opcodes, their words, and what
/// each triangle command did.
#[cfg(feature = "hle-rsp")]
type Predicted = (Vec<u8>, Vec<Vec<u32>>, Vec<gfx::Tri>);

/// Adds what the real RSP sent since the last call to the running comparison and matches what
/// both sides have so far. A difference is counted, shown for the first few, and both sides are
/// dropped so one slip does not shift everything after it.
#[cfg(feature = "hle-rsp")]
fn check_previous_task(predicted_for_this_task: Option<Predicted>) {
    capture::set_active(true);
    let real_words = capture::take();
    let mut guard = SHADOW.lock().unwrap();
    let sh = guard.get_or_insert_with(Shadow::default);
    let commands = capture::parse(&real_words);
    for c in commands.iter().filter(|c| !capture::is_triangle(c.op)) {
        sh.real.push_back(c.op);
        sh.real_cmd_words.push_back(c.words.clone());
    }
    for c in commands.iter().filter(|c| capture::is_triangle(c.op)) {
        let y = |v: u32| ((v << 18) as i32) >> 18;
        let mut edges = [0u32; 8];
        edges.copy_from_slice(&c.words[..8]);
        let op = c.op;
        let shade = (op & 4 != 0).then(|| {
            let mut block = [0u32; 16];
            block.copy_from_slice(&c.words[8..24]);
            block
        });
        sh.tri_real.push_back(RealTri {
            y: (
                y(c.words[1] & 0x3FFF),
                y((c.words[1] >> 16) & 0x3FFF),
                y(c.words[0] & 0x3FFF),
            ),
            edges,
            op,
            shade,
            words: c.words.clone(),
        });
    }
    match_triangles(sh);
    let n = sh.real.len().min(sh.expected.len());
    let at = (0..n).find(|i| sh.real[*i] != sh.expected[*i]);
    match at {
        None => {
            sh.matched += n as u64;
            for i in 0..n {
                let (e, r) = (&sh.expected_words[i], &sh.real_cmd_words[i]);
                if !e.is_empty() {
                    // The RDP ignores the second word of the sync commands, and the RSP leaves
                    // whatever the FIFO held there.
                    let sync = matches!(sh.real[i], 0x26..=0x29);
                    if e[0] == r[0] && (sync || e == r) {
                        sh.words_ok += 1;
                    } else {
                        sh.words_bad += 1;
                    }
                }
            }
            sh.real.drain(..n);
            sh.expected.drain(..n);
            sh.real_cmd_words.drain(..n);
            sh.expected_words.drain(..n);
        }
        Some(at) => {
            sh.mismatches += 1;
            sh.matched += at as u64;
            if sh.shown < 6 {
                sh.shown += 1;
                let window = |v: &std::collections::VecDeque<u8>| {
                    v.iter()
                        .skip(at.saturating_sub(4))
                        .take(10)
                        .map(|o| format!("{o:02X}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                eprintln!(
                    "[hle-shadow] differs at {at} after {} matched: real [{}] hle [{}]",
                    sh.matched,
                    window(&sh.real),
                    window(&sh.expected)
                );
            }
            sh.real.clear();
            sh.expected.clear();
            sh.real_cmd_words.clear();
            sh.expected_words.clear();
        }
    }
    if let Some((hle, words, tris)) = predicted_for_this_task {
        sh.expected.extend(hle);
        sh.expected_words.extend(words);
        sh.tri_expected.extend(tris);
        sh.tasks += 1;
    }
}

/// How many tasks the high level code could run entirely, and which feature stops the others.
/// Per microcode: tasks, tasks with nothing unsupported, then tasks using lit triangles, texture
/// generation, fog, clipping and unknown commands.
#[cfg(feature = "hle-rsp")]
static COVERAGE: std::sync::Mutex<std::collections::BTreeMap<String, [u64; 7]>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(feature = "hle-rsp")]
fn record_coverage(ucode: &str, u: &gfx::Unsupported) {
    let mut map = COVERAGE.lock().unwrap();
    let row = map.entry(ucode.to_string()).or_default();
    row[0] += 1;
    row[1] += u64::from(u.none());
    for (i, n) in [u.lit, u.texgen, u.fog, u.clipped, u.other]
        .into_iter()
        .enumerate()
    {
        row[2 + i] += u64::from(n > 0);
    }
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
    let predicted = matches!(family, task::Family::F3dex | task::Family::F3dex2).then(|| {
        if family == task::Family::F3dex2 {
            let run = gfx::run(&device.rdram.mem, t.data_ptr);
            record_coverage(&ucode, &run.unsupported);
            (run.rdp_ops, run.rdp_words, run.triangles)
        } else {
            let ops = shadow::rdp_opcodes(&device.rdram.mem, family, t.data_ptr);
            let words = vec![Vec::new(); ops.len()];
            (ops, words, Vec::new())
        }
    });
    check_previous_task(predicted);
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
        for (name, r) in COVERAGE.lock().unwrap().iter() {
            eprintln!(
                "[hle-coverage] {name:?} tasks={} fully_supported={} | tasks with lit={} texgen={} fog={} clipped={} other={}",
                r[0], r[1], r[2], r[3], r[4], r[5], r[6]
            );
        }
        if let Some(sh) = SHADOW.lock().unwrap().as_ref() {
            eprintln!(
                "[hle-shadow] tasks={} matched={} mismatches={} words_ok={} words_bad={} | triangles matched={} missed={} extra_real={} clipped={} edges_ok={} edges_bad={} op_ok={} op_bad={} shade_ok={} shade_bad={} tex_ok={} tex_bad={} z_ok={} z_bad={}",
                sh.tasks,
                sh.matched,
                sh.mismatches,
                sh.words_ok,
                sh.words_bad,
                sh.tri_matched,
                sh.tri_missed,
                sh.tri_extra,
                sh.tri_clipped,
                sh.edges_ok,
                sh.edges_bad,
                sh.op_ok,
                sh.op_bad,
                sh.shade_ok,
                sh.shade_bad,
                sh.tex_ok,
                sh.tex_bad,
                sh.z_ok,
                sh.z_bad
            );
        }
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
