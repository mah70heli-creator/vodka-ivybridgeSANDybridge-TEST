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


## Native AVX2 build

The release script can also produce a separate Haswell-class binary with native AVX2,
FMA and BMI instructions:

```powershell
.\\scripts\\build-release.ps1 -CpuTarget haswell -SkipInstaller
```

This writes `dist\\vodka-win64-avx2.zip` and uses a separate `target-avx2` Cargo
output directory by default. Run this package only on a CPU that supports AVX2
(Haswell/Excavator or newer). It is not compatible with Sandy Bridge. The default
`-CpuTarget sandybridge` build remains the compatibility package for the i7-2700K;
it uses native SSE4.2/AVX1 and translates instructions the CPU lacks.
