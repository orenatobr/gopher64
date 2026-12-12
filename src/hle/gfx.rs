//! Geometry of the F3DEX2 microcode family: matrices, viewport, vertices and where each triangle
//! lands on the screen.
//!
//! This is the first half of what the RSP does for a triangle. It works in floating point, which
//! is fast on the Wii U and close enough to the RSP's fixed point for pictures; the check against
//! the real RSP allows a small error.

use super::dl::{self, Geo};
use super::rdram_word;
use super::task::Family;

/// Geometry mode bits of F3DEX2.
pub const G_ZBUFFER: u32 = 0x0000_0001;
pub const G_SHADE: u32 = 0x0000_0004;
pub const G_LIGHTING: u32 = 0x0002_0000;
pub const G_TEXTURE_GEN: u32 = 0x0004_0000;
pub const G_TEXTURE_GEN_LINEAR: u32 = 0x0008_0000;

/// Texture generation: the texel coordinate is `slope * dot + offset`, `dot` being how much the
/// normal faces a look-at vector. The slope is half the usual 64 texel size and the offset a little
/// over that; both were fitted to the texture planes of the real RSP.
const TEXGEN_SLOPE: f64 = 32.0;
const TEXGEN_OFFSET: f64 = 34.5;

/// The linear form of texture generation: the texel goes from 0 to this as the angle between the
/// normal and the look-at vector goes from 180 to 0 degrees. Fitted to the real texture planes
/// (the fit preferred the arc cosine to a straight line in the dot product); how well the amplitude
/// is pinned down is limited, as a sweep from 54 to 66 barely changed the agreement.
const TEXGEN_LINEAR_RANGE: f64 = 58.0;

/// The texel of linear texture generation for a dot product between -1 and 1.
fn linear_texel(dot: f64) -> f64 {
    TEXGEN_LINEAR_RANGE * (1.0 - dot.clamp(-1.0, 1.0).acos() / std::f64::consts::PI)
}
pub const G_FOG: u32 = 0x0001_0000;
pub const G_CULL_FRONT: u32 = 0x0000_0200;
pub const G_CULL_BACK: u32 = 0x0000_0400;

/// A 4x4 matrix, row vector convention: `v' = v * M`.
pub type Mat = [[f64; 4]; 4];

const IDENTITY: Mat = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// `a * b` as matrices (apply `a` first, then `b`, to a row vector).
pub fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut r = [[0.0; 4]; 4];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

/// Reads an `Mtx` (64 bytes: sixteen s16 integer parts, then sixteen u16 fractions) from RDRAM.
pub fn read_matrix(rdram: &[u8], address: u32) -> Mat {
    let half = |byte_offset: u32| {
        let w = rdram_word(rdram, address.wrapping_add(byte_offset & !3));
        if byte_offset & 2 == 0 {
            w >> 16
        } else {
            w & 0xFFFF
        }
    };
    let mut m = [[0.0; 4]; 4];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            let n = (i * 4 + j) as u32;
            let int = half(n * 2) as u16 as i16;
            let frac = half(32 + n * 2) as u16;
            *cell = f64::from(int) + f64::from(frac) / 65536.0;
        }
    }
    m
}

/// A vertex after the matrix and the viewport.
#[derive(Clone, Copy, Default, Debug)]
pub struct Vertex {
    /// Clip space position.
    pub clip: [f64; 4],
    /// Screen position in pixels, and depth 0 to 1.
    pub sx: f64,
    pub sy: f64,
    pub sz: f64,
    /// Depth in the viewport's own units (0 to 1023 for the usual viewport), for `G_BRANCH_Z`.
    pub zraw: f64,
    /// The vertex colour (or normal, when lighting is on), as stored.
    pub color: [u8; 4],
    /// Texture coordinates as stored (s10.5 texels).
    pub tc: [i16; 2],
    /// For texture generation: how much the normal faces the look-at vectors, in -1 to 1.
    pub texgen: [f64; 2],
}

/// Which frustum planes a vertex is outside of, one bit each.
fn outside_bits(v: &Vertex) -> u32 {
    let [x, y, z, w] = v.clip;
    let mut b = 0;
    if x < -w {
        b |= 1;
    }
    if x > w {
        b |= 2;
    }
    if y < -w {
        b |= 4;
    }
    if y > w {
        b |= 8;
    }
    if z < -w {
        b |= 16;
    }
    if z > w {
        b |= 32;
    }
    b
}

/// Per vertex values behind the texture and depth blocks, in the order of the screen vertices.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Attrs {
    pub pos: [(f64, f64); 3],
    /// Texture coordinates times the `G_TEXTURE` scale (s10.5 texels).
    pub s: [f64; 3],
    pub t: [f64; 3],
    /// Clip space w.
    pub w: [f64; 3],
    /// Depth after the viewport, 0 to 1023 for the usual one.
    pub z: [f64; 3],
    /// The geometry mode when the triangle was sent.
    pub mode: u32,
}

/// What a triangle command did.
// The drawn variant is large on purpose: it carries every block of the command, and the values
// are short lived, one per triangle of a task.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tri {
    /// Sent to the RDP unclipped: the Y of its vertices in the RDP's s11.2 units, top to bottom.
    Drawn {
        yh: i32,
        ym: i32,
        yl: i32,
        /// The 6-bit RDP opcode: 0x08 plus 4 for shade, 2 for texture and 1 for depth.
        op: u8,
        /// The first eight words of the RDP triangle command (see `setup`).
        edges: [u32; 8],
        /// The shade block, when the colours are plain vertex colours (lighting is off).
        shade: Option<[u32; 16]>,
        /// The texture block, when texturing is on and the coordinates are the stored ones (no
        /// texture generation, which needs the normals).
        texture: Option<[u32; 16]>,
        /// The depth block, when the depth buffer is on.
        depth: Option<[u32; 4]>,
        /// What the texture and depth blocks are made from, for the check.
        attrs: Attrs,
    },
    /// Outside the view or facing away: nothing sent.
    Culled,
    /// Partly outside the frustum: the RSP clips it into one or more triangles, not done here.
    Clipped,
}

/// The state the microcode keeps between commands.
pub struct Gfx {
    /// The numbering and field layout of the microcode: F3DEX2 or the original F3DEX (1.xx).
    family: Family,
    model: Mat,
    projection: Mat,
    stack: Vec<Mat>,
    /// Viewport scale and translation in the units of `Vp` (pixels * 4).
    vscale: [f64; 4],
    vtrans: [f64; 4],
    mode: u32,
    /// Whether `G_TEXTURE` turned texturing on.
    texture_on: bool,
    /// The S and T scale of `G_TEXTURE` (0xFFFF is about 1.0).
    texture_scale: [u32; 2],
    /// The light memory by slot of 24 bytes: colour, and the direction as signed bytes.
    lights: [([u8; 3], [i8; 3]); 12],
    /// How many directional lights are on (`G_MW_NUMLIGHT`).
    num_lights: usize,
    /// `G_MW_FOG`: the fog multiplier and offset (s16 each).
    fog: [i16; 2],
    vertices: [Vertex; 64],
    /// The word `G_RDPHALF_1` left, which `G_BRANCH_Z` uses as its target.
    rdphalf1: u32,
    pub triangles: Vec<Tri>,
    /// The non-triangle RDP opcodes the commands produced so far, in order.
    pub rdp_ops: Vec<u8>,
    /// The words of each of those commands, as the RDP will receive them.
    pub rdp_words: Vec<Vec<u32>>,
    /// Every command the RDP will receive, in order: those commands and the triangles.
    pub stream: Vec<u32>,
    /// The tile and mip map level `G_TEXTURE` selected, which triangles carry in their first word.
    texture_tile: u32,
    texture_level: u32,
    /// The othermode words (high, low) the microcode keeps, which `SET_OTHER_MODES` is built from.
    om: [u32; 2],
    /// The slot in `rdp_words` of a texture rectangle waiting for its two halves.
    texrect_slot: Option<usize>,
    pub unsupported: Unsupported,
}

impl Default for Gfx {
    fn default() -> Self {
        Self {
            family: Family::F3dex2,
            model: IDENTITY,
            projection: IDENTITY,
            stack: Vec::new(),
            vscale: [640.0, 480.0, 511.0, 0.0],
            vtrans: [640.0, 480.0, 511.0, 0.0],
            mode: 0,
            texture_on: false,
            texture_scale: [0xFFFF; 2],
            lights: [([0; 3], [0; 3]); 12],
            num_lights: 0,
            fog: [0; 2],
            vertices: [Vertex::default(); 64],
            rdphalf1: 0,
            triangles: Vec::new(),
            rdp_ops: Vec::new(),
            rdp_words: Vec::new(),
            stream: Vec::new(),
            texture_tile: 0,
            texture_level: 0,
            // The microcode's start state, which the first mode change builds on.
            om: [0x0008_0CFF, 0],
            texrect_slot: None,
            unsupported: Unsupported::default(),
        }
    }
}

