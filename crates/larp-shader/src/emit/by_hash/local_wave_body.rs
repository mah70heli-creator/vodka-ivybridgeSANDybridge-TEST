// The entries of by_hash::LOCAL_WAVE_BODY. Only matching program keys include this data.
// motixo PR #1850 via recompdev/tequila 49973e7 (GPL-3.0).
// Only the shadow sampling body is wave-local. Mirror the uniform spills
// into lanes 0 and 1 of each half. The reductions and atomics after the
// join still need both halves of the console wave.
&[
    (0x0a5ecfee6b79e13b, 0x1138, 0x7040), // CS_GenerateShadowMasks_HairOnly
    (0xbc76_c37f_9fa3_672b, 0x1108, 0x7010), // CS_GenerateShadowMasks
    (0x12b0_005a_30bc_18a9, 0x12a0, 0x6fb0), // CS_GenerateShadowMasks_Raytraced
]
