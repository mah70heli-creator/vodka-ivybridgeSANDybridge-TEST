---
name: vodka-shader-review
description: "Check VODKA shader translation, replacement and driver pipeline changes for rendering and cache regressions."
---

# Review shader behavior

Map the target hash to its pass, entry point, shared includes and replacement variants. Trace both offline and live compilation. Check the selected host vendor, device and wave width separately from the emulated console. Exercise explicit overrides, fallback and an unrelated shader.

- Compare resource bindings, layouts, barriers and wave operations. For traversal check range ordering, signed zero, NaN, subnormal behavior and committed-hit guards. For indirect work check group bases, limits, scratch size and overflow.
- Run the focused shader tests in host and diagnostics modes. Where available validate generated DXIL for wave32 and wave64, and compare changed program keys with the expected set. A valid binary can still render incorrectly.
- Check [cache layers](../../../docs/development/shader-cache.md) separately. Report one-time rebuilds, surviving driver blobs and retired replacements. Compare the packaged shader tree with a clean package, including sidecars.

For visual claims use matched captures of the affected pass and an unaffected scene. If target hardware is missing, report static coverage and leave the hardware result open.