impl Gfx {
    /// A fresh state for a microcode of this family (F3DEX2 or the original F3DEX).
    pub fn new(family: Family) -> Self {
        Self {
            family,
            ..Self::default()
        }
    }

    /// True for the original F3DEX (1.xx), whose commands are laid out differently.
    fn original(&self) -> bool {
        self.family == Family::F3dex
    }

    /// True when texture coordinates come from the normals. The original F3DEX needs
    /// `G_TEXTURE_GEN` itself: games leave `G_TEXTURE_GEN_LINEAR` set while it is off.
    fn texgen_on(&self) -> bool {
        if self.original() {
            self.mode & G_TEXTURE_GEN != 0
        } else {
            self.mode & (G_TEXTURE_GEN | G_TEXTURE_GEN_LINEAR) != 0
        }
    }

    /// The geometry mode bits that cull front and back faces: they moved between the families.
    fn cull_bits(&self) -> (u32, u32) {
        if self.original() {
            (0x0000_1000, 0x0000_2000)
        } else {
            (G_CULL_FRONT, G_CULL_BACK)
        }
    }

    /// Executes one command of this state's family. `segments` resolves the addresses it carries.
    pub fn command(
        &mut self,
        rdram: &[u8],
        op: u8,
        w0: u32,
        w1: u32,
        segments: &[u32; 16],
    ) -> dl::Flow {
        let family = self.family;
        let original = self.original();
        let Some(g) = dl::geo(family, op) else {
            if dl::is_rdp(family, op) {
                if !super::capture::is_triangle(op & 0x3F) {
                    self.rdp_ops.push(op & 0x3F);
                    if op == 0xE4 {
                        self.texrect_slot = Some(self.rdp_words.len());
                    }
                    if op == 0xEF {
                        self.om = [w0 & 0x00FF_FFFF, w1];
                    }
                    // The image commands carry an address, which the microcode resolves through
                    // the segment table before sending it on.
                    let w1 = if matches!(op, 0xFD..=0xFF) {
                        dl::resolve(segments, w1)
                    } else {
                        w1
                    };
                    if op != 0xE4 {
                        self.stream.extend([w0, w1]);
                    }
                    self.rdp_words.push(vec![w0, w1]);
                }
            } else {
                self.unsupported.other += 1;
            }
            return dl::Flow::Continue;
        };
        match g {
            Geo::Mtx => self.load_matrix(rdram, w0, dl::resolve(segments, w1)),
            Geo::PopMtx => {
                if let Some(m) = self.stack.pop() {
                    self.model = m;
                }
            }
            // The original F3DEX names the memory in the byte above the low half: 0x80 is the
            // viewport, 0x82 and 0x84 the look-at vectors, then a light every 2 from 0x86.
            Geo::MoveMem if original => match (w0 >> 16) & 0xFF {
                0x80 => self.set_viewport(rdram, dl::resolve(segments, w1)),
                index @ 0x82..=0x9C if index % 2 == 0 => {
                    let slot = match index {
                        0x84 => 0,
                        0x82 => 1,
                        _ => 2 + (index as usize - 0x86) / 2,
                    };
                    self.set_light_slot(rdram, slot, dl::resolve(segments, w1));
                }
                _ => {}
            },
            Geo::MoveMem => match w0 & 0xFF {
                8 => self.set_viewport(rdram, dl::resolve(segments, w1)),
                10 => self.set_light(
                    rdram,
                    ((w0 >> 8) & 0xFF) as usize * 8,
                    dl::resolve(segments, w1),
                ),
                _ => {}
            },
            // The original F3DEX has the index in the low byte and counts the lights as
            // `(n + 1) * 32` plus a flag bit.
            Geo::MoveWord if original => match w0 & 0xFF {
                2 => self.num_lights = ((w1 & 0x7FFF_FFFF) / 32).saturating_sub(1) as usize,
                8 => self.fog = [(w1 >> 16) as i16, w1 as i16],
                _ => {}
            },
            // Index 2 sets how many lights are on, as n * 24 (the original F3DEX counts differently).
            Geo::MoveWord => match (w0 >> 16) & 0xFF {
                2 => self.num_lights = (w1 / 24) as usize,
                8 => self.fog = [(w1 >> 16) as i16, w1 as i16],
                _ => {}
            },
            Geo::SetOtherModeL | Geo::SetOtherModeH => {
                // The command names a field of the high or low word: `len` bits at `shift`.
                let (len, shift) = if original {
                    (w0 & 0xFF, (w0 >> 8) & 0xFF)
                } else {
                    let len = (w0 & 0xFF) + 1;
                    (len, 32 - len - ((w0 >> 8) & 0xFF))
                };
                let mask = (((1u64 << len) - 1) << shift) as u32;
                let word = &mut self.om[usize::from(g == Geo::SetOtherModeL)];
                *word = (*word & !mask) | (w1 & mask);
                self.rdp_ops.push(0x2F);
                let words = vec![0xEF00_0000 | (self.om[0] & 0x00FF_FFFF), self.om[1]];
                self.stream.extend(&words);
                self.rdp_words.push(words);
            }
            // The list continues in the microcode whose data the last `G_RDPHALF_1` pointed at.
            Geo::LoadUcode => {
                let name = super::task::ucode_name_at(rdram, self.rdphalf1, (w0 & 0xFFFF) + 1);
                match super::task::OsTask::family(&name) {
                    next @ (Family::F3dex2 | Family::S2dex | Family::F3dex) => {
                        self.family = next;
                        return dl::Flow::Switch(next);
                    }
                    Family::Unknown => self.unsupported.other += 1,
                }
            }
            Geo::BgOneCycle => self.background(rdram, dl::resolve(segments, w1)),
            Geo::ObjRenderMode => {}
            // F3DEX2 `G_MODIFYVTX`: the field is in bits 16 to 23 and the vertex, doubled, below.
            // 0x10 sets the colour, 0x14 the texture coordinates (s10.5 each) and 0x18 the screen
            // position (s10.2 each). The original F3DEX numbers this command differently.
            Geo::ModifyVtx if !original => {
                let vertex = (w0 & 0xFFFF) as usize / 2;
                match ((w0 >> 16) & 0xFF, self.vertices.get_mut(vertex)) {
                    (0x10, Some(v)) => v.color = w1.to_be_bytes(),
                    (0x14, Some(v)) => v.tc = [(w1 >> 16) as i16, w1 as i16],
                    (0x18, Some(v)) => {
                        v.sx = f64::from((w1 >> 16) as i16) / 4.0;
                        v.sy = f64::from(w1 as i16) / 4.0;
                    }
                    _ => self.unsupported.other += 1,
                }
            }
            Geo::ModifyVtx | Geo::Line3d => self.unsupported.other += 1,
            Geo::RdpHalf1 => self.rdphalf1 = w1,
            Geo::RdpHalf2 => {
                if let Some(slot) = self.texrect_slot.take() {
                    let half1 = self.rdphalf1;
                    self.rdp_words[slot].extend([half1, w1]);
                    self.stream.extend(&self.rdp_words[slot]);
                }
            }
            Geo::CullDl => {
                // Skip the rest of the list when every vertex of the range is outside one plane.
                let size = if original { 40 } else { 2 };
                let (first, last) = ((w0 & 0xFFFF) as usize / size, (w1 & 0xFFFF) as usize / size);
                let outside = self
                    .vertices
                    .get(first..=last)
                    .map(|vs| vs.iter().fold(u32::MAX, |acc, v| acc & outside_bits(v)));
                if outside.is_some_and(|o| o != 0) {
                    return dl::Flow::EndList;
                }
            }
            Geo::BranchZ => {
                let v = ((w0 & 0xFFF) as usize) / 2;
                if self
                    .vertices
                    .get(v)
                    .is_some_and(|v| v.zraw <= f64::from(w1))
                {
                    return dl::Flow::Branch(self.rdphalf1);
                }
            }
            // The original F3DEX has one command to clear bits and another to set them.
            Geo::GeometryMode if original => {
                if op == 0xB6 {
                    self.mode &= !w1;
                } else {
                    self.mode |= w1;
                }
            }
            Geo::GeometryMode => self.mode = (self.mode & w0 & 0x00FF_FFFF) | w1,
            Geo::Texture => {
                self.texture_on = if original {
                    w0 & 0xFF != 0
                } else {
                    (w0 >> 1) & 0x7F != 0
                };
                self.texture_scale = [w1 >> 16, w1 & 0xFFFF];
                self.texture_tile = (w0 >> 8) & 7;
                self.texture_level = (w0 >> 11) & 7;
            }
            Geo::Vtx => self.load_vertices(rdram, w0, dl::resolve(segments, w1)),
            // The original F3DEX keeps the indices, doubled, in the bytes of the word.
            Geo::Tri1 if original => self.triangle(
                ((w1 >> 17) & 0x7F) as usize,
                ((w1 >> 9) & 0x7F) as usize,
                ((w1 >> 1) & 0x7F) as usize,
            ),
            Geo::Tri2 if original => {
                self.triangle(
                    ((w1 >> 17) & 0x7F) as usize,
                    ((w1 >> 9) & 0x7F) as usize,
                    ((w1 >> 1) & 0x7F) as usize,
                );
                self.triangle(
                    ((w0 >> 17) & 0x7F) as usize,
                    ((w0 >> 9) & 0x7F) as usize,
                    ((w0 >> 1) & 0x7F) as usize,
                );
            }
            Geo::Quad if original => self.unsupported.other += 1,
            Geo::Tri1 => self.triangle(
                ((w0 >> 17) & 0x7F) as usize,
                ((w0 >> 9) & 0x7F) as usize,
                ((w0 >> 1) & 0x7F) as usize,
            ),
            // Two triangles in one command: the microcode sends the one in the second word first.
            Geo::Tri2 | Geo::Quad => {
                self.triangle(
                    ((w1 >> 17) & 0x7F) as usize,
                    ((w1 >> 9) & 0x7F) as usize,
                    ((w1 >> 1) & 0x7F) as usize,
                );
                self.triangle(
                    ((w0 >> 17) & 0x7F) as usize,
                    ((w0 >> 9) & 0x7F) as usize,
                    ((w0 >> 1) & 0x7F) as usize,
                );
            }
            _ => {}
        }
        dl::Flow::Continue
    }

