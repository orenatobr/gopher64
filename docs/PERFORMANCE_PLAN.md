# Performance plan for the Wii U port

Status: the port runs but is far below real time on a Wii U. Real time needs about 50 video frames per second (PAL) or 60 (NTSC). The estimate for the current build, from Cemu timings and from desktop CPU time, is roughly 5 to 25 frames per second depending on the scene. Nothing here has been measured on a console yet; the app writes `perf.log` to the SD card to change that.

## Where the time goes

Desktop profile of Banjo-Kazooie, share of the time the emulator is busy (an approximation for the console, where the software renderer should weigh more because there is no SIMD):

| Part | Share |
| --- | --- |
| Software RDP (texture sampling 15 percent, combiner 10 percent, the rest rasterising and blending) | about 40 percent |
| RSP interpreter and vector unit | about 18 percent |
| Emulated CPU, events, caches | about 20 percent |
| Showing the frame, VI scanout, other | the rest |

Profile in the mode the Wii U uses (`scalar-simd`, no SIMD), same game, measured with `sample` on the desktop, share of the emulator's own CPU time: RSP 41 percent (the vector unit alone is about 25, because every SSE operation is emulated with scalar loops), software RDP 35 percent, emulated CPU 11 percent, events and caches 8 percent. So on the console the RSP weighs more than the table above suggests, and a high level RSP (option 4) or a native vector path for PowerPC matters more than the first estimate said. Texture sampling is the largest single RDP function. Skipping the shuffle when the vector element is 0 or 1 gave no measurable gain (2241 and 2308 frames in 30 seconds against 2270), so small tweaks to the vector unit are not the way.

PowerPC code size of the scalar vector unit (from `llvm-objdump` on the Wii U ELF): `vmulf` is about 300 instructions for 8 lanes and `vmadn` about 820. The mix is mostly packing and unpacking of the 128 bit register (`rlwinm`, `rlwimi`, `lwz`, `stw`, `stwbrx`), so a native 8 lane layout could cut that by something like a third. That is roughly 10 percent of the whole emulator at best, it would touch the `u128` conversions in `savestates.rs` and `rsp_su_instructions.rs`, and it can only be measured in Cemu or on a console. It is not planned, because it does not change the order of magnitude.

