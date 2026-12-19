// The entries of by_hash::ROUNDED_POINT_SAMPLES. Only matching program keys include this data.
// Adapted from larp-more-better (GPL-3.0-or-later), PR #4426, via recompdev/tequila 49973e7.
&[
    // cascadeshadows_processing:CS_MinMaxGenerateMipMaps, the sun shadow's min/max pyramid.
    // Levels 4 to 7 are built by point-sampling the level before at the corners of each 2x2
    // block (nine `image_sample_l`, through an immediate point sampler with its truncation bit
    // clear), at u = n * (1 / w). The console rounds there and reads texel n; NVIDIA's sampler
    // reads n - 1 for most n when w is not a power of two (the sun shadow's atlas is 1280 wide
    // at medium and 1536 at low). Those levels then hold blocks one texel up and left, and the
    // tile classifier that reads them (9991e29f) calls 16x16 tiles of lit ground shadowed.
    0x52a8_6f2c_41d1_882b,
]
