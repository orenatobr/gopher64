//! Behaviour tests for the software RDP, driven through `SoftRdp` with hand-built command lists.
//!
//! Set `SOFTRDP_DUMP_DIR` to write the frames of these tests as PNG files for a visual check.

use super::mem::Rdram;
use super::{Frame, GfxInfo, SoftRdp};

const LIST_ADDR: u32 = 0x2000;
const FB_ADDR: u32 = 0x10_0000;

/// A machine with RDRAM, DMEM and the four DPC registers, wired to an `SoftRdp`.
struct Harness {
    rdram: Vec<u8>,
    dmem: Vec<u8>,
    /// DPC_START, DPC_END, DPC_CURRENT, DPC_STATUS (in the order the pointers are set up).
    regs: Box<[u32; 4]>,
    rdp: SoftRdp,
}

impl Harness {
    fn new() -> Self {
        let mut rdram = vec![0u8; 4 << 20];
        let mut dmem = vec![0u8; 0x1000];
        let mut regs = Box::new([0u32; 4]);
        let regs_ptr = regs.as_mut_ptr();
        // SAFETY: the registers live in a Box that the harness owns, so the pointers stay valid.
        let info = unsafe {
            GfxInfo {
                rdram: rdram.as_mut_ptr(),
                rdram_size: rdram.len() as u32,
                dmem: dmem.as_mut_ptr(),
                dpc_start: regs_ptr,
                dpc_end: regs_ptr.add(1),
                dpc_current: regs_ptr.add(2),
                dpc_status: regs_ptr.add(3),
                pal: false,
            }
        };
        Self {
            rdram,
            dmem,
            regs,
            rdp: SoftRdp::new(info),
        }
    }

    fn ram(&mut self) -> Rdram<'_> {
        Rdram::new(&mut self.rdram)
    }

    /// Writes `words` at `addr` and submits them as a list in RDRAM.
    fn submit(&mut self, addr: u32, words: &[u32], now: u64) -> u64 {
        {
            let mut ram = self.ram();
            for (i, w) in words.iter().enumerate() {
                ram.set_word(addr + 4 * i as u32, *w);
            }
        }
        self.regs[0] = addr;
        self.regs[2] = addr;
        self.regs[1] = addr + 4 * words.len() as u32;
        self.rdp.process_commands(now)
    }

    /// Same as `submit`, but reads the list from DMEM (XBUS).
    fn submit_xbus(&mut self, words: &[u32], now: u64) -> u64 {
        for (i, w) in words.iter().enumerate() {
            self.dmem[4 * i..4 * i + 4].copy_from_slice(&w.to_be_bytes());
        }
        self.regs[3] |= 1; // DPC_STATUS_XBUS_DMEM_DMA
        self.regs[0] = 0;
        self.regs[2] = 0;
        self.regs[1] = 4 * words.len() as u32;
        let interrupt = self.rdp.process_commands(now);
        self.regs[3] &= !1;
        interrupt
    }

    fn pixel16(&mut self, x: u32, y: u32) -> u16 {
        self.ram().half(FB_ADDR + (y * 320 + x) * 2)
    }
}

/// Command words for a SET_COLOR_IMAGE of a 16-bit, 320-wide buffer at `FB_ADDR`.
fn set_color_image_16() -> [u32; 2] {
    [(0x3F << 24) | (2 << 19) | 319, FB_ADDR]
}

/// Command words for a fill rectangle over the inclusive pixel box (x0, y0)..=(x1, y1).
fn fill_rect(x0: u32, y0: u32, x1: u32, y1: u32) -> [u32; 2] {
    [
        (0x36 << 24) | ((x1 * 4) << 12) | (y1 * 4),
        ((x0 * 4) << 12) | (y0 * 4),
    ]
}

/// SET_SCISSOR over the whole 320x240 buffer, in the 10.2 format.
fn scissor_words() -> [u32; 2] {
    let w1 = 0x2D << 24;
    let w2 = (320 * 4) << 12 | (240 * 4);
    [w1, w2]
}

fn set_fill_color(color: u32) -> [u32; 2] {
    [0x37 << 24, color]
}

fn set_other_modes_fill() -> [u32; 2] {
    [(0x2F << 24) | (3 << 20), 0]
}

fn sync_full() -> [u32; 2] {
    [0x29 << 24, 0]
}

/// Writes a frame as PNG into `SOFTRDP_DUMP_DIR`, if set.
fn dump(name: &str, frame: &Frame) {
    let Ok(dir) = std::env::var("SOFTRDP_DUMP_DIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        path,
        png(frame.width as usize, frame.height as usize, &frame.pixels),
    )
    .unwrap();
}