    /// Sends one RDP command the microcode builds itself (not one it forwards).
    fn emit_rdp(&mut self, words: Vec<u32>) {
        self.rdp_ops.push(((words[0] >> 24) & 0x3F) as u8);
        self.stream.extend(&words);
        self.rdp_words.push(words);
    }

    /// S2DEX `G_BG_1CYC`: draws a background image. The only shape known so far is the one
    /// Majora's Mask uses, a 320 by 240 copy at scale 1.0 (every one of its 869 in a run has it,
    /// only the source image and the mode change). The RSP sends it in 48 strips of five rows,
    /// each loaded into TMEM and drawn with a texture rectangle. Any other background stays with
    /// the emulated RSP.
    fn background(&mut self, rdram: &[u8], address: u32) {
        let w = |i: u32| rdram_word(rdram, address.wrapping_add(i * 4));
        let known = w(0) == 0x0000_0501
            && w(1) == 0x0000_0500
            && w(2) == 0x0000_03C1
            && w(3) == 0x0000_03C0
            && w(5) == 0xFFF4_0002
            && w(7) == 0x0400_0400;
        if !known {
            self.unsupported.other += 1;
            return;
        }
        let image = w(4) & 0x00FF_FFFF;
        // Two tiles for the strip, then the sizes: tile 7 loads, tile 0 draws.
        self.emit_rdp(vec![0xF510_A400, 0x2700_0000]);
        self.emit_rdp(vec![0xF510_A400, 0x0007_C1F0]);
        self.emit_rdp(vec![0x3200_0000, 0]);
        const ROWS: u32 = 5;
        const ROW_BYTES: u32 = 320 * 2;
        for strip in 0..48 {
            let top = strip * ROWS * 4;
            if strip == 47 {
                // The last strip first loads the rows around the image's edges into spare
                // parts of TMEM (the one before the first row, the first row and the last one),
                // then only four rows of its own.
                self.emit_rdp(vec![0x2800_0000, 0]);
                self.emit_rdp(vec![0xF510_A548, 0x2700_0000]);
                self.emit_rdp(vec![0xFD10_013F, image - ROW_BYTES]);
                self.emit_rdp(vec![0x2600_0000, 0]);
                self.emit_rdp(vec![0xF400_0000, 0x0751_0007]);
                self.emit_rdp(vec![0x2800_0000, 0]);
                self.emit_rdp(vec![0xF510_A598, 0x2700_0000]);
                self.emit_rdp(vec![0xFD10_013F, image]);
                self.emit_rdp(vec![0x2600_0000, 0]);
                self.emit_rdp(vec![0xF400_0000, 0x0701_0003]);
                self.emit_rdp(vec![0x2800_0000, 0]);
                self.emit_rdp(vec![0xF510_A548, 0x2700_0000]);
                self.emit_rdp(vec![0xFD10_013F, image + 240 * ROW_BYTES - ROW_BYTES]);
                self.emit_rdp(vec![0x2600_0000, 0]);
                self.emit_rdp(vec![0xF400_0000, 0x074F_0003]);
                self.emit_rdp(vec![0x2800_0000, 0]);
                self.emit_rdp(vec![0xF510_A400, 0x2700_0000]);
                self.emit_rdp(vec![0xFD10_013F, image + strip * ROWS * ROW_BYTES]);
                self.emit_rdp(vec![0x2600_0000, 0]);
                self.emit_rdp(vec![0xF400_0000, 0x0751_000F]);
            } else {
                self.emit_rdp(vec![0xFD10_013F, image + strip * ROWS * ROW_BYTES]);
                self.emit_rdp(vec![0x2600_0000, 0]);
                self.emit_rdp(vec![0xF400_0000, 0x0751_0017]);
            }
            self.emit_rdp(vec![0x2700_0000, 0]);
            self.emit_rdp(vec![
                0x2400_0000 | (0x500 << 12) | (top + ROWS * 4),
                top,
                0,
                0x0400_0400,
            ]);
        }
    }

    fn load_matrix(&mut self, rdram: &[u8], w0: u32, address: u32) {
        // The microcode flips the push bit, so a set bit means "no push" in the command. The
        // original F3DEX has the parameters in the byte above the low half, with the bits for
        // projection (1), load (2) and push (4, inverted).
        let (projection, load, push) = if self.original() {
            let p = (w0 >> 16) & 0xFF;
            (p & 1 != 0, p & 2 != 0, p & 4 == 0)
        } else {
            let params = (w0 & 0xFF) ^ 1;
            (params & 4 != 0, params & 2 != 0, params & 1 != 0)
        };
        let m = read_matrix(rdram, address);
        if projection {
            self.projection = if load { m } else { mul(&m, &self.projection) };
        } else {
            if push {
                self.stack.push(self.model);
            }
            self.model = if load { m } else { mul(&m, &self.model) };
        }
    }

    fn set_viewport(&mut self, rdram: &[u8], address: u32) {
        let h = |i: u32| {
            let w = rdram_word(rdram, address.wrapping_add(i & !3));
            f64::from(if i & 2 == 0 { w >> 16 } else { w & 0xFFFF } as u16 as i16)
        };
        self.vscale = [h(0), h(2), h(4), h(6)];
        self.vtrans = [h(8), h(10), h(12), h(14)];
    }

    /// `G_MV_LIGHT`: a light, or the ambient colour, goes to the slot its offset names. Lights are
    /// 24 bytes apart in the microcode's memory, the first two slots being for the look-at vectors.
    fn set_light(&mut self, rdram: &[u8], offset: usize, address: u32) {
        self.set_light_slot(rdram, offset / 24, address);
    }

    /// Loads the colour and direction in RDRAM into a light slot (0 and 1 are the look-at vectors).
    fn set_light_slot(&mut self, rdram: &[u8], slot: usize, address: u32) {
        let color = rdram_word(rdram, address).to_be_bytes();
        let dir = rdram_word(rdram, address.wrapping_add(8)).to_be_bytes();
        if let Some(l) = self.lights.get_mut(slot) {
            *l = (
                [color[0], color[1], color[2]],
                [dir[0] as i8, dir[1] as i8, dir[2] as i8],
            );
        }
    }

    /// The normal bytes of a vertex turned into a unit vector in view space.
    fn view_normal(&self, normal: [u8; 4]) -> [f64; 3] {
        let n = [normal[0], normal[1], normal[2]].map(|b| f64::from(b as i8) / 127.0);
        let view: [f64; 3] = std::array::from_fn(|k| (0..3).map(|j| n[j] * self.model[j][k]).sum());
        // The microcode renormalises the transformed normal, so a scaled matrix does not dim it.
        let length = view.iter().map(|v| v * v).sum::<f64>().sqrt();
        if length > 0.0 {
            view.map(|v| v / length)
        } else {
            view
        }
    }

    /// How much the (view space) normal faces each of the two look-at vectors, which sit in the
    /// first two light slots. Texture generation turns these into texture coordinates.
    fn texgen_dots(&self, normal: [u8; 4]) -> [f64; 2] {
        let view = self.view_normal(normal);
        std::array::from_fn(|axis| {
            let dir = self.lights[axis].1;
            (0..3).map(|k| view[k] * f64::from(dir[k]) / 127.0).sum()
        })
    }

    /// The colour a vertex gets with lighting on: the ambient colour plus each light's colour times
    fn lit_color(&self, normal: [u8; 4]) -> [u8; 4] {
        let view = self.view_normal(normal);
        // The ambient colour comes after the last light.
        let mut rgb = self.lights[(self.num_lights + 2).min(11)].0.map(f64::from);
        for i in 1..=self.num_lights.min(7) {
            let (color, dir) = self.lights[i + 1];
            let dot: f64 = (0..3).map(|k| view[k] * f64::from(dir[k]) / 127.0).sum();
            if dot > 0.0 {
                for (c, l) in rgb.iter_mut().zip(color) {
                    *c += f64::from(l) * dot;
                }
            }
        }
        let byte = |v: f64| v.round().clamp(0.0, 255.0) as u8;
        [byte(rgb[0]), byte(rgb[1]), byte(rgb[2]), normal[3]]
    }

