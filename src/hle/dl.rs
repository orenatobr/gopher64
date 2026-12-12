//! A read-only walk of an F3DEX display list.
//!
//! It follows `G_DL` calls and branches and the segment table the list sets with `G_MOVEWORD`,
//! and counts what it sees. Opcodes it does not know are counted apart, which is how the opcode
//! tables below are checked against real games.

use super::rdram_word;
use super::task::Family;

/// Maximum nesting of `G_DL` calls the microcode supports.
const MAX_DEPTH: usize = 18;
/// Upper bound on commands per walk, so a list that loops cannot hang the emulator.
const MAX_COMMANDS: u64 = 4_000_000;

/// What the visitor of a walk asks for after a command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    Continue,
    /// Leave the current display list as `G_ENDDL` would.
    EndList,
    /// Continue at this (segmented) address without coming back, as a branch does.
    Branch(u32),
    /// The rest of the list is for this microcode: `G_LOAD_UCODE` swapped it.
    Switch(Family),
}

/// Called with `(op, w0, w1, segments)` for every command of a walk.
pub type Visitor<'a> = dyn FnMut(u8, u32, u32, &[u32; 16]) -> Flow + 'a;

/// What a walk found.
#[derive(Clone)]
pub struct Stats {
    pub counts: [u64; 256],
    pub unknown: [u64; 256],
    pub commands: u64,
    /// True when the walk stopped at the command cap or at an unreadable address.
    pub truncated: bool,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            counts: [0; 256],
            unknown: [0; 256],
            commands: 0,
            truncated: false,
        }
    }
}

/// The geometry commands whose numbering differs between the two families.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Geo {
    Vtx,
    Tri1,
    Tri2,
    Quad,
    Mtx,
    PopMtx,
    MoveMem,
    MoveWord,
    Dl,
    EndDl,
    Texture,
    GeometryMode,
    SetOtherModeL,
    SetOtherModeH,
    CullDl,
    BranchZ,
    ModifyVtx,
    RdpHalf1,
    RdpHalf2,
    Line3d,
    Noop,
    LoadUcode,
    /// S2DEX: draw a background image, scaled, in one cycle (`G_BG_1CYC`).
    BgOneCycle,
    /// S2DEX: the render mode of the sprite and background commands (`G_OBJ_RENDERMODE`).
    ObjRenderMode,
}

/// The geometry meaning of an opcode, if it has one in this family.
pub fn geo(family: Family, op: u8) -> Option<Geo> {
    use Geo::*;
    match family {
        Family::F3dex => Some(match op {
            0x00 => Noop,
            0x01 => Mtx,
            0x03 => MoveMem,
            0x04 => Vtx,
            0x06 => Dl,
            0xB0 => BranchZ,
            0xB1 => Tri2,
            0xB2 => ModifyVtx,
            0xB3 => RdpHalf2,
            0xB4 => RdpHalf1,
            0xB5 => Quad,
            0xB6 | 0xB7 => GeometryMode,
            0xB8 => EndDl,
            0xB9 => SetOtherModeL,
            0xBA => SetOtherModeH,
            0xBB => Texture,
            0xBC => MoveWord,
            0xBD => PopMtx,
            0xBE => CullDl,
            0xBF => Tri1,
            _ => return None,
        }),
        Family::F3dex2 => Some(match op {
            0x01 => Vtx,
            0x02 => ModifyVtx,
            0x03 => CullDl,
            0x04 => BranchZ,
            0x05 => Tri1,
            0x06 => Tri2,
            0x07 => Quad,
            0x08 => Line3d,
            0xD7 => Texture,
            0xD8 => PopMtx,
            0xD9 => GeometryMode,
            0xDA => Mtx,
            0xDB => MoveWord,
            0xDC => MoveMem,
            0xDD => LoadUcode,
            0xDE => Dl,
            0xDF => EndDl,
            0xE0 | 0xC0 => Noop,
            0xE1 => RdpHalf1,
            0xE2 => SetOtherModeL,
            0xE3 => SetOtherModeH,
            0xF1 => RdpHalf2,
            _ => return None,
        }),
        // The S2DEX 2.x numbering. Only the commands lists are known to use are named.
        Family::S2dex => Some(match op {
            0x09 => BgOneCycle,
            0x0B => ObjRenderMode,
            0xDD => LoadUcode,
            0xDE => Dl,
            0xDF => EndDl,
            0xE0 | 0xC0 => Noop,
            0xE1 => RdpHalf1,
            _ => return None,
        }),
        Family::Unknown => None,
    }
}

