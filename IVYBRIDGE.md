# VODKA without AVX2 (Ivy Bridge build)

This branch is upstream VODKA (skuza-oss/vodka, v0.7.0) plus one patch: it runs on CPUs
without AVX2 (Ivy Bridge, Sandy Bridge-E and the like).

- `vodka.exe` is built with `target-cpu=sandybridge` instead of `x86-64-v3` (`scripts/build-release.ps1`).
- At load, a static translator (`apps/larp/src/ivy_bridge*.rs`, `crates/larp-loader/src/ud2_traps.rs`)
  rewrites the AVX2, FMA, BMI, LZCNT and MOVBE instructions of the game image and its DLLs.
  A few instructions that cannot be rewritten become UD2 traps that are emulated when hit.
- Nothing else is changed: the GPU requirements are upstream's (an RTX card; see README.md).
  For GTX 10 (Pascal) cards use the branch `pascalvodka-ivybridge`, which is PascalVODKA with the same patch.

Status: built by the release workflow (`.github/workflows/release-ivybridge.yml`) and started on a GTX 1080 +
i7-4930K (no AVX2): the translator ran and the game reached pipeline compilation. Rendering on an RTX card is
not confirmed yet; the GTX 1080 cannot run VODKA's GPU path.

Updating: `git fetch upstream --tags`, merge the new tag, rebuild.
Credits: the translator comes from the unlarp-ivybridge work (allydevs0). Licence GPL-3.0, as upstream.

## Sandy Bridge patch (F16C)

Sandy Bridge (Core i7-2700K and similar) lacks F16C, which Ivy Bridge added. On top of the above:

- `CpuSupport.f16c` is detected from CPUID, and F16C instructions count as unsupported when it is missing.
- Those instructions (`VCVTPH2PS`, `VCVTPS2PH`) become UD2 traps and are emulated in software by
  `crates/larp-loader/src/ud2_traps.rs`, using `crates/larp-loader/src/f16_soft.rs`.
- The conversions were checked bit-for-bit against real F16C hardware: all 65,536 half inputs and all 2^32 single
  inputs in all four rounding modes. The hardware ignores MXCSR.DAZ/FTZ for these instructions and honours
  MXCSR.RC when imm8[2] is set; the emulation does the same.
- Not tested on Windows or on a Sandy Bridge CPU. Each trapped instruction costs a software exception, so code that
  uses F16C in a hot loop will be slow; the next step would be a trampoline translation instead of a trap.

## F16C lowering paths (`ivy_bridge_rewriter.rs`)

F16C conversions are rewritten at load time into a trampoline (the UD2 trap path above is only a fallback). Three
lowerings exist, chosen per instruction by `emit_f16c`:

- **Vector `VCVTPH2PS`** (`emit_f16c_ph2ps_vector`): branch-free AVX1, four lanes at a time, no `PUSHFQ`/`POPFQ`, no
  general-purpose register saves. Used for every VEX-encoded form (XMM/YMM destination, register or memory source).
- **Vector `VCVTPS2PH`** (`emit_f16c_ps2ph_vector`): same style, for the static rounding modes (`imm8` bit 2 clear).
  Rounding is done in integer arithmetic and, for half subnormals, by exact scaling plus a manual round decision,
  so MXCSR.RC / DAZ / FTZ cannot influence the result, as on hardware.
- **Scalar lowering** (`emit_f16c_scalar`): the previous per-lane code. Still used for `VCVTPS2PH` with `imm8` bit 2 set
  (round using the live MXCSR.RC) and for any non-VEX encoding.

Verification done on an F16C-capable machine by executing the emitted machine code and comparing with the hardware
instruction: all 65,536 half inputs for every `VCVTPH2PS` form and MXCSR DAZ/FTZ/RC state; all 2^32 float inputs for
`VCVTPS2PH` in all four rounding modes under several MXCSR states; XMM/YMM/memory/RSP-based/high-register forms, with
checks that no other vector register, general register or arithmetic flag changes. The CI tests
`native_exec_f16c_ph2ps_vector_matches_hardware_for_all_halves` and `native_exec_f16c_ps2ph_vector_matches_hardware`
repeat a (sampled, for `VCVTPS2PH`) comparison through the real rewriter on the runner.

Measured on a non-Sandy-Bridge CPU, one conversion (emitted code in a tight loop): `VCVTPH2PS` XMM 19.7 ns -> 2.5 ns,
YMM 23.1 -> 4.3 ns; `VCVTPS2PH` XMM RNE 19.7 -> 3.7 ns, YMM 24.9 -> 7.0 ns. Not measured on a Sandy Bridge CPU or on
the title itself; how much of a frame this is depends on how often the title converts half floats.

## Flag-neutral BMI lowerings

`SHLX`, `SHRX`, `SARX`, `RORX`, `MULX`, `PEXT` and `PDEP` leave RFLAGS untouched, but the instructions they are lowered to
(`SHL r, CL`, `ROR`, `MUL`, `BT`, ...) do not, so each lowering used to wrap itself in `PUSHFQ`/`POPFQ`.

- Before planning, the rewriter now checks (`arith_flags_dead_after`) whether the code that follows certainly overwrites
  all of CF/PF/AF/ZF/SF/OF before anything can read them. The scan stops conservatively at any branch, call, return,
  interrupt, gap in the decoded stream or after 32 instructions, and never counts shifts, rotates or REP string
  operations as a write (they can leave the flags alone). Where the flags are dead, the lowering skips the save/restore
  and, for `SHLX`/`SHRX`/`SARX`/`RORX`, becomes `mov dst, src` + one shift (`SHLX` with the count already in CL is two
  instructions). Everywhere else the previous flag-preserving sequence is emitted unchanged.
- `PEXT`/`PDEP` no longer branch on every source bit; each iteration is branch-free.

Checked by executing the emitted code on a BMI2 machine against the real instructions: SHLX/SHRX/SARX (32/64-bit,
register and memory sources, every aliasing combination of destination, source and count including RCX), RORX, MULX
(including `hi == lo`), PEXT and PDEP with dense, sparse, empty and full masks. Both paths are run; the flag-preserving
path is checked to leave CF/PF/AF/ZF/SF/OF intact, and every general register is compared. Roughly 1.5 million cases.
`flag_liveness_after_flag_neutral_bmi` and `native_exec_bmi_flag_neutral_lowerings_on_both_paths` repeat the logic checks
in CI.

Measured per instruction on a non-Sandy-Bridge CPU: `SHLX`/`SHRX`/`RORX` with dead flags 10 ns -> 1.4-1.7 ns; with live
flags unchanged (~10 ns); `PEXT` 186 -> 54 ns and `PDEP` 155 -> 52 ns for a 32-bit-dense mask.