    /// A vertex with its clip space position, colour and texture coordinates, put through the
    /// viewport.
    fn screen_vertex(&self, clip: [f64; 4], color: [u8; 4], tc: [i16; 2]) -> Vertex {
        let w = if clip[3] == 0.0 {
            1.0 / 65536.0
        } else {
            clip[3]
        };
        let inv = 1.0 / w;
        Vertex {
            clip,
            sx: (clip[0] * inv * self.vscale[0] + self.vtrans[0]) / 4.0,
            sy: (-clip[1] * inv * self.vscale[1] + self.vtrans[1]) / 4.0,
            sz: (clip[2] * inv * self.vscale[2] + self.vtrans[2]) / 4.0,
            zraw: clip[2] * inv * self.vscale[2] + self.vtrans[2],
            color,
            tc,
            texgen: [0.0; 2],
        }
    }

    /// The point `t` of the way from `a` to `b`, with the colour and texture coordinates blended.
    fn blend_vertex(&self, a: &Vertex, b: &Vertex, t: f64) -> Vertex {
        let mix = |x: f64, y: f64| x + (y - x) * t;
        let clip = std::array::from_fn(|i| mix(a.clip[i], b.clip[i]));
        let color = std::array::from_fn(|i| {
            mix(f64::from(a.color[i]), f64::from(b.color[i]))
                .round()
                .clamp(0.0, 255.0) as u8
        });
        let tc =
            std::array::from_fn(|i| mix(f64::from(a.tc[i]), f64::from(b.tc[i])).round() as i16);
        let mut v = self.screen_vertex(clip, color, tc);
        v.texgen = std::array::from_fn(|i| mix(a.texgen[i], b.texgen[i]));
        v
    }

    /// Clips a polygon against one plane, keeping what has a distance of zero or more from it.
    fn clip_polygon(&self, poly: &[Vertex], distance: impl Fn(&Vertex) -> f64) -> Vec<Vertex> {
        let mut out = Vec::with_capacity(poly.len() + 1);
        for (i, a) in poly.iter().enumerate() {
            let b = &poly[(i + 1) % poly.len()];
            let (da, db) = (distance(a), distance(b));
            if da >= 0.0 {
                out.push(*a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                out.push(self.blend_vertex(a, b, da / (da - db)));
            }
        }
        out
    }

    /// A triangle that crosses the near or far plane becomes a polygon of up to five vertices, sent
    /// as a fan of triangles.
    fn clip_triangle(&mut self, verts: [Vertex; 3]) {
        // Clip space z is between -w and w, so the distances are z + w and w - z.
        let near = |v: &Vertex| v.clip[2] + v.clip[3];
        let far = |v: &Vertex| v.clip[3] - v.clip[2];
        // The original F3DEX has no guard band, so the sides of the view cut triangles too.
        let mut poly = verts.to_vec();
        if self.original() {
            poly = self.clip_polygon(&poly, |v| v.clip[0] + v.clip[3]);
            poly = self.clip_polygon(&poly, |v| v.clip[3] - v.clip[0]);
            poly = self.clip_polygon(&poly, |v| v.clip[1] + v.clip[3]);
            poly = self.clip_polygon(&poly, |v| v.clip[3] - v.clip[1]);
        }
        let poly = self.clip_polygon(&poly, near);
        let poly = self.clip_polygon(&poly, far);
        self.triangles.push(Tri::Clipped);
        if poly.len() < 3 {
            self.triangles.push(Tri::Culled);
            return;
        }
        for i in 1..poly.len() - 1 {
            self.emit_triangle(poly[0], poly[i], poly[i + 1]);
        }
    }

    fn load_vertices(&mut self, rdram: &[u8], w0: u32, address: u32) {
        let (n, first) = if self.original() {
            // Count in bits 10 to 15 and the first slot, doubled, in bits 16 to 23.
            (((w0 >> 10) & 0x3F) as usize, ((w0 >> 17) & 0x7F) as usize)
        } else {
            let n = ((w0 >> 12) & 0xFF) as usize;
            ((n), (((w0 >> 1) & 0x7F) as usize).wrapping_sub(n))
        };
        let mvp = mul(&self.model, &self.projection);
        for i in 0..n {
            let at = address.wrapping_add(i as u32 * 16);
            let w_a = rdram_word(rdram, at);
            let w_b = rdram_word(rdram, at + 4);
            let p = [
                f64::from((w_a >> 16) as u16 as i16),
                f64::from(w_a as u16 as i16),
                f64::from((w_b >> 16) as u16 as i16),
                1.0,
            ];
            let clip: [f64; 4] = std::array::from_fn(|c| (0..4).map(|k| p[k] * mvp[k][c]).sum());
            let w = if clip[3] == 0.0 {
                1.0 / 65536.0
            } else {
                clip[3]
            };
            let inv = 1.0 / w;
            let mut color = if self.mode & G_LIGHTING != 0 {
                self.lit_color(rdram_word(rdram, at + 12).to_be_bytes())
            } else {
                rdram_word(rdram, at + 12).to_be_bytes()
            };
            // With fog on, the alpha is the fog factor: the depth in -1 to 1 times the multiplier
            // plus the offset, clamped to a byte.
            if self.mode & G_FOG != 0 {
                let ndc_z = clip[2] * inv;
                let fog = ndc_z * f64::from(self.fog[0]) + f64::from(self.fog[1]);
                color[3] = fog.round().clamp(0.0, 255.0) as u8;
            }
            let tc = [
                (rdram_word(rdram, at + 8) >> 16) as u16 as i16,
                rdram_word(rdram, at + 8) as u16 as i16,
            ];
            let mut v = self.screen_vertex(clip, color, tc);
            if self.texgen_on() {
                v.texgen = self.texgen_dots(rdram_word(rdram, at + 12).to_be_bytes());
            }
            if let Some(slot) = self.vertices.get_mut(first.wrapping_add(i)) {
                *slot = v;
            }
        }
    }

    fn triangle(&mut self, a: usize, b: usize, c: usize) {
        let (Some(va), Some(vb), Some(vc)) = (
            self.vertices.get(a).copied(),
            self.vertices.get(b).copied(),
            self.vertices.get(c).copied(),
        ) else {
            return;
        };
        let (oa, ob, oc) = (outside_bits(&va), outside_bits(&vb), outside_bits(&vc));
        if oa & ob & oc != 0 {
            self.triangles.push(Tri::Culled);
            return;
        }
        // Only the near and far planes force a clip. Vertices a little outside the sides stay in a
        // guard band the RDP's scissor handles, so the triangle is sent as it is.
        let planes = if self.original() { 63 } else { 16 | 32 };
        if (oa | ob | oc) & planes != 0
            || va.clip[3] <= 0.0
            || vb.clip[3] <= 0.0
            || vc.clip[3] <= 0.0
        {
            self.clip_triangle([va, vb, vc]);
            return;
        }
        self.emit_triangle(va, vb, vc);
    }

    /// Culls by facing, then builds and sends the triangle. The vertices are inside the near and far
    /// planes.
    fn emit_triangle(&mut self, va: Vertex, vb: Vertex, vc: Vertex) {
        // Facing: the sign of the screen area, which is positive for counter-clockwise on the
        // screen with y down when it points away.
        let area = (vb.sx - va.sx) * (vc.sy - va.sy) - (vc.sx - va.sx) * (vb.sy - va.sy);
        let back = area > 0.0;
        let (cull_front, cull_back) = self.cull_bits();
        if (back && self.mode & cull_back != 0) || (!back && self.mode & cull_front != 0) {
            self.triangles.push(Tri::Culled);
            return;
        }
        let mut ys = [va.sy, vb.sy, vc.sy].map(super::setup::quant);
        ys.sort_unstable();
        let shaded = self.mode & G_SHADE != 0;
        // With lighting on the colour was worked out from the normal when the vertex was loaded.
        let colors = shaded.then(|| [va, vb, vc].map(|v| v.color.map(f64::from)));
        let words = super::setup::triangle_words(
            [(va.sx, va.sy), (vb.sx, vb.sy), (vc.sx, vc.sy)],
            colors,
            0,
        );
        // A triangle with no height is not drawn by the RDP, so there is nothing to send.
        let Some(words) = words else {
            self.triangles.push(Tri::Culled);
            return;
        };
        let (edges, shade) = (words.edges, words.shade);
        let linear = self.mode & G_TEXTURE_GEN_LINEAR != 0;
        let texture = (self.texture_on)
            .then(|| {
                let tg = self.texgen_on();
                let texel = |k: usize| {
                    [va, vb, vc].map(|v| {
                        if tg && linear {
                            linear_texel(v.texgen[k])
                        } else if tg {
                            TEXGEN_SLOPE * v.texgen[k] + TEXGEN_OFFSET
                        } else {
                            f64::from(v.tc[k]) * f64::from(self.texture_scale[k]) / 65536.0 / 32.0
                        }
                    })
                };
                super::setup::texture_block(
                    [(va.sx, va.sy), (vb.sx, vb.sy), (vc.sx, vc.sy)],
                    [texel(0), texel(1)],
                    [va.clip[3], vb.clip[3], vc.clip[3]],
                )
            })
            .flatten();
        let depth = (self.mode & G_ZBUFFER != 0)
            .then(|| {
                super::setup::depth_block(
                    [(va.sx, va.sy), (vb.sx, vb.sy), (vc.sx, vc.sy)],
                    [va.zraw, vb.zraw, vc.zraw],
                )
            })
            .flatten();
        let op = 0x08
            | (u8::from(shaded) << 2)
            | (u8::from(self.texture_on) << 1)
            | u8::from(self.mode & G_ZBUFFER != 0);
        self.triangles.push(Tri::Drawn {
            yh: ys[0],
            ym: ys[1],
            yl: ys[2],
            op,
            edges,
            shade,
            texture,
            depth,
            attrs: Attrs {
                pos: [(va.sx, va.sy), (vb.sx, vb.sy), (vc.sx, vc.sy)],
                s: [va, vb, vc]
                    .map(|v| f64::from(v.tc[0]) * f64::from(self.texture_scale[0]) / 65536.0),
                t: [va, vb, vc]
                    .map(|v| f64::from(v.tc[1]) * f64::from(self.texture_scale[1]) / 65536.0),
                w: [va.clip[3], vb.clip[3], vc.clip[3]],
                z: [va.zraw, vb.zraw, vc.zraw],
                mode: self.mode,
            },
        });
        // The command as the RDP receives it: the edges, then the blocks the opcode asks for.
        let blocks_ok = (op & 4 == 0 || shade.is_some())
            && (op & 2 == 0 || texture.is_some())
            && (op & 1 == 0 || depth.is_some());
        if !blocks_ok {
            // Lighting and texture generation are counted already; anything else is new.
            let lit = self.mode & G_LIGHTING != 0;
            let texgen = self.texgen_on();
            if (op & 4 != 0 && shade.is_none() && !lit)
                || (op & 2 != 0 && texture.is_none() && !texgen)
                || (op & 1 != 0 && depth.is_none())
            {
                self.unsupported.other += 1;
            }
        } else {
            let mut head = edges;
            head[0] = (head[0] & 0x00FF_FFFF)
                | ((0xC0 | u32::from(op)) << 24)
                | (((self.texture_level << 3) | self.texture_tile) << 16);
            self.stream.extend(head);
            if let Some(block) = shade {
                self.stream.extend(block);
            }
            if let Some(block) = texture {
                self.stream.extend(block);
            }
            if let Some(block) = depth {
                self.stream.extend(block);
            }
        }
    }
}

/// Features a task used that the high level code does not build yet. A task with none of them
/// could be run entirely by it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unsupported {
    /// Triangles drawn with lighting on, whose colour comes from normals and lights.
    pub lit: u32,
    /// Textured triangles that use texture generation.
    pub texgen: u32,
    /// Triangles drawn with fog on.
    pub fog: u32,
    /// Triangles partly outside the near or far plane, which the RSP clips into others.
    pub clipped: u32,
    /// Commands that change the microcode or that this code does not know.
    pub other: u32,
}

