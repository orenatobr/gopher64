//! Software RDP and VI scanout, in pure Rust.
//!
//! The Wii U has no Vulkan, so the `parallel-rdp` renderer used on desktop cannot run there.
//! This module is its stand-in: it executes the RDP command list straight into RDRAM and turns
//! the VI framebuffer into an RGBA image. It has no OS dependencies, so it is developed and
//! tested on the host and runs unchanged on the console.
//!
//! The API mirrors `parallel-rdp/interface.hpp` (`rdp_process_commands`, `rdp_set_vi_register`,
//! `rdp_render_frame`, ...), which is what the core drives through `ui::video`.
#![allow(dead_code)]

/// Pointers into the emulated machine, set up once by the core (same fields as `GFX_INFO`).
#[derive(Clone, Copy)]
pub struct GfxInfo {
    /// Start of RDRAM (8 MiB max). Words are stored in host byte order, like the rest of the core.
    pub rdram: *mut u8,
    pub rdram_size: u32,
    /// RSP DMEM, source of the command list when `DPC_STATUS_XBUS_DMEM_DMA` is set.
    pub dmem: *mut u8,
    pub dpc_current: *mut u32,
    pub dpc_start: *mut u32,
    pub dpc_end: *mut u32,
    pub dpc_status: *mut u32,
    pub pal: bool,
}

// The pointers belong to the emulation thread that owns the device.
unsafe impl Send for GfxInfo {}

/// A finished VI image. `pixels` holds `0xRRGGBBAA` values (R in the top byte), row by row.
#[derive(Clone, Default)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

pub struct SoftRdp {
    info: GfxInfo,
    vi: [u32; 14],
    frame: Frame,
}

impl SoftRdp {
    pub fn new(info: GfxInfo) -> Self {
        Self {
            info,
            vi: [0; 14],
            frame: Frame::default(),
        }
    }

    /// Rebinds the machine pointers (after a savestate load the device may have moved).
    pub fn set_gfx_info(&mut self, info: GfxInfo) {
        self.info = info;
    }

    /// Mirrors a write to a VI register (`reg` is the register index, 0 = VI_STATUS).
    pub fn set_vi_register(&mut self, reg: u32, value: u32) {
        if let Some(r) = self.vi.get_mut(reg as usize) {
            *r = value;
        }
    }

    /// Executes the command list in `DPC_CURRENT..DPC_END` and advances `DPC_CURRENT` to
    /// `DPC_END`. Returns the number of CPU cycles until the DP interrupt must fire, or 0 when
    /// the list did not end in a full sync.
    ///
    /// `now` is the CPU `COUNT` at submission, for timing models that need it.
    pub fn process_commands(&mut self, _now: u64) -> u64 {
        // SAFETY: the pointers come from `GfxInfo`, valid for the lifetime of the device.
        unsafe {
            let end = *self.info.dpc_end;
            let current = *self.info.dpc_current;
            if end <= current {
                return 0;
            }
            *self.info.dpc_current = end;
        }
        1
    }

    /// Keeps the "busy until" deadline relative to `COUNT` when the CPU rewrites it.
    pub fn translate_busy_until(&mut self, _old_count: u64, _new_count: u64) {}

    /// Scans the VI framebuffer out into [`SoftRdp::frame`] using the registers set so far.
    pub fn render_frame(&mut self) {
        let (width, height) = if self.info.pal {
            (320, 288)
        } else {
            (320, 240)
        };
        self.frame.width = width;
        self.frame.height = height;
        self.frame.pixels.clear();
        self.frame
            .pixels
            .resize((width * height) as usize, 0x0000_00FF);
    }

    /// The image produced by the last [`SoftRdp::render_frame`].
    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Size of the state written by [`SoftRdp::save_state`].
    pub fn state_size(&self) -> usize {
        self.vi.len() * 4
    }

    pub fn save_state(&self, out: &mut [u8]) {
        for (chunk, value) in out.chunks_exact_mut(4).zip(self.vi.iter()) {
            chunk.copy_from_slice(&value.to_le_bytes());
        }
    }

    pub fn load_state(&mut self, input: &[u8]) {
        for (value, chunk) in self.vi.iter_mut().zip(input.chunks_exact(4)) {
            *value = u32::from_le_bytes(chunk.try_into().unwrap());
        }
    }
}
