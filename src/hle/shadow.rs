//! What the high level code would send to the RDP for a display list, to compare with the RDP
//! commands the emulated RSP really sent.
//!
//! Level 1, the one implemented here, covers the commands that are not triangles: the ones the
//! microcode forwards untouched, the SET_OTHER_MODES it builds from `G_SETOTHERMODE_L/H`, and the
//! texture rectangle. Triangles need the vertex pipeline and come later.

use super::dl::{self, Geo};
use super::task::Family;

/// The 6-bit opcode of `SET_OTHER_MODES`.
const SET_OTHER_MODES: u8 = 0x2F;
/// The 6-bit opcode of `TEXTURE_RECTANGLE`.
const TEXTURE_RECTANGLE: u8 = 0x24;

/// The non-triangle RDP opcodes a list produces, in order.
pub fn rdp_opcodes(rdram: &[u8], family: Family, start: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut stats = dl::Stats::default();
    dl::walk_with(rdram, family, start, &mut stats, &mut |op, _, _, _| {
        match dl::geo(family, op) {
            Some(Geo::SetOtherModeL) | Some(Geo::SetOtherModeH) => out.push(SET_OTHER_MODES),
            Some(_) => {}
            None if dl::is_rdp(family, op) => {
                let rdp = op & 0x3F;
                // Triangles are not forwarded this way, and a texture rectangle is one command.
                if !super::capture::is_triangle(rdp) {
                    out.push(rdp);
                }
            }
            None => {}
        }
        dl::Flow::Continue
    });
    out
}

/// Where two opcode sequences first differ, or `None` when they are equal.
pub fn first_difference(real: &[u8], hle: &[u8]) -> Option<usize> {
    let n = real.len().min(hle.len());
    (0..n)
        .find(|i| real[*i] != hle[*i])
        .or((real.len() != hle.len()).then_some(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ram(cmds: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut m = vec![0u8; 0x1000];
        for (a, w0, w1) in cmds {
            m[*a as usize..*a as usize + 4].copy_from_slice(&w0.to_ne_bytes());
            m[*a as usize + 4..*a as usize + 8].copy_from_slice(&w1.to_ne_bytes());
        }
        m
    }

    #[test]
    fn forwards_rdp_commands_and_builds_set_other_modes() {
        let m = ram(&[
            (0x00, 0xE700_0000, 0), // pipe sync, forwarded
            (0x08, 0xE200_0000, 0), // G_SETOTHERMODE_L (F3DEX2), becomes SET_OTHER_MODES
            (0x10, 0x0500_0000, 0), // G_TRI1, not a non-triangle command
            (0x18, 0xE900_0000, 0), // full sync, forwarded
            (0x20, 0xDF00_0000, 0), // G_ENDDL
        ]);
        assert_eq!(
            rdp_opcodes(&m, Family::F3dex2, 0),
            vec![0x27, SET_OTHER_MODES, 0x29]
        );
    }

    #[test]
    fn a_texture_rectangle_is_one_command_without_its_halves() {
        let m = ram(&[
            (0x00, 0xE400_0000, 0), // texture rectangle
            (0x08, 0xE100_0000, 0), // G_RDPHALF_1
            (0x10, 0xF100_0000, 0), // G_RDPHALF_2
            (0x18, 0xDF00_0000, 0),
        ]);
        assert_eq!(rdp_opcodes(&m, Family::F3dex2, 0), vec![TEXTURE_RECTANGLE]);
    }

    #[test]
    fn reports_where_two_sequences_part() {
        assert_eq!(first_difference(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(first_difference(&[1, 2, 3], &[1, 9, 3]), Some(1));
        assert_eq!(first_difference(&[1, 2], &[1, 2, 3]), Some(2));
    }
}