impl Unsupported {
    /// True when nothing unsupported was used.
    pub fn none(&self) -> bool {
        *self == Self::default()
    }
}

/// What running a display list through the geometry code produced.
pub struct Run {
    /// What the task used that is not built yet.
    pub unsupported: Unsupported,
    /// What each triangle command did.
    pub triangles: Vec<Tri>,
    /// The non-triangle RDP opcodes, in order.
    pub rdp_ops: Vec<u8>,
    pub rdp_words: Vec<Vec<u32>>,
    /// Every command for the RDP, in order.
    pub stream: Vec<u32>,
}

/// Runs the display list at `start` (a microcode of the given family).
pub fn run(rdram: &[u8], family: Family, start: u32) -> Run {
    let mut gfx = Gfx::new(family);
    let mut stats = dl::Stats::default();
    dl::walk_with(
        rdram,
        family,
        start,
        &mut stats,
        &mut |op, w0, w1, segments| gfx.command(rdram, op, w0, w1, segments),
    );
    Run {
        unsupported: gfx.unsupported,
        triangles: gfx.triangles,
        rdp_ops: gfx.rdp_ops,
        rdp_words: gfx.rdp_words,
        stream: gfx.stream,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(m: &mut [u8], at: usize, w: u32) {
        m[at..at + 4].copy_from_slice(&w.to_ne_bytes());
    }

    #[test]
    fn reads_the_integer_and_fraction_halves_of_a_matrix() {
        let mut ram = vec![0u8; 0x200];
        // Element (0,0) = 2.5 and element (0,1) = -1.25: integers 2 and -2, fractions 0x8000, 0xC000.
        put(&mut ram, 0x100, (2u32 << 16) | 0xFFFE);
        put(&mut ram, 0x100 + 32, (0x8000u32 << 16) | 0xC000);
        let m = read_matrix(&ram, 0x100);
        assert_eq!(m[0][0], 2.5);
        assert_eq!(m[0][1], -2.0 + 0.75);
    }

    #[test]
    fn matrices_multiply_in_row_vector_order() {
        let mut a = IDENTITY;
        a[3][0] = 5.0; // translate x by 5
        let mut b = IDENTITY;
        b[0][0] = 2.0; // scale x by 2
        // Translate first, then scale: x = (0 + 5) * 2.
        let m = mul(&a, &b);
        assert_eq!(m[3][0], 10.0);
    }

    #[test]
    fn a_vertex_goes_through_the_viewport() {
        let mut ram = vec![0u8; 0x400];
        // Vertex at (0, 0, 0): x,y then z,flag.
        put(&mut ram, 0x200, 0);
        put(&mut ram, 0x204, 0);
        let mut gfx = Gfx::default();
        // 320 x 240 viewport: scale 640, 480 and translate 640, 480 in quarter pixels.
        gfx.command(&ram, 0x01, (1 << 12) | (1 << 1), 0x200, &[0; 16]);
        let v = gfx.vertices[0];
        assert_eq!(v.sx, 160.0);
        assert_eq!(v.sy, 120.0);
    }

    /// The original F3DEX (1.xx) with the commands laid out as the Banjo-Kazooie lists show them.
    fn original() -> Gfx {
        Gfx::new(Family::F3dex)
    }

    #[test]
    fn original_vertices_have_the_count_in_bits_10_to_15_and_the_slot_doubled() {
        let mut ram = vec![0u8; 0x400];
        put(&mut ram, 0x200, 0);
        put(&mut ram, 0x204, 0);
        let mut gfx = original();
        // 040071BF: 28 vertices (the length field is 28 * 16 - 1) loaded at slot 0.
        // Here two vertices at slot 3, so the count is 2 and the slot byte is 6.
        gfx.command(
            &ram,
            0x04,
            (6 << 16) | (2 << 10) | (2 * 16 - 1),
            0x200,
            &[0; 16],
        );
        assert_eq!(gfx.vertices[3].sx, 160.0);
        assert_eq!(gfx.vertices[4].sx, 160.0);
        // Slot 2 was not touched, so it is still the default vertex.
        assert_eq!(gfx.vertices[2].sx, 0.0);
    }

    #[test]
    fn original_matrix_parameters_come_from_the_byte_above_the_low_half() {
        // 01030040: projection (1) and load (2), no push. 01060040 would be model view with load.
        let mut ram = vec![0u8; 0x200];
        put(&mut ram, 0x100, 3u32 << 16);
        let mut gfx = original();
        gfx.command(&ram, 0x01, 0x0103_0040, 0x100, &[0; 16]);
        assert_eq!(gfx.projection[0][0], 3.0);
        assert_eq!(gfx.model[0][0], 1.0);
        // 01060040: the push bit (4) is inverted, so it is clear to mean push: here it is set, so
        // the model view is loaded without a push.
        gfx.command(&ram, 0x01, 0x0106_0040, 0x100, &[0; 16]);
        assert_eq!(gfx.model[0][0], 3.0);
        assert!(gfx.stack.is_empty());
        // 01020040 has the push bit clear: the previous model view goes on the stack.
        gfx.command(&ram, 0x01, 0x0102_0040, 0x100, &[0; 16]);
        assert_eq!(gfx.stack.len(), 1);
    }

    #[test]
    fn original_geometry_mode_has_a_clear_and_a_set_command() {
        let mut gfx = original();
        gfx.command(&[], 0xB7, 0xB700_0000, 0x0000_2204, &[0; 16]);
        assert_eq!(gfx.mode, 0x2204);
        // G_CLEARGEOMETRYMODE clears the bits of its second word.
        gfx.command(&[], 0xB6, 0xB600_0000, 0x0000_2000, &[0; 16]);
        assert_eq!(gfx.mode, 0x0204);
        // Face culling lives in bits 0x1000 (front) and 0x2000 (back) here.
        assert_eq!(gfx.cull_bits(), (0x1000, 0x2000));
    }

    #[test]
    fn original_texture_generation_needs_the_generation_bit_not_only_the_linear_one() {
        let mut gfx = original();
        // Banjo-Kazooie leaves G_TEXTURE_GEN_LINEAR set while texture generation is off.
        gfx.mode = G_TEXTURE_GEN_LINEAR | G_SHADE;
        assert!(!gfx.texgen_on());
        gfx.mode |= G_TEXTURE_GEN;
        assert!(gfx.texgen_on());
        // F3DEX2 keeps treating either bit as texture generation.
        let mut ex2 = Gfx::default();
        ex2.mode = G_TEXTURE_GEN_LINEAR;
        assert!(ex2.texgen_on());
    }

    #[test]
    fn original_other_modes_use_a_shift_and_a_length_as_they_are() {
        let mut gfx = original();
        // B900031D 0F0A4030: 29 bits from bit 3 of the low word.
        gfx.command(&[], 0xB9, 0xB900_031D, 0x0F0A_4030, &[0; 16]);
        assert_eq!(gfx.om[1], 0x0F0A_4030 & (((1u64 << 29) - 1) << 3) as u32);
        // BA001701 sets one bit, 23, of the high word.
        gfx.command(&[], 0xBA, 0xBA00_1701, 0x0080_0000, &[0; 16]);
        assert_eq!(gfx.om[0] & 0x0080_0000, 0x0080_0000);
    }

    #[test]
    fn original_triangles_have_their_indices_doubled_in_the_bytes_of_the_words() {
        let mut gfx = original();
        for (i, y) in [0.0, 10.0, 20.0, 30.0, 40.0, 50.0].into_iter().enumerate() {
            gfx.vertices[i] = Vertex {
                clip: [0.0, 0.0, 0.0, 1.0],
                sx: (i % 3) as f64 * 10.0,
                sy: y,
                ..Vertex::default()
            };
        }
        // G_TRI1: BF000000 00 04 02 00 would be (2, 1, 0); here (0, 1, 2).
        gfx.command(&[], 0xBF, 0xBF00_0000, 0x0000_0204, &[0; 16]);
        assert!(matches!(gfx.triangles[0], Tri::Drawn { yh: 0, .. }));
        // G_TRI2: B1 00 02 04 | 00 06 08 0A: (0, 1, 2) and (3, 4, 5), the second word first.
        gfx.triangles.clear();
        gfx.command(&[], 0xB1, 0xB100_0204, 0x0006_080A, &[0; 16]);
        let tops: Vec<i32> = gfx
            .triangles
            .iter()
            .filter_map(|t| match t {
                Tri::Drawn { yh, .. } => Some(*yh),
                _ => None,
            })
            .collect();
        assert_eq!(tops, vec![120, 0]);
    }

    #[test]
    fn the_original_clips_against_the_sides_too() {
        let mut gfx = original();
        // One vertex is far to the right of the view, two are inside: the RSP cuts the triangle.
        for (i, (x, y)) in [(0.0, 0.0), (0.5, 0.5), (5.0, 0.0)].into_iter().enumerate() {
            gfx.vertices[i] = Vertex {
                clip: [x, y, 0.0, 1.0],
                sx: x * 100.0,
                sy: y * 100.0 + 100.0,
                ..Vertex::default()
            };
        }
        gfx.command(&[], 0xBF, 0xBF00_0000, 0x0000_0204, &[0; 16]);
        assert!(gfx.triangles.iter().any(|t| matches!(t, Tri::Clipped)));
        // F3DEX2 leaves the sides to the guard band of the RDP.
        let mut ex2 = Gfx::default();
        ex2.vertices[..3].copy_from_slice(&gfx.vertices[..3]);
        ex2.command(
            &[],
            0x05,
            0x0500_0000 | (0 << 17) | (1 << 9) | (2 << 1),
            0,
            &[0; 16],
        );
        assert!(!ex2.triangles.iter().any(|t| matches!(t, Tri::Clipped)));
    }

    /// An RDRAM image with a microcode data segment at 0x100 carrying this version string.
    fn ram_with_ucode(name: &str) -> Vec<u8> {
        let mut ram = vec![0u8; 0x1000];
        for (i, chunk) in name.as_bytes().chunks(4).enumerate() {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            put(&mut ram, 0x100 + i * 4, u32::from_be_bytes(b));
        }
        ram
    }

    #[test]
    fn load_ucode_switches_the_family_named_by_the_data_segment() {
        let ram = ram_with_ucode("RSP Gfx ucode S2DEX       fifo 2.08  Yoshitaka Yasumoto");
        let mut gfx = Gfx::default();
        // G_RDPHALF_1 carries the data address (a KSEG0 address works too), G_LOAD_UCODE the rest.
        gfx.command(&ram, 0xE1, 0xE100_0000, 0x8000_0100, &[0; 16]);
        let flow = gfx.command(&ram, 0xDD, 0xDD00_07FF, 0x801D_99F0, &[0; 16]);
        assert_eq!(flow, dl::Flow::Switch(Family::S2dex));
        // And back to the geometry microcode.
        let ram = ram_with_ucode("RSP Gfx ucode F3DZEX.NoN  fifo 2.08I Yoshitaka Yasumoto");
        gfx.command(&ram, 0xE1, 0xE100_0000, 0x0000_0100, &[0; 16]);
        let flow = gfx.command(&ram, 0xDD, 0xDD00_07FF, 0x801D_99F0, &[0; 16]);
        assert_eq!(flow, dl::Flow::Switch(Family::F3dex2));
        // A microcode without a version string is not one the code knows.
        let ram = vec![0u8; 0x1000];
        let flow = gfx.command(&ram, 0xDD, 0xDD00_07FF, 0x801D_99F0, &[0; 16]);
        assert_eq!(flow, dl::Flow::Continue);
        assert_eq!(gfx.unsupported.other, 1);
    }

    /// An RDRAM image with a background structure at 0x200 and its words.
    fn ram_with_background(words: [u32; 8]) -> Vec<u8> {
        let mut ram = vec![0u8; 0x400];
        for (i, w) in words.into_iter().enumerate() {
            put(&mut ram, 0x200 + i * 4, w);
        }
        ram
    }

    const KNOWN_BACKGROUND: [u32; 8] = [
        0x0000_0501,
        0x0000_0500,
        0x0000_03C1,
        0x0000_03C0,
        0x807D_A800,
        0xFFF4_0002,
        0,
        0x0400_0400,
    ];

    #[test]
    fn the_known_background_is_sent_as_48_strips_with_a_special_last_one() {
        let ram = ram_with_background(KNOWN_BACKGROUND);
        let mut gfx = Gfx::new(Family::S2dex);
        gfx.command(&ram, 0x09, 0x0900_0000, 0x8000_0200, &[0; 16]);
        assert!(gfx.unsupported.none());
        // Three setup commands, 47 plain strips of five, and the last strip's 22.
        assert_eq!(gfx.rdp_words.len(), 3 + 47 * 5 + 22);
        // The first strip loads from the image and draws the first five rows.
        assert_eq!(gfx.rdp_words[3], vec![0xFD10_013F, 0x007D_A800]);
        assert_eq!(gfx.rdp_words[7], vec![0x2450_0014, 0, 0, 0x0400_0400]);
        // The second one starts 5 rows (3200 bytes) further, and draws the next five.
        assert_eq!(gfx.rdp_words[8], vec![0xFD10_013F, 0x007D_A800 + 3200]);
        assert_eq!(gfx.rdp_words[12], vec![0x2450_0028, 0x14, 0, 0x0400_0400]);
        // The last command is the last strip's rectangle, ending at row 240.
        let last = gfx.rdp_words.last().unwrap();
        assert_eq!(last, &vec![0x2450_03C0, 0x3AC, 0, 0x0400_0400]);
        // The stream carries every word, in order.
        let total: usize = gfx.rdp_words.iter().map(Vec::len).sum();
        assert_eq!(gfx.stream.len(), total);
    }

    #[test]
    fn a_background_of_another_shape_stays_with_the_emulated_rsp() {
        let mut other = KNOWN_BACKGROUND;
        other[7] = 0x0800_0800; // scaled
        let ram = ram_with_background(other);
        let mut gfx = Gfx::new(Family::S2dex);
        gfx.command(&ram, 0x09, 0x0900_0000, 0x8000_0200, &[0; 16]);
        assert_eq!(gfx.unsupported.other, 1);
        assert!(gfx.rdp_words.is_empty());
    }

    #[test]
    fn modify_vertex_sets_the_texture_coordinates_the_colour_and_the_screen_position() {
        let mut gfx = Gfx::default();
        gfx.vertices[2] = Vertex {
            sx: 1.0,
            sy: 2.0,
            color: [1, 2, 3, 4],
            tc: [5, 6],
            ..Vertex::default()
        };
        // 02140004 01DC0100: field 0x14 (texture) of vertex 2 (stored doubled, so 4).
        gfx.command(&[], 0x02, 0x0214_0004, 0x01DC_0100, &[0; 16]);
        assert_eq!(gfx.vertices[2].tc, [0x01DC, 0x0100]);
        // 0x10 is the colour, bytes in order.
        gfx.command(&[], 0x02, 0x0210_0004, 0x1122_3344, &[0; 16]);
        assert_eq!(gfx.vertices[2].color, [0x11, 0x22, 0x33, 0x44]);
        // 0x18 is the screen position in quarter pixels.
        gfx.command(&[], 0x02, 0x0218_0004, 0x0140_00F0, &[0; 16]);
        assert_eq!((gfx.vertices[2].sx, gfx.vertices[2].sy), (80.0, 60.0));
        assert!(gfx.unsupported.none());
        // A field that is not known stays with the emulated RSP.
        gfx.command(&[], 0x02, 0x021C_0004, 0, &[0; 16]);
        assert_eq!(gfx.unsupported.other, 1);
    }

    #[test]
    fn matrix_parameters_come_from_the_low_byte() {
        // da380003 loads the model view (3 ^ 1 = 2), da380007 loads the projection (7 ^ 1 = 6).
        let mut ram = vec![0u8; 0x200];
        put(&mut ram, 0x100, 3u32 << 16); // element (0,0) = 3
        let mut gfx = Gfx::default();
        gfx.command(&ram, 0xDA, 0xDA38_0003, 0x100, &[0; 16]);
        assert_eq!(gfx.model[0][0], 3.0);
        assert_eq!(gfx.projection[0][0], 1.0);
        gfx.command(&ram, 0xDA, 0xDA38_0007, 0x100, &[0; 16]);
        assert_eq!(gfx.projection[0][0], 3.0);
    }

    #[test]
    fn the_second_triangle_of_a_pair_is_sent_first() {
        let mut gfx = Gfx::default();
        // Two triangles with different Y: the one in the second word must come out first.
        let tri = |ys: [f64; 3]| {
            [0, 1, 2]
                .into_iter()
                .map(|i| Vertex {
                    clip: [0.0, 0.0, 0.0, 1.0],
                    sx: f64::from(i as u8) * 10.0,
                    sy: ys[i],
                    ..Vertex::default()
                })
                .collect::<Vec<_>>()
        };
        for (i, v) in tri([10.0, 20.0, 30.0]).into_iter().enumerate() {
            gfx.vertices[i] = v;
        }
        for (i, v) in tri([40.0, 50.0, 60.0]).into_iter().enumerate() {
            gfx.vertices[3 + i] = v;
        }
        // Triangle (0,1,2) in w0 and (3,4,5) in w1; indices are stored doubled.
        let w0 = (0 << 16) | (2 << 8) | 4;
        let w1 = (6 << 16) | (8 << 8) | 10;
        gfx.command(&[], 0x06, w0, w1, &[0; 16]);
        let firsts: Vec<i32> = gfx
            .triangles
            .iter()
            .filter_map(|t| {
                if let Tri::Drawn { yh, .. } = t {
                    Some(*yh)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(firsts, vec![160, 40]);
    }

    #[test]
    fn culling_a_list_ends_it_when_every_vertex_is_outside_one_plane() {
        let mut gfx = Gfx::default();
        for i in 0..3 {
            gfx.vertices[i] = Vertex {
                clip: [5.0 + i as f64, 0.0, 0.0, 1.0],
                ..Vertex::default()
            };
        }
        // G_CULLDL over vertices 0 to 2 (stored doubled).
        assert_eq!(gfx.command(&[], 0x03, 0, 4, &[0; 16]), dl::Flow::EndList);
        gfx.vertices[1].clip[0] = 0.0; // one vertex is inside now
        assert_eq!(gfx.command(&[], 0x03, 0, 4, &[0; 16]), dl::Flow::Continue);
    }

    #[test]
    fn set_other_modes_builds_on_the_microcode_start_state() {
        let mut gfx = Gfx::default();
        // G_SETOTHERMODE_H of 2 bits at shift 20 (the cycle type) set to 1.
        let w0 = (0xE3 << 24) | (10 << 8) | 1;
        gfx.command(&[], 0xE3, w0, 1 << 20, &[0; 16]);
        // The start state is 0xEF080CFF, so the new word keeps its low bits.
        assert_eq!(gfx.rdp_words.last().unwrap(), &vec![0xEF18_0CFF, 0]);
        // G_SETOTHERMODE_L of 3 bits at shift 0 set to 5 changes only the low word.
        let w0 = (0xE2 << 24) | (29 << 8) | 2;
        gfx.command(&[], 0xE2, w0, 5, &[0; 16]);
        assert_eq!(gfx.rdp_words.last().unwrap(), &vec![0xEF18_0CFF, 5]);
    }

    #[test]
    fn image_addresses_are_resolved_through_the_segment_table() {
        let mut gfx = Gfx::default();
        let mut segments = [0u32; 16];
        segments[2] = 0x0010_0000;
        // SET_TEXTURE_IMAGE (0xFD) with an address in segment 2.
        gfx.command(&[], 0xFD, 0xFD10_0000, 0x0200_0040, &segments);
        assert_eq!(
            gfx.rdp_words.last().unwrap(),
            &vec![0xFD10_0000, 0x0010_0040]
        );
        // A command that carries no address is sent as it is.
        gfx.command(&[], 0xE7, 0xE700_0000, 0, &segments);
        assert_eq!(gfx.rdp_words.last().unwrap(), &vec![0xE700_0000, 0]);
    }

    #[test]
    fn a_texture_rectangle_takes_its_two_halves() {
        let mut gfx = Gfx::default();
        let z = [0u32; 16];
        gfx.command(&[], 0xE4, 0xE400_0001, 0x0000_0002, &z);
        gfx.command(&[], 0xE1, 0xE100_0000, 0xAAAA_0001, &z);
        gfx.command(&[], 0xF1, 0xF100_0000, 0xBBBB_0002, &z);
        assert_eq!(
            gfx.rdp_words,
            vec![vec![0xE400_0001, 2, 0xAAAA_0001, 0xBBBB_0002]]
        );
    }

    /// A RAM image with one light, one vertex and nothing else, and a `Gfx` that has loaded the
    /// light, the light count, the geometry mode, and then the vertex.
    fn lit_vertex(normal: [u8; 4], mode: u32, z: i16, fog: Option<(i16, i16)>) -> Vertex {
        let mut ram = vec![0u8; 0x400];
        // Light 1 at 0x100: red, pointing along +z. The ambient colour at 0x140.
        put(&mut ram, 0x100, 0xFF00_0000);
        put(&mut ram, 0x108, 0x0000_7F00);
        put(&mut ram, 0x140, 0x0A14_1E00);
        // The vertex at 0x200: x = 0, y = 0, z, flag 0, no texture, then the normal bytes.
        put(&mut ram, 0x200, 0);
        put(&mut ram, 0x204, u32::from(z as u16) << 16);
        put(&mut ram, 0x20C, u32::from_be_bytes(normal));
        let mut gfx = Gfx::default();
        let none = [0u32; 16];
        // One light: G_MW_NUMLIGHT (index 2) is n * 24.
        gfx.command(&ram, 0xDB, 0xDB02_0000, 24, &none);
        // G_MV_LIGHT at slot 2 (offset 48) and the ambient colour at slot 3 (offset 72).
        gfx.command(&ram, 0xDC, (0xDC << 24) | (6 << 8) | 10, 0x100, &none);
        gfx.command(&ram, 0xDC, (0xDC << 24) | (9 << 8) | 10, 0x140, &none);
        if let Some((fm, fo)) = fog {
            gfx.command(
                &ram,
                0xDB,
                0xDB08_0000,
                (u32::from(fm as u16) << 16) | u32::from(fo as u16),
                &none,
            );
        }
        gfx.command(&ram, 0xD9, 0xD9FF_FFFF, mode, &none);
        gfx.command(&ram, 0x01, (1 << 12) | (1 << 1), 0x200, &none);
        gfx.vertices[0]
    }

    #[test]
    fn a_vertex_facing_the_light_is_lit_and_one_facing_away_gets_only_the_ambient() {
        // The normal (0, 0, 127) faces the light direction (0, 0, 127): full red on top of the
        // ambient colour (10, 20, 30), clamped to a byte. The alpha is the normal's fourth byte.
        let facing = lit_vertex([0, 0, 127, 200], G_LIGHTING, 0, None);
        assert_eq!(facing.color, [255, 20, 30, 200]);
        // The opposite normal gets no light, only the ambient.
        let away = lit_vertex([0, 0, 0x81, 200], G_LIGHTING, 0, None);
        assert_eq!(away.color, [10, 20, 30, 200]);
    }

    #[test]
    fn a_scaled_matrix_does_not_dim_the_light() {
        // The microcode renormalises the transformed normal.
        let mut ram = vec![0u8; 0x400];
        put(&mut ram, 0x100, 0xFF00_0000);
        put(&mut ram, 0x108, 0x0000_7F00);
        let mut gfx = Gfx::default();
        gfx.model = [
            [0.1, 0.0, 0.0, 0.0],
            [0.0, 0.1, 0.0, 0.0],
            [0.0, 0.0, 0.1, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let none = [0u32; 16];
        gfx.command(&ram, 0xDB, 0xDB02_0000, 24, &none);
        gfx.command(&ram, 0xDC, (0xDC << 24) | (6 << 8) | 10, 0x100, &none);
        let c = gfx.lit_color([0, 0, 127, 255]);
        assert_eq!(
            c[0], 255,
            "a 0.1 scale must not turn the light down to a tenth"
        );
    }

    #[test]
    fn fog_replaces_the_alpha_with_a_factor_of_the_depth() {
        // fm = 512 and fo = -256: depth 1 gives 256, clamped to 255, and depth 0 gives -256, to 0.
        let near = lit_vertex([0, 0, 0, 77], G_FOG, 0, Some((512, -256)));
        assert_eq!(near.color[3], 0);
        let far = lit_vertex([0, 0, 0, 77], G_FOG, 1, Some((512, -256)));
        assert_eq!(far.color[3], 255);
        // Without the fog bit the alpha is left alone.
        let plain = lit_vertex([0, 0, 0, 77], 0, 1, Some((512, -256)));
        assert_eq!(plain.color[3], 77);
    }

    /// Loads three vertices given in clip space and runs the triangle command on them.
    fn clip_case(clips: [[f64; 4]; 3]) -> Gfx {
        let mut gfx = Gfx::default();
        for (i, c) in clips.iter().enumerate() {
            gfx.vertices[i] = gfx.screen_vertex(*c, [255; 4], [0; 2]);
        }
        gfx.triangle(0, 1, 2);
        gfx
    }

    #[test]
    fn a_triangle_with_a_vertex_behind_the_near_plane_becomes_two() {
        // C is at z = -3 with w = 1, behind the near plane z = -w. The part in front is a
        // quadrilateral: the two vertices inside and the two points on the plane.
        let gfx = clip_case([
            [0.0, 0.0, 0.0, 1.0],
            [0.5, 0.0, 0.0, 1.0],
            [0.0, 0.5, -3.0, 1.0],
        ]);
        let drawn = gfx
            .triangles
            .iter()
            .filter(|t| matches!(t, Tri::Drawn { .. }))
            .count();
        assert_eq!(
            drawn, 2,
            "a quadrilateral is sent as two triangles: {:?}",
            gfx.triangles
        );
        assert_eq!(
            gfx.triangles[0],
            Tri::Clipped,
            "marked, so the check can allow for the extras"
        );
        assert_eq!(
            gfx.stream.len(),
            16,
            "two triangles of eight edge words each"
        );
        assert!(
            gfx.unsupported.none(),
            "clipping is no longer a reason to leave the task"
        );
    }

    #[test]
    fn a_vertex_beyond_the_far_plane_is_clipped_too() {
        let gfx = clip_case([
            [0.0, 0.0, 0.0, 1.0],
            [0.5, 0.0, 0.0, 1.0],
            [0.0, 0.5, 3.0, 1.0],
        ]);
        let drawn = gfx
            .triangles
            .iter()
            .filter(|t| matches!(t, Tri::Drawn { .. }))
            .count();
        assert_eq!(drawn, 2);
    }

    #[test]
    fn a_triangle_wholly_behind_the_near_plane_is_dropped() {
        let gfx = clip_case([
            [0.0, 0.0, -3.0, 1.0],
            [0.5, 0.0, -2.0, 1.0],
            [0.0, 0.5, -4.0, 1.0],
        ]);
        assert_eq!(gfx.triangles, vec![Tri::Culled]);
        assert!(gfx.stream.is_empty());
    }

    #[test]
    fn two_vertices_behind_leave_one_triangle() {
        // Only A is in front of the near plane, so what is left is a triangle.
        let gfx = clip_case([
            [0.0, 0.0, 0.0, 1.0],
            [0.5, 0.0, -3.0, 1.0],
            [0.0, 0.5, -3.0, 1.0],
        ]);
        let drawn = gfx
            .triangles
            .iter()
            .filter(|t| matches!(t, Tri::Drawn { .. }))
            .count();
        assert_eq!(drawn, 1);
    }

    #[test]
    fn clipping_blends_the_colour_along_the_edge() {
        let mut gfx = Gfx::default();
        gfx.vertices[0] = gfx.screen_vertex([0.0, 0.0, 0.0, 1.0], [0, 0, 0, 255], [0; 2]);
        gfx.vertices[1] = gfx.screen_vertex([0.5, 0.0, 0.0, 1.0], [0, 0, 0, 255], [0; 2]);
        gfx.vertices[2] = gfx.screen_vertex([0.0, 0.5, -3.0, 1.0], [200, 100, 50, 255], [0; 2]);
        let a = gfx.vertices[0];
        let c = gfx.vertices[2];
        // The edge from A to C meets the near plane a third of the way along (z + w goes 1 to -2).
        let mid = gfx.blend_vertex(&a, &c, 1.0 / 3.0);
        assert_eq!(mid.color, [67, 33, 17, 255]);
        assert!(
            (mid.clip[2] + mid.clip[3]).abs() < 1e-9,
            "the new vertex is on the near plane"
        );
    }

    #[test]
    fn texture_generation_uses_how_much_the_normal_faces_the_look_at_vectors() {
        let mut gfx = Gfx::default();
        // Look-at X along +x and look-at Y along +y, in the first two light slots.
        gfx.lights[0].1 = [127, 0, 0];
        gfx.lights[1].1 = [0, 127, 0];
        let d = gfx.texgen_dots([127, 0, 0, 255]);
        assert!((d[0] - 1.0).abs() < 1e-9 && d[1].abs() < 1e-9, "{d:?}");
        // A normal along -y faces the second vector the other way.
        let d = gfx.texgen_dots([0, 0x81, 0, 255]);
        assert!(d[0].abs() < 1e-9 && d[1] < -0.99, "{d:?}");
        // The matrix scale does not change it, as for the lights.
        gfx.model = [
            [0.1, 0.0, 0.0, 0.0],
            [0.0, 0.1, 0.0, 0.0],
            [0.0, 0.0, 0.1, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let d = gfx.texgen_dots([127, 0, 0, 255]);
        assert!((d[0] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_generated_texture_coordinate_is_a_slope_times_the_dot_plus_an_offset() {
        // Facing a look-at vector straight on reaches 66.5 texels, facing away 2.5.
        assert_eq!(TEXGEN_SLOPE * 1.0 + TEXGEN_OFFSET, 66.5);
        assert_eq!(TEXGEN_SLOPE * -1.0 + TEXGEN_OFFSET, 2.5);
    }

    #[test]
    fn linear_texture_generation_follows_the_angle_not_the_dot_product() {
        assert_eq!(linear_texel(1.0), TEXGEN_LINEAR_RANGE);
        assert!((linear_texel(0.0) - TEXGEN_LINEAR_RANGE / 2.0).abs() < 1e-9);
        assert!(linear_texel(-1.0).abs() < 1e-9);
        // A dot product of 0.5 is an angle of 60 degrees, a third of the way from 0 to 180.
        assert!((linear_texel(0.5) - TEXGEN_LINEAR_RANGE * 2.0 / 3.0).abs() < 1e-9);
        // Rounding error that pushes a dot product past 1 must not give NaN.
        assert_eq!(linear_texel(1.0000001), TEXGEN_LINEAR_RANGE);
    }

    #[test]
    fn clipping_blends_the_generated_coordinates_too() {
        let gfx = Gfx::default();
        let mut a = gfx.screen_vertex([0.0, 0.0, 0.0, 1.0], [0; 4], [0; 2]);
        let mut b = gfx.screen_vertex([0.5, 0.0, -3.0, 1.0], [0; 4], [0; 2]);
        a.texgen = [1.0, -1.0];
        b.texgen = [-1.0, 1.0];
        let mid = gfx.blend_vertex(&a, &b, 0.25);
        assert_eq!(mid.texgen, [0.5, -0.5]);
    }

    #[test]
    fn a_triangle_with_no_height_is_not_sent() {
        let mut gfx = Gfx::default();
        for (i, x) in [0.0, 10.0, 20.0].iter().enumerate() {
            gfx.vertices[i] = Vertex {
                clip: [0.0, 0.0, 0.0, 1.0],
                sx: *x,
                sy: 5.0,
                ..Vertex::default()
            };
        }
        gfx.triangle(0, 1, 2);
        assert_eq!(gfx.triangles, vec![Tri::Culled]);
        assert!(gfx.stream.is_empty());
        assert!(gfx.unsupported.none());
    }

    #[test]
    fn a_triangle_off_to_one_side_is_culled() {
        let mut gfx = Gfx::default();
        for (i, x) in [5.0, 6.0, 7.0].iter().enumerate() {
            gfx.vertices[i] = Vertex {
                clip: [*x, 0.0, 0.0, 1.0],
                ..Vertex::default()
            };
        }
        gfx.triangle(0, 1, 2);
        assert_eq!(gfx.triangles, vec![Tri::Culled]);
    }
}