/// True for the opcodes the microcode forwards to the RDP untouched.
pub fn is_rdp(family: Family, op: u8) -> bool {
    match family {
        Family::F3dex => op >= 0xC0,
        Family::F3dex2 | Family::S2dex => (0xC8..=0xCF).contains(&op) || (op >= 0xE4 && op != 0xF1),
        _ => false,
    }
}

/// Short name of an opcode, for reports.
pub fn name(family: Family, op: u8) -> String {
    match geo(family, op) {
        Some(g) => format!("{g:?}"),
        None if is_rdp(family, op) => format!("rdp {op:02X}"),
        None => format!("?{op:02X}"),
    }
}

/// Resolves a segmented address through the segment table.
pub fn resolve(segments: &[u32; 16], address: u32) -> u32 {
    segments[((address >> 24) & 0xF) as usize].wrapping_add(address & 0x00FF_FFFF) & 0x00FF_FFFF
}

/// Walks the list that starts at `start` (a physical address) and adds what it finds to `stats`.
pub fn walk(rdram: &[u8], family: Family, start: u32, stats: &mut Stats) {
    walk_with(rdram, family, start, stats, &mut |_, _, _, _| {
        Flow::Continue
    });
}

/// Like [`walk`], and calls `visit(op, w0, w1, segments)` for every command in execution order. The
/// visitor can end the list or branch (for culling and `G_BRANCH_Z`).
/// `segments` is the segment table as set so far, for resolving addresses with [`resolve`].
pub fn walk_with(
    rdram: &[u8],
    mut family: Family,
    start: u32,
    stats: &mut Stats,
    visit: &mut Visitor,
) {
    let mut segments = [0u32; 16];
    let mut stack: Vec<u32> = Vec::with_capacity(MAX_DEPTH);
    let mut pc = start & 0x00FF_FFF8;
    let mut walked = 0u64;
    loop {
        if walked >= MAX_COMMANDS || pc as usize + 8 > rdram.len() {
            stats.truncated = true;
            return;
        }
        walked += 1;
        stats.commands += 1;
        let w0 = rdram_word(rdram, pc);
        let w1 = rdram_word(rdram, pc + 4);
        let op = (w0 >> 24) as u8;
        pc += 8;
        stats.counts[op as usize] += 1;
        let flow = visit(op, w0, w1, &segments);
        match flow {
            Flow::Continue => {}
            Flow::EndList => match stack.pop() {
                Some(ret) => {
                    pc = ret;
                    continue;
                }
                None => return,
            },
            Flow::Branch(target) => {
                pc = resolve(&segments, target);
                continue;
            }
            Flow::Switch(next) => {
                family = next;
                continue;
            }
        }
        match geo(family, op) {
            Some(Geo::Dl) => {
                let target = resolve(&segments, w1);
                if (w0 >> 16) & 0xFF == 0 {
                    if stack.len() >= MAX_DEPTH {
                        stats.truncated = true;
                        return;
                    }
                    stack.push(pc);
                }
                pc = target;
            }
            // The rest of the list is for another microcode, with its own opcodes.
            Some(Geo::LoadUcode) => return,
            Some(Geo::EndDl) => match stack.pop() {
                Some(ret) => pc = ret,
                None => return,
            },
            Some(Geo::MoveWord) => {
                // Index 6 is the segment table, and the offset field is the segment number * 4.
                // F3DEX 1.x packs the command as index in the low byte and offset in bits 8 to
                // 23, F3DEX2 as index in bits 16 to 23 and offset in the low half.
                let (index, offset) = match family {
                    Family::F3dex => (w0 & 0xFF, (w0 >> 8) & 0xFFFF),
                    _ => ((w0 >> 16) & 0xFF, w0 & 0xFFFF),
                };
                if index == 6 {
                    segments[((offset >> 2) & 0xF) as usize] = w1 & 0x00FF_FFFF;
                }
            }
            Some(_) => {}
            None if is_rdp(family, op) => {}
            None => stats.unknown[op as usize] += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny RDRAM image with the given (address, w0, w1) commands.
    fn ram(cmds: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut m = vec![0u8; 0x1000];
        for (a, w0, w1) in cmds {
            m[*a as usize..*a as usize + 4].copy_from_slice(&w0.to_ne_bytes());
            m[*a as usize + 4..*a as usize + 8].copy_from_slice(&w1.to_ne_bytes());
        }
        m
    }

    #[test]
    fn follows_a_call_and_returns_to_the_caller() {
        let m = ram(&[
            (0x00, 0x0600_0000, 0x0000_0100), // G_DL to 0x100
            (0x08, 0xBF00_0000, 0),           // G_TRI1 after the call
            (0x10, 0xB800_0000, 0),           // G_ENDDL
            (0x100, 0xBF00_0000, 0),          // G_TRI1 in the callee
            (0x108, 0xB800_0000, 0),          // G_ENDDL returns
        ]);
        let mut s = Stats::default();
        walk(&m, Family::F3dex, 0, &mut s);
        assert_eq!(s.counts[0xBF], 2);
        assert_eq!(s.commands, 5);
        assert!(!s.truncated);
    }

    #[test]
    fn a_branch_does_not_come_back() {
        let m = ram(&[
            (0x00, 0x0601_0000, 0x0000_0100), // G_DL with the branch flag
            (0x08, 0xBF00_0000, 0),           // never reached
            (0x100, 0xB800_0000, 0),
        ]);
        let mut s = Stats::default();
        walk(&m, Family::F3dex, 0, &mut s);
        assert_eq!(s.counts[0xBF], 0);
    }

    #[test]
    fn segments_set_by_moveword_resolve_addresses() {
        let m = ram(&[
            (0x00, 0xBC00_0C06, 0x0000_0200), // G_MOVEWORD segment 3 = 0x200
            (0x08, 0x0600_0000, 0x0300_0040), // G_DL to segment 3 + 0x40
            (0x10, 0xB800_0000, 0),
            (0x240, 0xBF00_0000, 0),
            (0x248, 0xB800_0000, 0),
        ]);
        let mut s = Stats::default();
        walk(&m, Family::F3dex, 0, &mut s);
        assert_eq!(s.counts[0xBF], 1);
    }

    #[test]
    fn f3dex2_packs_moveword_differently() {
        let m = ram(&[
            (0x00, 0xDB06_000C, 0x0000_0200), // G_MOVEWORD segment 3 = 0x200
            (0x08, 0xDE00_0000, 0x0300_0040), // G_DL to segment 3 + 0x40
            (0x10, 0xDF00_0000, 0),
            (0x240, 0x0500_0000, 0),
            (0x248, 0xDF00_0000, 0),
        ]);
        let mut s = Stats::default();
        walk(&m, Family::F3dex2, 0, &mut s);
        assert_eq!(s.counts[0x05], 1);
    }

    #[test]
    fn unknown_opcodes_are_counted_apart() {
        let m = ram(&[(0x00, 0x7700_0000, 0), (0x08, 0xB800_0000, 0)]);
        let mut s = Stats::default();
        walk(&m, Family::F3dex, 0, &mut s);
        assert_eq!(s.unknown[0x77], 1);
    }

    #[test]
    fn f3dex2_uses_its_own_numbers() {
        let m = ram(&[(0x00, 0x0500_0000, 0), (0x08, 0xDF00_0000, 0)]);
        let mut s = Stats::default();
        walk(&m, Family::F3dex2, 0, &mut s);
        assert_eq!(geo(Family::F3dex2, 0x05), Some(Geo::Tri1));
        assert_eq!(s.counts[0x05], 1);
        assert_eq!(s.unknown.iter().sum::<u64>(), 0);
    }

    #[test]
    fn loading_another_microcode_ends_the_walk() {
        let m = ram(&[
            (0x00, 0xDD00_0000, 0), // G_LOAD_UCODE
            (0x08, 0x0500_0000, 0), // would be G_TRI1, but belongs to the next microcode
            (0x10, 0xDF00_0000, 0),
        ]);
        let mut s = Stats::default();
        walk(&m, Family::F3dex2, 0, &mut s);
        assert_eq!(s.counts[0x05], 0);
        assert_eq!(s.commands, 1);
    }

    #[test]
    fn a_list_that_loops_is_cut_off() {
        let m = ram(&[(0x00, 0x0601_0000, 0x0000_0000)]); // branches to itself
        let mut s = Stats::default();
        walk(&m, Family::F3dex, 0, &mut s);
        assert!(s.truncated);
    }
}