Where the RSP time goes, measured by timing each RSP run and reading the task type from DMEM: graphics microcode is about 94 percent of it (Banjo-Kazooie 33.0 s of 33.3 s, Conker 34.6 s of 35.5 s in a 55 second run), audio is under 0.2 percent. The graphics microcodes seen in the six test games are F3DEX 1.21 and 2.08 (Banjo-Kazooie, Banjo-Tooie, Pokemon Stadium 2), F3DEX.NoN and F3DEXBG (Banjo-Tooie, Conker), F3DZEX (Majora's Mask) and S2DEX (sprites). Jet Force Gemini loads a custom one. So a high level graphics RSP for the F3DEX family would remove the largest single cost for five of the six games, and it is the plan chosen over a CPU recompiler (CPU is only 11 percent) and GPU drawing (RDP is 35 percent and the RSP would still be 41).

How it will be validated: a shadow mode runs the high level code on the same display list as the real RSP and compares the RDP command words it produces with the ones the emulated RSP wrote, task by task. Nothing is enabled by default until the words match on every game checked.

High level RSP, milestone 1 (display list reader, `src/hle`, feature `hle-rsp`, run with `GOPHER64_HLE_SCAN=1`): it parses the `OSTask` at DMEM 0xFC0 and walks the display list of every graphics task, following `G_DL` and the segment table. Opcode numbering follows the microcode version, not its name: 1.xx is the original F3DEX numbering (Banjo-Kazooie) and 2.0x is the F3DEX2 numbering even when the name says F3DEX (Banjo-Tooie, Pokemon Stadium 2, Conker's F3DEXBG, Majora's F3DZEX). Result on real games in the desktop harness, with no runaway list and no unknown opcode: Banjo-Kazooie 2400 tasks and 12.3 million commands, Banjo-Tooie 2294 tasks, Pokemon Stadium 2 5165 tasks, Majora's Mask 1876 tasks (only `G_LOAD_UCODE`, which is real). Conker's lists are clean but carry 16 opcodes of its own (0x10 to 0x1F, about 17 percent of its commands) that need their own handling, and Jet Force Gemini loads a microcode with no version string. Nothing replaces the RSP yet.

High level RSP, milestone 2 (the check against the real RSP, `src/hle/capture.rs` and `shadow.rs`): the RDP command words the emulated RSP sends are recorded, and the non-triangle commands (forwarded ones, the SET_OTHER_MODES built from `G_SETOTHERMODE_L/H`, texture rectangles) are compared, in order, with what the high level code predicts from the same display list. The two streams are consumed together, because the RDP can still be reading one task when the next starts. Results in the desktop harness: Pokemon Stadium 2 3.5 million commands matched with no difference in 2037 tasks; Banjo-Kazooie 2.1 million matched with 270 differences in 2400 tasks; Banjo-Tooie 1.8 million with 270; Majora's Mask 0.2 million, then a difference every frame at the same place. Every difference seen is the same kind: the real RSP skipped a block (a texture load and a few commands) that the prediction includes, which is what `G_CULLDL` and `G_BRANCH_Z` do for objects outside the view. They need the vertex transform, so they are the next milestone and this is a hypothesis until then. Triangles are not compared yet. Run with `GOPHER64_HLE_SCAN=1` in a build with `hle-rsp`.

Done already: per pixel work removed from showing frames (about 2.4 times faster in Cemu on early frames), idle menu redraws removed, combiner decoded once per primitive.

## Options, in the order a decision would make sense

Gains are estimates, not measurements. They do not add up, because each one changes the share of the others.

1. **Move the RDP to another core.** The console has three cores and one is used. The core already calls RDRAM sync hooks for this (the parallel-rdp design). Needs a command queue and a tracker of which RDRAM ranges the RDP reads and writes (colour image, Z image, textures), because the CPU hooks run on every 4 byte access. Gain: up to about 1.5 to 1.8 times if the RDP is 40 percent of the time. Risk: data races. A divergence shows up in the state hash, which already makes this testable.
2. **Draw with the GPU (GX2).** The Wii U GPU could rasterise the RDP triangles, which would remove most of the 40 percent and lift the resolution limit. It means a shader based RDP (the parallel-rdp approach, without Vulkan) and a way to run the combiner and blender per pixel. Gain: the RDP share goes to nearly zero. Risk: large, needs a GX2 binding that is not yet used here, and cannot be validated without a console or a Cemu GPU run.
3. **Automatic frame skip of drawing.** When behind, skip rasterising some frames (state commands still run). Gain: up to the RDP share on skipped frames. Risk: games that read the frame buffer back glitch. Cheap to try.
4. **High level RSP for the graphics microcode.** Run the display list directly instead of interpreting the RSP, for the common microcodes. Gain: up to the RSP share (about 18 percent) plus the vector unit. Risk: per microcode, many variants, and gopher64 is built around low level emulation.
5. **Dynamic recompiler for the emulated CPU (VR4300 to PowerPC).** The standard way to get several times the speed of an interpreter. Gain: the 20 percent CPU share shrinks several times, but the CPU share is not the largest part. Risk: very large, needs executable memory on Cafe OS, and it is hard to validate without a console.
6. **Smaller items.** A decoded texture cache (about 8 percent on the desktop), specialised combiner paths (a few percent), disabling cache and event accuracy where it does not change results.

## Honest conclusion

No single item reaches full speed. Items 1, 2 and 3 together attack the largest share, and a realistic target is a few times the current speed, not a guaranteed 50 frames per second. The first useful step is real data: `perf.log` from a console run shows which of these matters. Until then the port stays labelled as a technical preview.