/// Minimal PNG (stored deflate blocks). Same encoder as `gui::tests`, which keeps it private.
fn png(width: usize, height: usize, pixels: &[u32]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut table = [0u32; 256];
        for (n, slot) in table.iter_mut().enumerate() {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        !data.iter().fold(!0u32, |c, &b| {
            table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8)
        })
    }
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            let p = pixels[y * width + x];
            raw.extend_from_slice(&[(p >> 24) as u8, (p >> 16) as u8, (p >> 8) as u8]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(chunk) = chunks.next() {
        z.push(u8::from(chunks.peek().is_none()));
        z.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&(width as u32).to_be_bytes());
    header.extend_from_slice(&(height as u32).to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

#[test]
fn fill_list_draws_pixels_and_raises_the_sync_interrupt() {
    let mut h = Harness::new();
    let mut words = Vec::new();
    words.extend_from_slice(&set_color_image_16());
    words.extend_from_slice(&set_other_modes_fill());
    words.extend_from_slice(&scissor_words());
    words.extend_from_slice(&set_fill_color(0xF801_F801));
    words.extend_from_slice(&fill_rect(0, 0, 319, 239));
    words.extend_from_slice(&sync_full());
    let interrupt = h.submit(LIST_ADDR, &words, 1000);

    assert!(interrupt > 0, "SyncFull must schedule the DP interrupt");
    assert_eq!(h.regs[2], h.regs[1], "DPC_CURRENT reaches DPC_END");
    assert_eq!(h.pixel16(0, 0), 0xF801);
    assert_eq!(h.pixel16(319, 239), 0xF801);
}

#[test]
fn list_without_a_full_sync_does_not_interrupt() {
    let mut h = Harness::new();
    let mut words = Vec::new();
    words.extend_from_slice(&set_color_image_16());
    words.extend_from_slice(&set_other_modes_fill());
    words.extend_from_slice(&scissor_words());
    words.extend_from_slice(&set_fill_color(0x07C1_07C1));
    words.extend_from_slice(&fill_rect(4, 4, 7, 7));
    assert_eq!(h.submit(LIST_ADDR, &words, 0), 0);
    assert_eq!(h.pixel16(5, 5), 0x07C1);
}

#[test]
fn command_straddling_dpc_end_waits_for_the_rest() {
    let mut h = Harness::new();
    // A flat triangle is 4 doublewords. Submit only the first 2 words of it.
    let words = [(0x08 << 24) | 16, 0, 0, 0, 0, 0, 0, 0];
    let first = h.submit(LIST_ADDR, &words[..4], 0);
    assert_eq!(first, 0);
    assert_eq!(h.regs[2], h.regs[1], "partial list parks CURRENT at END");
    assert_eq!(h.regs[0], h.regs[1], "and START too, as the core expects");

    // The rest of the triangle arrives in a later batch.
    h.regs[0] = LIST_ADDR + 16;
    h.regs[2] = LIST_ADDR + 16;
    {
        let mut ram = h.ram();
        for (i, w) in words[4..].iter().enumerate() {
            ram.set_word(LIST_ADDR + 16 + 4 * i as u32, *w);
        }
    }
    h.regs[1] = LIST_ADDR + 32;
    h.rdp.process_commands(0);
    assert_eq!(h.regs[2], h.regs[1]);
}

#[test]
fn xbus_list_is_read_big_endian_from_dmem() {
    let mut h = Harness::new();
    let mut words = Vec::new();
    words.extend_from_slice(&set_color_image_16());
    words.extend_from_slice(&set_other_modes_fill());
    words.extend_from_slice(&scissor_words());
    words.extend_from_slice(&set_fill_color(0xAAAA_AAAA));
    words.extend_from_slice(&fill_rect(10, 10, 10, 10));
    h.submit_xbus(&words, 0);
    assert_eq!(h.pixel16(10, 10), 0xAAAA);
}

#[test]
fn vi_scanout_turns_a_16_bit_framebuffer_into_rgba() {
    let mut h = Harness::new();
    let mut words = Vec::new();
    words.extend_from_slice(&set_color_image_16());
    words.extend_from_slice(&set_other_modes_fill());
    words.extend_from_slice(&scissor_words());
    words.extend_from_slice(&set_fill_color(0xF801_F801));
    words.extend_from_slice(&fill_rect(0, 0, 319, 239));
    words.extend_from_slice(&sync_full());
    h.submit(LIST_ADDR, &words, 0);

    h.rdp.set_vi_register(0, 2); // 16-bit
    h.rdp.set_vi_register(1, FB_ADDR);
    h.rdp.set_vi_register(2, 320);
    h.rdp.set_vi_register(9, (0x6C << 16) | 0x2EC);
    h.rdp.set_vi_register(12, 0x200);
    h.rdp.render_frame();
    let frame = h.rdp.frame().clone();
    dump("vi_red_fill", &frame);
    assert_eq!((frame.width, frame.height), (320, 240));
    assert_eq!(frame.pixels[0], 0xFF00_00FF);
    assert_eq!(frame.pixels[(239 * 320 + 319) as usize], 0xFF00_00FF);

    // Blanked output is black.
    h.rdp.set_vi_register(0, 0);
    h.rdp.render_frame();
    assert_eq!(h.rdp.frame().pixels[0], 0x0000_00FF);
}

#[test]
fn savestate_round_trips_and_ignores_short_buffers() {
    let mut h = Harness::new();
    let mut words = Vec::new();
    words.extend_from_slice(&set_color_image_16());
    words.extend_from_slice(&set_fill_color(0x1234_5678));
    words.extend_from_slice(&sync_full());
    h.submit(LIST_ADDR, &words, 500);
    h.rdp.set_vi_register(1, 0xABCDE);

    let mut saved = vec![0u8; h.rdp.state_size()];
    h.rdp.save_state(&mut saved);

    let mut other = Harness::new();
    other.rdp.load_state(&saved);
    let mut again = vec![0u8; other.rdp.state_size()];
    other.rdp.save_state(&mut again);
    assert!(saved == again, "a loaded state saves back byte for byte");

    // Too short: nothing changes.
    let before = again.clone();
    other.rdp.load_state(&saved[..10]);
    other.rdp.save_state(&mut again);
    assert!(before == again);
}
