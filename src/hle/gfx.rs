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
            model: IDENTITY,
            projection: IDENTITY,
            stack: Vec::new(),
            vscale: [640.0, 480.0, 511.0, 0.0],
            vtrans: [640.0, 480.0, 511.0, 0.0],
            mode: 0,
            texture_on: false,
            texture_scale: [0xFFFF; 2],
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
    /// Executes one F3DEX2 command. `segments` resolves the addresses it carries.
    pub fn command(
        &mut self,
        rdram: &[u8],
        op: u8,
        w0: u32,
        w1: u32,
        segments: &[u32; 16],
    ) -> dl::Flow {
        let Some(g) = dl::geo(Family::F3dex2, op) else {
            if dl::is_rdp(Family::F3dex2, op) {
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
            Geo::MoveMem => {
                if w0 & 0xFF == 8 {
                    self.set_viewport(rdram, dl::resolve(segments, w1));
                }
            }
            Geo::SetOtherModeL | Geo::SetOtherModeH => {
                // The command names a field of the high or low word: `len` bits at `shift`.
                let len = (w0 & 0xFF) + 1;
                let shift = 32 - len - ((w0 >> 8) & 0xFF);
                let mask = (((1u64 << len) - 1) << shift) as u32;
                let word = &mut self.om[usize::from(g == Geo::SetOtherModeL)];
                *word = (*word & !mask) | (w1 & mask);
                self.rdp_ops.push(0x2F);
                let words = vec![0xEF00_0000 | (self.om[0] & 0x00FF_FFFF), self.om[1]];
                self.stream.extend(&words);
                self.rdp_words.push(words);
            }
            Geo::LoadUcode | Geo::ModifyVtx | Geo::Line3d => self.unsupported.other += 1,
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
                let (first, last) = ((w0 & 0xFFFF) as usize / 2, (w1 & 0xFFFF) as usize / 2);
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
            Geo::GeometryMode => self.mode = (self.mode & w0 & 0x00FF_FFFF) | w1,
            Geo::Texture => {
                self.texture_on = (w0 >> 1) & 0x7F != 0;
                self.texture_scale = [w1 >> 16, w1 & 0xFFFF];
                self.texture_tile = (w0 >> 8) & 7;
                self.texture_level = (w0 >> 11) & 7;
            }
            Geo::Vtx => self.load_vertices(rdram, w0, dl::resolve(segments, w1)),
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

    fn load_matrix(&mut self, rdram: &[u8], w0: u32, address: u32) {
        // The microcode flips the push bit, so a set bit means "no push" in the command.
        let params = (w0 & 0xFF) ^ 1;
        let projection = params & 4 != 0;
        let load = params & 2 != 0;
        let push = params & 1 != 0;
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

    fn load_vertices(&mut self, rdram: &[u8], w0: u32, address: u32) {
        let n = ((w0 >> 12) & 0xFF) as usize;
        let first = (((w0 >> 1) & 0x7F) as usize).wrapping_sub(n);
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
            let v = Vertex {
                clip,
                sx: (clip[0] * inv * self.vscale[0] + self.vtrans[0]) / 4.0,
                sy: (-clip[1] * inv * self.vscale[1] + self.vtrans[1]) / 4.0,
                sz: (clip[2] * inv * self.vscale[2] + self.vtrans[2]) / 4.0,
                zraw: clip[2] * inv * self.vscale[2] + self.vtrans[2],
                color: rdram_word(rdram, at + 12).to_be_bytes(),
                tc: [
                    (rdram_word(rdram, at + 8) >> 16) as u16 as i16,
                    rdram_word(rdram, at + 8) as u16 as i16,
                ],
            };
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
        // Facing: the sign of the screen area, which is positive for counter-clockwise on the
        // screen with y down when it points away.
        let area = (vb.sx - va.sx) * (vc.sy - va.sy) - (vc.sx - va.sx) * (vb.sy - va.sy);
        let back = area > 0.0;
        if (back && self.mode & G_CULL_BACK != 0) || (!back && self.mode & G_CULL_FRONT != 0) {
            self.triangles.push(Tri::Culled);
            return;
        }
        // Only the near and far planes force a clip. Vertices a little outside the sides stay in a
        // guard band the RDP's scissor handles, so the triangle is sent as it is.
        const Z_PLANES: u32 = 16 | 32;
        if (oa | ob | oc) & Z_PLANES != 0
            || va.clip[3] <= 0.0
            || vb.clip[3] <= 0.0
            || vc.clip[3] <= 0.0
        {
            self.triangles.push(Tri::Clipped);
            self.unsupported.clipped += 1;
            return;
        }
        self.unsupported.lit += u32::from(self.mode & G_SHADE != 0 && self.mode & G_LIGHTING != 0);
        self.unsupported.texgen += u32::from(self.texture_on && self.mode & G_TEXTURE_GEN != 0);
        self.unsupported.fog += u32::from(self.mode & G_FOG != 0);
        let mut ys = [va.sy, vb.sy, vc.sy].map(super::setup::quant);
        ys.sort_unstable();
        let shaded = self.mode & G_SHADE != 0;
        // With lighting on the colour bytes are a normal, which needs the lights: not done yet.
        let colors = (shaded && self.mode & G_LIGHTING == 0)
            .then(|| [va, vb, vc].map(|v| v.color.map(f64::from)));
        let words = super::setup::triangle_words(
            [(va.sx, va.sy), (vb.sx, vb.sy), (vc.sx, vc.sy)],
            colors,
            0,
        );
        let (edges, shade) = words.map_or(([0; 8], None), |w| (w.edges, w.shade));
        let texture = (self.texture_on && self.mode & G_TEXTURE_GEN == 0)
            .then(|| {
                let texel = |k: usize| {
                    [va, vb, vc].map(|v| {
                        f64::from(v.tc[k]) * f64::from(self.texture_scale[k]) / 65536.0 / 32.0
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
            let texgen = self.mode & G_TEXTURE_GEN != 0;
            if (op & 4 != 0 && shade.is_none() && !lit)
                || (op & 2 != 0 && texture.is_none() && !texgen)
                || (op & 1 != 0 && depth.is_none())
            {
                self.unsupported.other += 1;
            }
        } else if edges != [0; 8] {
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

/// Runs the display list at `start` (an F3DEX2 family microcode).
pub fn run(rdram: &[u8], start: u32) -> Run {
    let mut gfx = Gfx::default();
    let mut stats = dl::Stats::default();
    dl::walk_with(
        rdram,
        Family::F3dex2,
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
