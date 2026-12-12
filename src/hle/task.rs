//! The `OSTask` structure the game leaves at the end of RSP DMEM (offset 0xFC0).

use super::rdram_word;

/// Task type of a graphics task.
pub const M_GFXTASK: u32 = 1;

/// Which opcode numbering a graphics microcode uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    /// F3DEX 1.x and 2.0x, F3DEX.NoN, F3DEXBG: `G_VTX` is 0x04 and `G_TRI1` is 0xBF.
    F3dex,
    /// F3DEX2 and F3DZEX: `G_VTX` is 0x01 and `G_TRI1` is 0x05.
    F3dex2,
    /// S2DEX, the sprite microcode.
    S2dex,
    /// Anything else, for example the custom microcode of Jet Force Gemini.
    Unknown,
}

/// The sixteen words of `OSTask`, in order.
#[derive(Clone, Copy, Default, Debug)]
pub struct OsTask {
    pub ty: u32,
    pub flags: u32,
    pub ucode_boot: u32,
    pub ucode_boot_size: u32,
    pub ucode: u32,
    pub ucode_size: u32,
    pub ucode_data: u32,
    pub ucode_data_size: u32,
    pub dram_stack: u32,
    pub dram_stack_size: u32,
    pub output_buff: u32,
    pub output_buff_size: u32,
    pub data_ptr: u32,
    pub data_size: u32,
    pub yield_data_ptr: u32,
    pub yield_data_size: u32,
}

/// The version string of the microcode whose data segment is at `data` (`size` bytes), or an
/// empty string when it has none.
pub fn ucode_name_at(rdram: &[u8], data: u32, size: u32) -> String {
    let mut bytes = Vec::with_capacity(0x1000);
    let size = size.clamp(0, 0x1000);
    for i in (0..size).step_by(4) {
        bytes.extend_from_slice(
            &rdram_word(rdram, data.wrapping_add(i) & 0x00FF_FFFF).to_be_bytes(),
        );
    }
    let Some(at) = bytes.windows(8).position(|w| w == b"RSP Gfx ") else {
        return String::new();
    };
    bytes[at..]
        .iter()
        .take_while(|b| b.is_ascii_graphic() || **b == b' ')
        .map(|b| *b as char)
        .collect()
}

impl OsTask {
    /// Parses the task from the 4 KiB DMEM image.
    pub fn from_dmem(dmem: &[u8]) -> Self {
        let w = |i: usize| {
            let at = 0xFC0 + i * 4;
            dmem.get(at..at + 4)
                .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        };
        Self {
            ty: w(0),
            flags: w(1),
            ucode_boot: w(2),
            ucode_boot_size: w(3),
            ucode: w(4),
            ucode_size: w(5),
            ucode_data: w(6),
            ucode_data_size: w(7),
            dram_stack: w(8),
            dram_stack_size: w(9),
            output_buff: w(10),
            output_buff_size: w(11),
            data_ptr: w(12),
            data_size: w(13),
            yield_data_ptr: w(14),
            yield_data_size: w(15),
        }
    }

    /// The version string the microcode carries in its data segment, for example
    /// `RSP Gfx ucode F3DEX       fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo.`
    pub fn ucode_name(&self, rdram: &[u8]) -> String {
        ucode_name_at(rdram, self.ucode_data, self.ucode_data_size)
    }

    /// The opcode numbering this task's microcode uses, from its version string.
    ///
    /// The name alone is not enough: "F3DEX fifo 2.08" and "F3DEXBG.NoN fifo 2.08" use the F3DEX2
    /// numbering, only "F3DEX 1.xx" uses the original one. So the version number decides.
    pub fn family(name: &str) -> Family {
        if name.contains("S2DEX") {
            return Family::S2dex;
        }
        if !name.contains("F3D") {
            return Family::Unknown;
        }
        let major = name.split_whitespace().find_map(|t| {
            t.split_once('.').and_then(|(a, b)| {
                (b.chars().next()?.is_ascii_digit())
                    .then(|| a.parse::<u32>().ok())
                    .flatten()
            })
        });
        match major {
            Some(1) => Family::F3dex,
            _ => Family::F3dex2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_task_from_the_end_of_dmem() {
        let mut dmem = vec![0u8; 0x1000];
        dmem[0xFC0..0xFC4].copy_from_slice(&1u32.to_be_bytes());
        dmem[0xFC0 + 12 * 4..0xFC0 + 13 * 4].copy_from_slice(&0x0012_3450u32.to_be_bytes());
        let t = OsTask::from_dmem(&dmem);
        assert_eq!(t.ty, M_GFXTASK);
        assert_eq!(t.data_ptr, 0x0012_3450);
    }

    #[test]
    fn family_comes_from_the_version_string() {
        // The original numbering is only the 1.xx versions (Banjo-Kazooie).
        assert_eq!(
            OsTask::family("RSP Gfx ucode F3DEX         1.21 Yoshitaka Yasumoto Nintendo."),
            Family::F3dex
        );
        // Version 2.0x uses the F3DEX2 numbering whatever the name says.
        for name in [
            "RSP Gfx ucode F3DEX       fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo.",
            "RSP Gfx ucode F3DEXBG.NoN fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo.",
            "RSP Gfx ucode F3DZEX.NoN  fifo 2.08I Yoshitaka Yasumoto/Kawasedo 1999.",
        ] {
            assert_eq!(OsTask::family(name), Family::F3dex2, "{name}");
        }
        assert_eq!(
            OsTask::family(
                "RSP Gfx ucode S2DEX       fifo 2.08  Yoshitaka Yasumoto 1999 Nintendo."
            ),
            Family::S2dex
        );
        assert_eq!(OsTask::family(""), Family::Unknown);
    }
}
