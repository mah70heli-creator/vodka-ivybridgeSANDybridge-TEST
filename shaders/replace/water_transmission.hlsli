// Water transmission shared by the full grid and the indirect local-light tiles.
// The addresses below refer to the full grid. See the tiled entry point for its layout.
// 6871d6e4b3ac9a10, compute: CS_TransmissionVolumetrics, the in-scatter and transmittance of the water over
// the half-size image, and the froxel slices they feed. Each group of 8 x 8 threads is one console wave of 64
// over an 8 x 8 block of pixels (lane = y * 8 + x).
//
// The text: CS_TransmissionVolumetrics_VolumePortalsOnly a10179ab7eda0dc3's file, its parts compared with this
// listing (addresses below are the first copy's) by value numbering with the
// registers renamed: the march, the lights and everything after the march are a10179's but for register numbers;
// the parts that differ were written from this listing (below). Against the translation (dxil-ops) the texture
// stores, comparison samples and gathers are the same in number; samples 72 -> 51, texture loads 12 -> 8 and
// typed-buffer loads 10 -> 9 because the per-lane part before the march (setup) is made once here and once per
// copy there.
//
// What it does.
// - Entry (0x0-0x190): the pixel (group * 8 + thread); a lane is live within B+0x2c0 [0x10], [0x14] taken as
//   integers. It gathers B+0x160 and B+0x100 at the pixel (0xc0, 0xc8). Lanes with both gathers all zero store 0
//   to B+0x260 and (1, 1, 1, 0) to B+0x240 (0x178, 0x180); those with only the first all zero run the first copy
//   (0x194-0x587c), those with the first not all zero the second (0x5888-0xaef0).
// - The two copies are taken as one body (run_copy); compared by value numbering with the registers renamed, they
//   differ in register names only.
// - setup() (0x194-0x1f64), the per-lane part of a copy, as a10179's but: `front` = the greatest of B+0x160's
//   gather exceeds the greatest of B+0x100's (0x1b8), and the depths are front's gather or else B+0x100's; the
//   second depth of the far distance is 0 when front (0x2d0, 0x2f4); when front, a lane marches only where bit 7
//   of uint(255 * B+0xc0 .w) at the depth's texel is set (0x2d8-0x2e4, 0x428), else every lane marches; the
//   march's length is max(0, far - near) (0x4bc, 0x518); the water's level the depth is measured from is the near
//   point's own height when front, else B+0x2c0 [0xd8] (0x83c-0x860), and the sample is below it when the near
//   point is (0x1f14); the water mask is B+0x1a0 .y when front, else B+0x80 .x, at the depth's texel (0x8b4,
//   0x90c).
// - Per copy, as a10179's: the LDS least and greatest over the copy's lanes name `first` and `chosen` among the
//   marching lanes; the lanes that do not march keep S = 0, T = 1, F = 0, D = the near distance (0x428, to
//   0x57c4) and still give their LDS keys. The rest (the first slices 0x564-0x80c, the detail shadow
//   0x1bb0-0x1c00, the march 0x1f68-0x4ef0, light_one 0x3118-0x4968, the step 0x4a14-0x4afc, the slices of the
//   lanes that left 0x4f0c-0x530c and after the march 0x5344-0x57ac) over the marching lanes, the outputs over
//   the copy's lanes (0x57c8-0x5874).
//
// Loops, each with the console's exit; the translator's 4096 guards are not written.
// - The march: i from 0, the counter > 5 ends it (0x4eec); or no lane left (0x2010, 0x2048; both to 0x4ef8).
// - The light words: w from the least first light's word to the greatest last light's, w == the greatest ends it
//   (0x4980); a lane enters only with least <= greatest and a non-zero cluster word (0x2f4c-0x2f7c).
// - The bits of a word: the lowest removed each pass, none left ends it (0x30f0-0x497c).
// - A light's planes: kk < n, n = the record's word >> 24, at most 255 (0x3340-0x3398).
// - The slices (store_slices): z from lo, z >= top ends it, top at most 67 (0x7a0-0x80c, 0x4e80-0x4ed4,
//   0x52b0-0x530c, 0x5750-0x57ac). Run by the storing lane alone (chosen or first), with its own lo and top: on
//   the console the loop runs under that lane's EXEC, never empty there.
//
// The LDS words. On the console thread (0, 0), when it is a lane of the copy, writes LDS dword 0 = 0 and dword 1
// = 0xffffffff (0x1c0-0x1cc; 0x58b8-0x58c4 in the second copy) before the copy's max and min (0x3c0, 0x414; read
// at 0x4b4). When it is not, nothing writes them; the translator's by_hash (larp-shader emit/by_hash/code.rs)
// has every lane of the copy write them. Here thread (0, 0) of the group writes both identities before every copy
// that runs, whichever copy it belongs to, then a barrier, the copy's lanes' atomics, a barrier: a group whose
// thread 0 is dry and other lanes water gets the least and greatest of the copy's own lanes, by_hash's values.
//
// Devices of the translator not written here, and why.
// - Its first-lane reads: every v_readfirstlane of the first copy (0x1da0-0x1efc, 0x1fe0, 0x2410, 0x2494, 0x2d70,
//   0x3010, 0x30f8, 0x4e3c, 0x4e40) reads a value made from scalar registers and constants alone (the setup's
//   words and the sun's colour from a sample at a scalar coordinate, the segment's start, the cascade flags, the
//   division's reciprocal, the word counter, the bits, the slices), so it is the lane's own; but 0x30d0, which
//   reads the OR below.
// - Its count of host waves as the console lane: the console lane is the thread's index in the group (x = index %
//   8, y = index / 8). The waves still take a number each, for their dwords of the meetings.
// - The OR over the wave of the lanes' light words (0x304c-0x309c) and the skip over the wave (0x2f80): the
//   console walks the bits of the OR and a lane takes those in its own word, lowest first; each lane here walks
//   its own word's bits of the same mask, lowest first: the same lights in the same order. Nothing else between
//   the skip and its target passes data between lanes (light_one has no operation across lanes). The light is
//   then the lane's own number where the console's is the wave's, so the views of its shadow, gobo and
//   projection textures are indexed per lane (NonUniformResourceIndex).
// - The two tests over the wave at the march's head (0x2010, 0x2048; both to 0x4ef8) branch to the same place:
//   one test after both exits. The skip over the wave of the block of the lanes that left (0x4f14): with none it
//   stores nothing, so the block runs without it.
// - The sums of 0 and of 1 before the march (0x564-0x5ac, 0x690-0x6dc) are 0 and the count, exactly (64 lanes at
//   most): one meeting, the count. The counts are integers here; the console adds 1.0 in f64 after an s_setreg of
//   the f64 rounding mode to nearest (0x4c30, 0x5050, 0x54d0), which cannot change a count.
// Meetings kept (data between lanes), each one barrier, the host waves' parts in their own dwords of one of two
// alternating sets: the test that skips a copy with no lane (0x190, 0x5884); the count before the march; per pass
// the test that ends the march, the least first and greatest last light (0x2e80-0x2f2c), the step's sums and
// count (0x4af8-0x4dc4); the sums and count of the lanes that left and of the copy's lanes after the march. The
// LDS max and min keep their two barriers; none after the read: LDS is written again only by the next copy, after
// that copy's first meeting. The detail shadow's exchanges (0x1bb0-0x1c00): QuadReadAcrossDiagonal and
// QuadReadAcrossY over the group's quads of consecutive indices, the console's quad_perm [3,2,1,0] and [2,3,0,1]
// over lanes 4k..4k+3.
//
// Slots and bounds.
// - Each table entry is read from its list once, at the start (views_init), with its view's shift; the handles
//   are made where the console loads the descriptor. The slot's min(word, 999999) stays.
// - The read of a table's list has no bound (below 2^29 by its arithmetic). A heap index from an address word (a
//   light's shadow, gobo and projection maps) keeps one bound, min(x, 606782).
// - Typed-buffer indices the listing bounds have no bound: A+0x2e0 at (x & 0x7f) | ((y << 7) & 0x3f80) | ((z <<
//   14) & 0xc000) (0x16d8-0x172c), A+0xc0 at 1024 (0x2c88) and at min(k, 0x3ff) (0x2e78). The cluster's words
//   (A+0x2c0) keep theirs.
// - Raw views keep the wrap test and the bound at every offset: a word with bit 31 makes the view a constant view
//   (the translation's test), whose base the listing does not bound.
// Float forms.
// - The console's min and max with a non-zero constant operand (0x20a4, 0x2744, 0x2824, 0x28a4, 0x47d0, 0x47e0,
//   0x4a48-0x4a58) are plain min and max: the select that orders -0 below +0 needs both operands zero. The median
//   at 0xa3c has ordered constant bounds: clamp.
// - Every other legacy multiply, min, max and median keeps the console's form: that no operand is infinite or
//   NaN, or that the sign of a zero is not read, is not shown.
//
// Not established.
// - The record at A+0x20 (0xb44, buffer_load idxen) is read at index * 64, the translation's stride; the
//   descriptor's own stride is not read.
// - The detail shadow's quad partners outside the copy or not marching: the console reads whatever their v74
//   holds; here 0, as the translation. A partner's word read as a float can be NaN, and then ds = 1 - ramp, which
//   is the console's own result for a NaN and is kept.
// - The slices' loops: lo is not bounded below by the listing (68 * A+0x180 [0x250] * log2(1 + x * [0x254]), x in
//   [0, 1], made an integer). With the title's values the loop makes top - lo + 1 passes, as on the console. The
//   host's float-to-integer conversion of an out-of-range value or a NaN is the driver's (v_cvt_i32_f32 saturates
//   and gives 0 for a NaN).
// - The gobo and projection cubes (0x3d40-0x3f94) are sampled here as cubes with the console's direction; the
//   console picks the face with v_cubeid and samples the face with its own coordinates. Where two components tie
//   in magnitude the face may differ.
// - The order of the wave sums: the console adds by DPP rows; here each host wave adds its lanes and then wave
//   0's sum plus the others' (the translation's order).
// - The LDS words where thread (0, 0) is not a lane of a copy: by_hash's values (above), not what the unpatched
//   console code reads.

#define P

#ifdef TV_TILED_LOCAL_LIGHTS
cbuffer UserData : register(b0, space0) { uint4 ud[3]; };
#else
cbuffer UserData : register(b0, space0) { uint4 ud[2]; };
#endif

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

SamplerState samp_a : register(s0, space0);              // 0x92, 0x00c00000, 0x14000000, 0
SamplerState samp_b : register(s1, space0);              // 0x92, 0x00c00000, 0x14500000, 0
SamplerState samp_e : register(s2, space0);              // 0, 0x00c00000, 0x18500000, 0
SamplerState samp_d : register(s3, space0);              // 0x1b6, 0x00c00000, 0x18500000, 0
SamplerComparisonState samp_f : register(s4, space0);    // 0x3092, 0x00c00000, 0x18500000, 0
SamplerState samp_c : register(s5, space0);              // 0x92, 0x00c00000, 0x18500000, 0

static const uint NULL_SLOT = 999999u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint TITLE_LIMIT = 606782u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_ELEMENT = 134217727u;

// ---- views ----
uint entry(uint table, uint b) { return table_lists.Load(((table + b) >> 5u) << 2u); }   // below 2^29: no bound
uint tbl_a(uint b) { return entry(ud[1].x, b); }   // table 0 (user-data dword 4, s[4:5])
#ifdef TV_TILED_LOCAL_LIGHTS
// The tile list at B+0x40 shifts the subsequent views by one descriptor.
uint tbl_b(uint b) { return entry(ud[1].y, b < 0x40u ? b : b + 0x20u); }
#else
uint tbl_b(uint b) { return entry(ud[1].y, b); }   // table 1 (user-data dword 5, s[84:85])
#endif

// A constant view (README "Descriptors"): its dwords as raw bytes.
struct Cbv { uint slot; uint base; };
Cbv cbv(uint e)
{
    Cbv c;
    bool placed = (e >> 31u) != 0u;
    c.slot = min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT);
    c.base = placed ? (e << 4u) : 0u;
    return c;
}
uint cbv_u(Cbv c, uint off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[c.slot];
    return b.Load((min(c.base + off, MAX_BYTE) >> 2u) << 2u);
}
float cbv_f(Cbv c, uint off) { return asfloat(cbv_u(c, off)); }

// A buffer view read by scalar loads: a constant view where the word is placed (bit 31), else a raw view
// read at the console's byte offset plus the view's shift (t253).
struct Raw { uint slot; uint shift; };
Raw raw(uint e)
{
    Raw r;
    bool placed = (e >> 31u) != 0u;
    r.slot = min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT);
    r.shift = placed ? (e << 4u) : view_shifts.Load(min(min(e, 2097151u) << 2u, MAX_BYTE));
    return r;
}
uint raw_u(Raw r, uint off)
{
    uint a = off + r.shift;
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    return b.Load((min(a < r.shift ? off : a, MAX_BYTE) >> 2u) << 2u);
}
float raw_f(Raw r, uint off) { return asfloat(raw_u(r, off)); }

uint heap_index(uint w) { return min((w << 5u) >> 5u, TITLE_LIMIT); }   // s_load_dwordx8 s[6:7] + (w << 5)

// ---- the console's arithmetic ----
float lmul(float a, float b) { P float r = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : r; }   // v_mul_legacy_f32
float fmin_c(float a, float b) { uint o = asuint(a) | asuint(b); P float r = min(a, b); return (o & 0x7fffffffu) == 0u ? asfloat(o) : r; }
float fmax_c(float a, float b) { uint o = asuint(a) | asuint(b); P float r = max(a, b); return (o & 0x7fffffffu) == 0u ? asfloat(asuint(a) & asuint(b)) : r; }
float med3(float a, float b, float c) { P float lo = min(a, b); P float r = isnan(a) ? min(lo, c) : max(lo, min(max(a, b), c)); return r; }
float fract_c(float x) { P float f = frac(x); return f >= 1.0f ? asfloat(0x3f7fffffu) : f; }
float rcp_c(float x) { P float r = 1.0f / x; return r; }
float sat(float x) { P float r = saturate(x); return r; }
float h_lo(uint w) { return f16tof32(w); }
float h_hi(uint w) { return f16tof32(w >> 16u); }
float ubyte(uint w, uint n) { return float((w >> (8u * n)) & 0xffu); }
uint mad_u24(uint a, uint b, uint c) { return (a & 0xffffffu) * (b & 0xffffffu) + c; }
uint mulhi_u32(uint a, uint b) { return uint((uint64_t(a) * uint64_t(b)) >> 32u); }
// v_sin_f32 / v_cos_f32: the argument in turns.
float sin_c(float x) { P float f = x - round(x); f = x == 0.0f ? x : f; P float r = sin(f * 6.283185482025146484375f); return abs(f) == 0.5f ? 0.0f : r; }
float cos_c(float x) { P float f = x - round(x); f = x == 0.0f ? x : f; P float r = cos(f * 6.283185482025146484375f); return abs(f) == 0.25f ? 0.0f : r; }

// v_cvt_f16_f32 (round to nearest even), the bits.
uint f16_bits(float f)
{
    uint x = asuint(f);
    uint s = (x >> 16u) & 0x8000u;
    uint a = x & 0x7fffffffu;
    if (a > 0x7f800000u) return s | 0x7e00u | ((a >> 13u) & 0x3ffu);
    if (a >= 0x477ff000u) return s | 0x7c00u;
    if (a < 0x38800000u) {
        uint e = a >> 23u;
        uint sh = min(126u - e, 31u);
        uint m = e == 0u ? 0u : ((a & 0x7fffffu) | 0x800000u);
        uint r = m >> sh;
        uint rem = m & ((1u << sh) - 1u);
        uint half_ = 1u << (sh - 1u);
        r += (rem > half_ || (rem == half_ && (r & 1u) != 0u)) ? 1u : 0u;
        return s | r;
    }
    uint b = a - 0x38000000u;
    return s | ((b + 0xfffu + ((b >> 13u) & 1u)) >> 13u);
}

// The console's unsigned division sequence (0x2d54-0x2db0: v_rcp_iflag_f32 of the divisor, two corrections).
uint udiv_c(uint n, uint d)
{
    P float r = rcp_c(float(d));
    uint k = uint(lmul(asfloat(0x4f7ffffeu), r));
    k += mulhi_u32(k, (0u - d) * k);
    uint q = mulhi_u32(n, k);
    uint rem = n - q * d;
    if (rem >= d) { rem -= d; q += 1u; }
    if (rem >= d) q += 1u;
    return q;
}

// The views, each read from its table once at the start: the tables' lists do not change within a
// dispatch. A slot keeps its bound min(word, 999999).
static Raw rA_0;
static Raw rA_20;
static Raw rA_80;
static Raw rA_120;
static Raw rA_180;
static Raw rA_1e0;
static Raw rA_200;
static Raw rA_220;
static Raw rA_240;
static Raw rB_0;
static Raw rB_40;
static Cbv cA_980;
static Cbv cA_9a0;
static Cbv cA_9c0;
static Cbv cA_9e0;
static Cbv cB_280;
static Cbv cB_2a0;
static Cbv cB_2c0;
static Cbv cB_2e0;
static uint sA_c0;
static uint sA_2c0;
static uint sA_2e0;
static uint sA_3e0;
static uint sA_440;
static uint sA_4a0;
static uint sA_4e0;
static uint sA_5a0;
static uint sA_660;
static uint sA_680;
static uint sA_700;
static uint sA_780;
static uint sA_800;
static uint sA_880;
static uint sA_8a0;
static uint sA_8c0;
static uint sA_8e0;
static uint sA_900;
static uint sA_920;
static uint sB_60;
static uint sB_80;
static uint sB_a0;
static uint sB_c0;
static uint sB_e0;
static uint sB_100;
static uint sB_120;
static uint sB_140;
static uint sB_160;
static uint sB_180;
static uint sB_1a0;
static uint sB_1c0;
static uint sB_1e0;
static uint sB_200;
static uint sB_220;
static uint sB_240;
static uint sB_260;
void views_init()
{
    rA_0 = raw(tbl_a(0x0u));
    rA_20 = raw(tbl_a(0x20u));
    rA_80 = raw(tbl_a(0x80u));
    rA_120 = raw(tbl_a(0x120u));
    rA_180 = raw(tbl_a(0x180u));
    rA_1e0 = raw(tbl_a(0x1e0u));
    rA_200 = raw(tbl_a(0x200u));
    rA_220 = raw(tbl_a(0x220u));
    rA_240 = raw(tbl_a(0x240u));
    rB_0 = raw(tbl_b(0x0u));
    rB_40 = raw(tbl_b(0x40u));
    cA_980 = cbv(tbl_a(0x980u));
    cA_9a0 = cbv(tbl_a(0x9a0u));
    cA_9c0 = cbv(tbl_a(0x9c0u));
    cA_9e0 = cbv(tbl_a(0x9e0u));
    cB_280 = cbv(tbl_b(0x280u));
    cB_2a0 = cbv(tbl_b(0x2a0u));
    cB_2c0 = cbv(tbl_b(0x2c0u));
    cB_2e0 = cbv(tbl_b(0x2e0u));
    sA_c0 = min(tbl_a(0xc0u), NULL_SLOT);
    sA_2c0 = min(tbl_a(0x2c0u), NULL_SLOT);
    sA_2e0 = min(tbl_a(0x2e0u), NULL_SLOT);
    sA_3e0 = min(tbl_a(0x3e0u), NULL_SLOT);
    sA_440 = min(tbl_a(0x440u), NULL_SLOT);
    sA_4a0 = min(tbl_a(0x4a0u), NULL_SLOT);
    sA_4e0 = min(tbl_a(0x4e0u), NULL_SLOT);
    sA_5a0 = min(tbl_a(0x5a0u), NULL_SLOT);
    sA_660 = min(tbl_a(0x660u), NULL_SLOT);
    sA_680 = min(tbl_a(0x680u), NULL_SLOT);
    sA_700 = min(tbl_a(0x700u), NULL_SLOT);
    sA_780 = min(tbl_a(0x780u), NULL_SLOT);
    sA_800 = min(tbl_a(0x800u), NULL_SLOT);
    sA_880 = min(tbl_a(0x880u), NULL_SLOT);
    sA_8a0 = min(tbl_a(0x8a0u), NULL_SLOT);
    sA_8c0 = min(tbl_a(0x8c0u), NULL_SLOT);
    sA_8e0 = min(tbl_a(0x8e0u), NULL_SLOT);
    sA_900 = min(tbl_a(0x900u), NULL_SLOT);
    sA_920 = min(tbl_a(0x920u), NULL_SLOT);
    sB_60 = min(tbl_b(0x60u), NULL_SLOT);
    sB_80 = min(tbl_b(0x80u), NULL_SLOT);
    sB_a0 = min(tbl_b(0xa0u), NULL_SLOT);
    sB_c0 = min(tbl_b(0xc0u), NULL_SLOT);
    sB_e0 = min(tbl_b(0xe0u), NULL_SLOT);
    sB_100 = min(tbl_b(0x100u), NULL_SLOT);
    sB_120 = min(tbl_b(0x120u), NULL_SLOT);
    sB_140 = min(tbl_b(0x140u), NULL_SLOT);
    sB_160 = min(tbl_b(0x160u), NULL_SLOT);
    sB_180 = min(tbl_b(0x180u), NULL_SLOT);
    sB_1a0 = min(tbl_b(0x1a0u), NULL_SLOT);
    sB_1c0 = min(tbl_b(0x1c0u), NULL_SLOT);
    sB_1e0 = min(tbl_b(0x1e0u), NULL_SLOT);
    sB_200 = min(tbl_b(0x200u), NULL_SLOT);
    sB_220 = min(tbl_b(0x220u), NULL_SLOT);
    sB_240 = min(tbl_b(0x240u), NULL_SLOT);
    sB_260 = min(tbl_b(0x260u), NULL_SLOT);
}

// ---- group memory ----
// g_lds: the console's LDS dwords 0 (the greatest key) and 1 (the least key).
// g_meet: the meetings through which a wave-wide value of the console's wave of 64 is made from the host
// waves' own: each host wave writes its parts into its own dwords, one barrier, every thread reads them all.
// The two sets alternate, so a meeting's dwords are written again only after the next meeting's barrier,
// which every thread passes after its reads: no barrier after the reads. Every meeting is called by every
// thread of the group, in the same order.
groupshared uint g_lds[2];
static const uint MAX_WAVES = 16u;                                // 64 threads, waves of 4 lanes or more
groupshared uint g_meet[2][MAX_WAVES][8];
groupshared uint g_count;
static uint wave_id;          // the host wave's index in the group
static uint wave_n;           // host waves in the group
static uint meet_set;         // the set of g_meet the next meeting uses

void meet_put(uint k, uint v) { if (WaveIsFirstLane()) g_meet[meet_set][wave_id][k] = v; }
uint meet_get(uint w, uint k) { return g_meet[meet_set][w][k]; }

bool group_any(bool b)
{
    meet_put(0u, WaveActiveAnyTrue(b) ? 1u : 0u);
    GroupMemoryBarrierWithGroupSync();
    uint r = 0u;
    for (uint k = 0u; k < wave_n; k++) r |= meet_get(k, 0u);
    meet_set ^= 1u;
    return r != 0u;
}
uint group_count(bool act)
{
    meet_put(0u, WaveActiveCountBits(act));
    GroupMemoryBarrierWithGroupSync();
    uint r = 0u;
    for (uint k = 0u; k < wave_n; k++) r += meet_get(k, 0u);
    meet_set ^= 1u;
    return r;
}
// The least of lo and the greatest of hi over the lanes in act.
uint2 group_min_max(bool act, uint lo, uint hi)
{
    meet_put(0u, WaveActiveMin(act ? lo : 0xffffffffu));
    meet_put(1u, WaveActiveMax(act ? hi : 0u));
    GroupMemoryBarrierWithGroupSync();
    uint2 r = uint2(0xffffffffu, 0u);
    for (uint k = 0u; k < wave_n; k++) r = uint2(min(r.x, meet_get(k, 0u)), max(r.y, meet_get(k, 1u)));
    meet_set ^= 1u;
    return r;
}
// The sums of s and t and the count over the lanes in act: each host wave's sum, then wave 0's plus the others'.
struct Sums { float3 s, t; float n; };
Sums group_sums(bool act, float3 s, float3 t)
{
    meet_put(0u, asuint(WaveActiveSum(act ? s.x : 0.0f)));
    meet_put(1u, asuint(WaveActiveSum(act ? s.y : 0.0f)));
    meet_put(2u, asuint(WaveActiveSum(act ? s.z : 0.0f)));
    meet_put(3u, asuint(WaveActiveSum(act ? t.x : 0.0f)));
    meet_put(4u, asuint(WaveActiveSum(act ? t.y : 0.0f)));
    meet_put(5u, asuint(WaveActiveSum(act ? t.z : 0.0f)));
    meet_put(6u, WaveActiveCountBits(act));
    GroupMemoryBarrierWithGroupSync();
    P float3 rs = float3(asfloat(meet_get(0u, 0u)), asfloat(meet_get(0u, 1u)), asfloat(meet_get(0u, 2u)));
    P float3 rt = float3(asfloat(meet_get(0u, 3u)), asfloat(meet_get(0u, 4u)), asfloat(meet_get(0u, 5u)));
    uint n = meet_get(0u, 6u);
    for (uint k = 1u; k < wave_n; k++) {
        rs = rs + float3(asfloat(meet_get(k, 0u)), asfloat(meet_get(k, 1u)), asfloat(meet_get(k, 2u)));
        rt = rt + float3(asfloat(meet_get(k, 3u)), asfloat(meet_get(k, 4u)), asfloat(meet_get(k, 5u)));
        n += meet_get(k, 6u);
    }
    meet_set ^= 1u;
    Sums r;
    r.s = rs; r.t = rt; r.n = float(n);
    return r;
}

// ---- what every lane of a copy computes before the march, without the other lanes (0x194-0x1f64) ----
struct Setup
{
    uint px, py;
#ifdef TV_TILED_LOCAL_LIGHTS
    bool front, dry;
#endif
    float u, v;
    float o19, o20;                  // the two depths the transmittance's output tests (0x57f4)
    float z21;                       // the near distance (LDS key 0x3b4)
    float dist;                      // the far distance (LDS key 0x408)
    float dlim;                      // the march's length
    float dither;
    float3 n;                        // the normalised ray
    float posx, posy, posz;          // z21 * ray
    float3 p0;                       // the near point less B+0x2a0 [0xc0..0xc8]
    float pl2;                       // |pos|^2
    float d37;
    float3 view;
    float mskv;
    float3 sa, ea, sb, eb;
    float sck;
    float bitf, bitn;
    float g750;
    float ph_a, ph_b, ph_c;
    float ph_da, ph_db, ph_dc;
    float sun_r, sun_g, sun_b;       // 0x1d78, 0x1d7c, 0x1e30 (first-lane reads 0x1e5c, 0x1da0, 0x1e54)
    float s46;
    float j67, j68, j69, j70;
    float wave_k;
    float s86;
    float lim;                       // 0x1c0c-0x1c98
    bool ds_in;                      // 0x166c
    float ds_t7, ds_p7, ds_ramp;     // at 0x1ba4
    uint ds_supply;                  // what the lanes outside 0x166c hold where the quad is read (0x15f8)
    uint fx, fy;
    bool below;                      // 0x1f14
    // values of the scalar registers
    float s75;                       // 0.5 - B+0x280 [0x158]
    float4 a20, a230;                // B+0x280 0x20..0x2c, 0x230..0x23c
    float3 b170;                     // B+0x2c0 0x170..0x178
    float fog_a, fog_b;              // B+0x2c0 0xc8, 0xcc
    float s72;                       // B+0x2c0 0xd0
    float surf;                      // the water's level the depth is measured from (0x2074)
    bool go;                         // the lane marches (0x428)
    float amb;                       // B+0x2c0 0x8c
    float s48, s49;                  // A+0x980 0xab8, 0xabc
    float3 sun_dir;                  // A+0x180 0xec..0xf4
    float c760y, c760z, c760w;       // A+0x980 0x764..0x76c
    float s59, s60, s73;             // A+0x980 0x75c, 0x778, 0x794
    bool fog, f3c, fc8, f1c4, f88, casc3, f3c3, f778;
};

Setup setup(uint lx, uint ly, uint3 gid)
{
    Setup k;
    Cbv b2c0 = cB_2c0;
    Raw b40 = rB_40;
    Raw a180 = rA_180;
    Raw a1e0 = rA_1e0;
    Cbv a980 = cA_980;

    k.px = (gid.x << 3u) + lx;                                    // 0x2c
    k.py = (gid.y << 3u) + ly;                                    // 0x3c
    P float fx0 = float(k.px) + 0.5f;                             // 0x84, 0xa0
    P float fy0 = float(k.py) + 0.5f;
    k.u = fx0 * cbv_f(b2c0, 0x18u);                               // 0xac v_mul_f32
    k.v = fy0 * cbv_f(b2c0, 0x1cu);                               // 0xb0
    Texture2D<float4> t160 = ResourceDescriptorHeap[sB_160];
    Texture2D<float4> t100 = ResourceDescriptorHeap[sB_100];
    float4 g160 = t160.GatherRed(samp_a, float2(k.u, k.v));      // 0xc0
    float4 g100 = t100.GatherRed(samp_a, float2(k.u, k.v));      // 0xc8
    P float m18 = fmax_c(fmax_c(fmax_c(g160.x, g160.y), g160.z), g160.w);   // 0x194, 0x1b0
    P float m19 = fmax_c(fmax_c(fmax_c(g100.x, g100.y), g100.z), g100.w);   // 0x19c, 0x1b4
    bool front = m18 > m19;                                       // 0x1b8: B+0x160 lies in front of B+0x100
    float4 g = front ? g160 : g100;                               // 0x1d8-0x1f0

#ifdef TV_TILED_LOCAL_LIGHTS
    k.front = front;
    k.dry = all(g == 0.0f);
#endif

    // 0x200-0x274: the least of the four depths (0 taken as 1) and its texel's offset.
    P float c19 = g.x != 0.0f ? g.x : 1.0f;
    P float c20 = g.y != 0.0f ? g.y : 1.0f;
    P float cz = g.z != 0.0f ? g.z : 1.0f;
    P float cw = g.w != 0.0f ? g.w : 1.0f;
    P float d21 = fmin_c(fmin_c(fmin_c(c19, c20), cz), cw);     // 0x220, 0x22c
    bool e0 = c19 == d21, e1 = c20 == d21, e2 = cz == d21, e3 = cw == d21;   // 0x230, 0x234, 0x248, 0x260
    P float o19 = e0 ? -0.5f : 0.0f;                              // 0x23c
    P float o20 = (e1 || e0) ? 0.5f : 0.0f;                       // 0x244, 0x24c
    o19 = (e2 || e1) ? 0.5f : o19;                                // 0x254, 0x258
    P float off33 = e3 ? -0.5f : o19;                             // 0x268: the u offset
    P float off34 = (e3 || e2) ? -0.5f : o20;                     // 0x270, 0x274: the v offset
    float b4c = raw_f(b40, 0x4cu), b50 = raw_f(b40, 0x50u);
    P float ou = mad(b4c, off33, k.u);                            // 0x2b0, 0x38c
    P float ov = mad(b50, off34, k.v);                            // 0x2b8, 0x394
    P float d20 = 0.0f;                                           // 0x2d0, 0x2f4
    uint marks = 1u;                                              // 0x330
    if (front) {                                                  // 0x27c
        Texture2D<float4> tc0 = ResourceDescriptorHeap[sB_c0];
        float w = tc0.SampleLevel(samp_a, float2(ou, ov), 0.0f).w;        // 0x2c8
        marks = (uint(lmul(asfloat(0x437f0000u), w)) >> 7u) & 1u;           // 0x2d8-0x2e4
    } else if (0.0f != m18) {                                     // 0x2fc
        P float a = g160.x == 0.0f ? 1.0f : g160.x;
        P float b = g160.y == 0.0f ? 1.0f : g160.y;
        P float c = g160.z == 0.0f ? 1.0f : g160.z;
        P float d = g160.w == 0.0f ? 1.0f : g160.w;
        d20 = fmin_c(fmin_c(fmin_c(a, b), c), d);                 // 0x320, 0x328
    }

    // 0x338-0x560: the distances, the ray, the dither.
    float4 b28 = float4(raw_f(b40, 0x28u), raw_f(b40, 0x2cu), raw_f(b40, 0x30u), raw_f(b40, 0x34u));
    Texture2D<float4> te0 = ResourceDescriptorHeap[sB_e0];
    Texture2D<float4> t60 = ResourceDescriptorHeap[sB_60];
    Texture2DArray<float4> noise = ResourceDescriptorHeap[sA_780];
    float s25e = te0.SampleLevel(samp_a, float2(k.u, k.v), 0.0f).y;               // 0x37c
    float b8 = raw_f(b40, 0x8u), bc = raw_f(b40, 0xcu);
    P float k1 = bc + 1.0f;                                       // 0x384
    k.o19 = t60.SampleLevel(samp_a, float2(ou, ov), 0.0f).x;      // 0x3a0
    P float r21 = rcp_c(k1 - d21);                                // 0x39c, 0x3ac
    k.z21 = lmul(b8, r21);                                        // 0x3b0
    d20 = fmax_c(d20, s25e);                                      // 0x3cc
    k.o20 = d20;
    P float r20 = rcp_c(k1 - d20);                                // 0x3d0, 0x3e0
    P float r19 = rcp_c(k1 - k.o19);                              // 0x3dc, 0x3e4
    P float z20 = lmul(b8, r20);                                  // 0x3e8
    P float z19 = lmul(b8, r19);                                  // 0x3ec
    bool use20 = (0.0f != d20) && (d20 <= d21);                   // 0x3d4, 0x3f0, 0x3fc
    P float dd = fmin_c(z19, z20);                                // 0x3f8
    k.dist = use20 ? dd : z19;                                    // 0x404
    k.go = marks != 0u;                                           // 0x428: a mark's lane keeps the defaults
    float nz = noise.Load(int4(k.px & 63u, k.py & 63u, 1, 0)).x;  // 0x494
    float b10 = raw_f(b40, 0x10u), b14 = raw_f(b40, 0x14u), b18 = raw_f(b40, 0x18u), b1c = raw_f(b40, 0x1cu);
    float b20 = raw_f(b40, 0x20u), b24 = raw_f(b40, 0x24u);
    P float vf = 1.0f - k.v;                                      // 0x4a0
    P float ndcx = mad(k.u, 2.0f, -1.0f);                         // 0x4ac
    P float dl = k.dist - k.z21;                                  // 0x4bc
    P float ndcy = mad(vf, 2.0f, -1.0f);                          // 0x4c0
    uint frame = cbv_u(b2c0, 0x0u) & 63u;                         // 0x4c8, 0x528
    P float rx = mad(ndcy, b14, b18);                             // 0x4d0
    P float ry = mad(ndcy, b20, b24);                             // 0x4d8
    P float rz = mad(ndcy, b28.y, b28.z);                         // 0x4e4
    ry = mad(b1c, ndcx, ry);                                      // 0x4ec
    rx = mad(b10, ndcx, rx);                                      // 0x4f0
    rz = mad(b28.x, ndcx, rz);                                    // 0x504
    P float l2 = lmul(ry, ry);                                    // 0x508
    k.posy = lmul(ry, k.z21);                                     // 0x514
    k.dlim = fmax_c(0.0f, dl);                                    // 0x518
    k.posz = lmul(rz, k.z21);                                     // 0x51c
    l2 = mad(rx, rx, l2);                                         // 0x520
    l2 = mad(rz, rz, l2);                                         // 0x52c
    P float fr = float(frame & 0xffu);                            // 0x530
    P float rl = rsqrt(l2);                                       // 0x53c
    k.posx = lmul(rx, k.z21);                                     // 0x540
    P float nx = lmul(rl, rx);                                    // 0x548
    P float ny = lmul(rl, ry);                                    // 0x54c
    P float nzz = lmul(rl, rz);                                   // 0x550
    k.n = float3(nx, ny, nzz);
    P float dn = mad(asfloat(0x3f1e377au), fr, nz);               // 0x558
    k.dither = fract_c(dn);                                       // 0x560

    // 0x814-0x9c0: the near point, the water's level, the water mask, the view, the sun's colour and phase.
    Cbv b2a0 = cB_2a0;
    Raw a220 = rA_220;
    Raw b0 = rB_0;
    float b44 = raw_f(b40, 0x44u), b48 = raw_f(b40, 0x48u);
    float3 c0 = float3(cbv_f(b2a0, 0xc0u), cbv_f(b2a0, 0xc4u), cbv_f(b2a0, 0xc8u));
    P float p0z = k.posz - c0.z;                                  // 0x830
    P float p0x = k.posx - c0.x;                                  // 0x834
    P float p0y = k.posy - c0.y;                                  // 0x838
    k.p0 = float3(p0x, p0y, p0z);
    // 0x83c-0x860: in front, the level is the near point's own; else B+0x2c0 [0xd8].
    k.surf = front ? p0z : cbv_f(b2c0, 0xd8u);
    P float ws;
    if (front) {                                                  // 0x868
        Texture2D<float4> t1a0 = ResourceDescriptorHeap[sB_1a0];
        ws = t1a0.SampleLevel(samp_a, float2(ou, ov), 0.0f).y;    // 0x8b4
    } else {
        Texture2D<float4> t80 = ResourceDescriptorHeap[sB_80];
        ws = t80.SampleLevel(samp_a, float2(ou, ov), 0.0f).x;     // 0x90c
    }
    uint m = uint(lmul(asfloat(0x437f0000u), ws));                // 0x920, 0x92c
    int idx49 = -1;
    P float mv = 0.0f;
    if ((m & 64u) == 0u) {                                        // 0x93c
        mv = sat(lmul(asfloat(0x3c820821u), float((m & 63u) & 0xffu)));   // 0x940, 0x948
        mv = lmul(mv, mv);                                        // 0x954
    } else {
        idx49 = int(m & 63u);                                     // 0x934
    }
    k.mskv = mv;
    P float v2 = lmul(ny, ny);                                    // 0x974
    v2 = mad(nx, nx, v2);                                         // 0x9d0
    v2 = mad(nzz, nzz, v2);                                       // 0x9dc
    P float vl = rsqrt(v2);                                       // 0x9e8
    float4 a0a = float4(cbv_f(b2a0, 0xa0u), cbv_f(b2a0, 0xa4u), cbv_f(b2a0, 0xa8u), 0.0f);
    k.sun_dir = float3(raw_f(a180, 0xecu), raw_f(a180, 0xf0u), raw_f(a180, 0xf4u));
    float4 sb0 = float4(raw_f(b0, 0x12cu), raw_f(b0, 0x130u), raw_f(b0, 0x134u), 0.0f);
    float s55 = cbv_f(b2c0, 0xe8u);
    P float vy = lmul(vl, ny);                                    // 0xa50
    P float fogt = lmul(asfloat(0xb903126fu), c0.z);              // 0x9ec
    fogt = log2(fogt);                                            // 0xa0c
    uint s53 = cbv_u(a980, 0x73cu);
    float3 c730 = float3(cbv_f(a980, 0x730u), cbv_f(a980, 0x734u), cbv_f(a980, 0x738u));
    float3 c740 = float3(cbv_f(a980, 0x740u), cbv_f(a980, 0x744u), cbv_f(a980, 0x748u));
    P float gph = clamp(k.sun_dir.z, asfloat(0x38d1b717u), 1.0f);  // 0xa3c
    float a220_54 = raw_f(a220, 0x54u);
    P float d37 = lmul(a0a.y, k.posy);                            // 0xa34
    P float cs = lmul(k.sun_dir.y, vy);                           // 0xa68
    P float omg = 1.0f - gph;                                     // 0xa5c
    fogt = lmul(0.25f, fogt);                                     // 0xa48
    P float vx = lmul(vl, nx);                                    // 0xa38
    d37 = mad(k.posx, -a0a.x, -d37);                              // 0xa54
    P float vz = lmul(vl, nzz);                                   // 0xa60
    k.view = float3(vx, vy, vz);
    P float omg2 = lmul(omg, omg);                                // 0xa74
    fogt = exp2(fogt);                                            // 0xa64
    cs = mad(k.sun_dir.x, vx, cs);                                // 0xa80
    P float g98 = lmul(asfloat(0x3f7ae148u), omg);                // 0xa78
    d37 = mad(-k.posz, a0a.z, d37);                               // 0xa6c
    k.d37 = d37;
    P float omg4 = lmul(omg2, omg2);                              // 0xa8c
    cs = mad(k.sun_dir.z, vz, cs) * 2.0f;                         // 0xaa8 mul:2
    Texture1D<float4> t880 = ResourceDescriptorHeap[sA_880];
    float3 sunc = t880.SampleLevel(samp_b, fogt, 0.0f).xyz;       // 0xa94
    P float sunk = mad(-omg4, g98, asfloat(0x3f7ae148u));         // 0xab0
    bool bit3_clear = (s53 & 8u) == 0u;                           // 0xa88, 0xac4
    bool f40 = (s53 & 40u) == 40u;
    bool f16 = (s53 & 16u) != 0u;

    // 0xacc-0x1130: the scattering colours, per lane: from the record of the mask's index, or from the maps.
    P float3 sa, ea, sb, eb;
    P float sck = 0.0f;
    uint bit2 = 0u;
    if (idx49 > -1) {
        // 0xad4-0xcfc
        sa = c730; ea = c740; sb = c730; eb = c740;
        if (!bit3_clear) {
            Raw a20 = rA_20;
            uint base = uint(idx49) * 64u;                        // buffer_load idxen: the translation's stride 64
            uint w = raw_u(a20, base + 24u);                      // 0xb44
            if (w != 0u) {
                float3 pp = float3(raw_f(a20, base), raw_f(a20, base + 4u), raw_f(a20, base + 8u));
                float3 ss = float3(raw_f(a20, base + 12u), raw_f(a20, base + 16u), raw_f(a20, base + 20u));
                float4 rr = float4(raw_f(a20, base + 28u), raw_f(a20, base + 32u), raw_f(a20, base + 36u), raw_f(a20, base + 40u));
                float3 qq = float3(raw_f(a20, base + 44u), raw_f(a20, base + 48u), raw_f(a20, base + 52u));
                bool bit1 = ((w >> 1u) & 1u) == 1u;
                sa = pp; ea = ss;
                sb = bit1 ? rr.yzw : pp;
                eb = bit1 ? qq : ss;
                sck = bit1 ? rr.x : 0.0f;
                bit2 = (w >> 2u) & 1u;
            } else {
                sa = 0.0f; ea = 0.0f; sb = 0.0f; eb = 0.0f; sck = 0.0f; bit2 = 0u;
            }
        }
        if (f40) {
            sa = float3(lmul(c730.x, sa.x), lmul(c730.y, sa.y), lmul(c730.z, sa.z));
            ea = float3(lmul(c740.x, ea.x), lmul(c740.y, ea.y), lmul(c740.z, ea.z));
        }
        if (f16) {
            float4 c700 = float4(cbv_f(a980, 0x700u), cbv_f(a980, 0x704u), cbv_f(a980, 0x708u), cbv_f(a980, 0x70cu));
            float3 c710 = float3(cbv_f(a980, 0x710u), cbv_f(a980, 0x714u), cbv_f(a980, 0x718u));
            sa = float3(mad(c700.w, c700.x - sa.x, sa.x), mad(c700.w, c700.y - sa.y, sa.y), mad(c700.w, c700.z - sa.z, sa.z));
            ea = float3(mad(c700.w, c710.x - ea.x, ea.x), mad(c700.w, c710.y - ea.y, ea.y), mad(c700.w, c710.z - ea.z, ea.z));
        }
        ea = float3(fmax_c(ea.x, sa.x), fmax_c(ea.y, sa.y), fmax_c(ea.z, sa.z));   // 0xc54-0xc5c
        if (f40) {
            sb = float3(lmul(c730.x, sb.x), lmul(c730.y, sb.y), lmul(c730.z, sb.z));
            eb = float3(lmul(c740.x, eb.x), lmul(c740.y, eb.y), lmul(c740.z, eb.z));
        }
        if (f16) {
            float4 c700 = float4(cbv_f(a980, 0x700u), cbv_f(a980, 0x704u), cbv_f(a980, 0x708u), cbv_f(a980, 0x70cu));
            float3 c710 = float3(cbv_f(a980, 0x710u), cbv_f(a980, 0x714u), cbv_f(a980, 0x718u));
            sb = float3(mad(c700.w, c700.x - sb.x, sb.x), mad(c700.w, c700.y - sb.y, sb.y), mad(c700.w, c700.z - sb.z, sb.z));
            eb = float3(mad(c700.w, c710.x - eb.x, eb.x), mad(c700.w, c710.y - eb.y, eb.y), mad(c700.w, c710.z - eb.z, eb.z));
        }
        eb = float3(fmax_c(eb.x, sb.x), fmax_c(eb.y, sb.y), fmax_c(eb.z, sb.z));   // 0xcd8-0xce0
    } else {
        // 0xd08-0x1130
        sa = c730; sb = c740;
        if (!bit3_clear) {
            Cbv a9c0 = cA_9c0;
            int qxi = int(lmul(b44, k.u)) & 63;                   // 0xd58-0xd6c
            int qyi = int(lmul(b48, k.v)) & 63;
            float n2 = noise.Load(int4(qxi, qyi, 2, 0)).x;        // 0xd70
            float n1 = noise.Load(int4(qxi, qyi, 1, 0)).x;        // 0xd7c
            P float pl = lmul(k.posy, k.posy);                    // 0xd9c
            pl = mad(k.posx, k.posx, pl);
            pl = mad(k.posz, k.posz, pl);
            pl = sqrt(pl);                                        // 0xdc8
            float s76 = cbv_f(b2c0, 0x98u), s77 = cbv_f(b2c0, 0x9cu);
            uint s16f = raw_u(a1e0, 0x5f0u) & 63u;                // 0xd4c, 0xda0
            float c0_ = cbv_f(a9c0, 0x0u), c4 = cbv_f(a9c0, 0x4u), c8 = cbv_f(a9c0, 0x8u), cc = cbv_f(a9c0, 0xcu);
            float c10 = cbv_f(a9c0, 0x10u), c14 = cbv_f(a9c0, 0x14u), c18 = cbv_f(a9c0, 0x18u), c1c = cbv_f(a9c0, 0x1cu);
            P float jr = rcp_c(s77) * 4.0f;                       // 0xdd8
            P float fr2 = float(s16f & 0xffu);                    // 0xda4
            pl = pl - s77;                                        // 0xde0
            jr = isinf(jr) ? abs(jr) : jr;                        // 0xde4-0xdf8
            jr = sat(lmul(jr, pl));                               // 0xe0c
            P float r1c = rcp_c(c1c);                             // 0xe00
            P float hx = lmul(c18, 0.5f);                         // 0xe04
            jr = lmul(s76, jr);                                   // 0xe18
            P float r18 = rcp_c(c18);                             // 0xe14
            hx = rcp_c(hx);                                       // 0xe1c
            P float j2 = mad(asfloat(0x3f1e377au), fr2, n2);      // 0xe24
            P float j1 = mad(asfloat(0x3f1e377au), fr2, n1);      // 0xe30
            P float rcc = rcp_c(cc);                              // 0xe38
            j2 = fract_c(j2);                                     // 0xe40
            j1 = fract_c(j1);                                     // 0xe44
            P float r8 = rcp_c(c8);                               // 0xe48
            j2 = mad(j2, 2.0f, -1.0f);                            // 0xe54
            j1 = mad(j1, 2.0f, -1.0f);                            // 0xe5c
            P float oy = mad(jr, j2, k.p0.y);                     // 0xe64
            P float ox = mad(jr, j1, k.p0.x);                     // 0xe6c
            P float ay = mad(-(oy - c4), rcc, 1.0f);              // 0xe74, 0xe8c
            P float ax = lmul(ox - c0_, r8);                      // 0xe78, 0xe94
            P float by = mad(-(oy - c14), r1c, 1.0f);             // 0xe7c, 0xe98
            P float bx = lmul(ox - c10, r18);                     // 0xe80, 0xea0
            P float ey = mad(c1c, -0.5f, oy);                     // 0xea8
            P float ex = mad(c18, -0.5f, ox);                     // 0xebc
            Texture2D<float4> t440 = ResourceDescriptorHeap[sA_440];
            Texture2D<float4> t660 = ResourceDescriptorHeap[sA_660];
            Texture2D<float4> t3e0 = ResourceDescriptorHeap[sA_3e0];
            Texture2D<float4> t900 = ResourceDescriptorHeap[sA_900];
            float4 x440 = t440.SampleLevel(samp_b, float2(ax, ay), 0.0f);   // 0xeb0
            float4 x660 = t660.SampleLevel(samp_b, float2(bx, by), 0.0f);   // 0xec4
            float4 x3e0 = t3e0.SampleLevel(samp_b, float2(ax, ay), 0.0f);   // 0xed0
            float4 x900 = t900.SampleLevel(samp_b, float2(bx, by), 0.0f);   // 0xedc
            P float hy = lmul(c1c, 0.5f);                         // 0xee8
            ex = ex - c10;                                        // 0xef0
            ey = ey - c14;                                        // 0xef4
            hy = rcp_c(hy);                                       // 0xef8
            P float ux = sat(lmul(abs(ex), hx));                  // 0xefc
            P float uy = sat(lmul(abs(ey), hy));                  // 0xf04
            P float t = fmax_c(ux, uy);                           // 0xf0c
            t = t + asfloat(0xbf4ccccdu);                         // 0xf10
            t = sat(lmul(asfloat(0x40a00001u), t));               // 0xf18
            P float t2 = lmul(t, t);                              // 0xf24
            t = mad(-2.0f, t, 3.0f);                              // 0xf28
            t = lmul(t2, t);                                      // 0xf30
            P float4 a = float4(mad(t, x440.x - x660.x, x660.x), mad(t, x440.y - x660.y, x660.y),
                                mad(t, x440.z - x660.z, x660.z), mad(t, x440.w - x660.w, x660.w));   // 0xf38-0xf74
            P float4 b = float4(mad(t, x3e0.x - x900.x, x900.x), mad(t, x3e0.y - x900.y, x900.y),
                                mad(t, x3e0.z - x900.z, x900.z), mad(t, x3e0.w - x900.w, x900.w));   // 0xf4c-0xf94
            sa = float3(lmul(a.x, a.w), lmul(a.y, a.w), lmul(a.z, a.w));    // 0xf9c-0xfa4
            sb = float3(lmul(b.x, b.w), lmul(b.y, b.w), lmul(b.z, b.w));    // 0xfa8-0xfb0
        }
        // 0xfb4
        if (f40) {
            sa = float3(lmul(c730.x, sa.x), lmul(c730.y, sa.y), lmul(c730.z, sa.z));
            sb = float3(lmul(c740.x, sb.x), lmul(c740.y, sb.y), lmul(c740.z, sb.z));
        }
        if (f16) {
            float4 c700 = float4(cbv_f(a980, 0x700u), cbv_f(a980, 0x704u), cbv_f(a980, 0x708u), cbv_f(a980, 0x70cu));
            float3 c710 = float3(cbv_f(a980, 0x710u), cbv_f(a980, 0x714u), cbv_f(a980, 0x718u));
            sa = float3(mad(c700.w, c700.x - sa.x, sa.x), mad(c700.w, c700.y - sa.y, sa.y), mad(c700.w, c700.z - sa.z, sa.z));
            sb = float3(mad(c700.w, c710.x - sb.x, sb.x), mad(c700.w, c710.y - sb.y, sb.y), mad(c700.w, c710.z - sb.z, sb.z));
        }
        // 0x102c-0x1130: here sb is the extinction of the first set.
        Cbv a9a0 = cA_9a0;
        ea = float3(fmax_c(sb.x, sa.x), fmax_c(sb.y, sa.y), fmax_c(sb.z, sa.z));   // 0x1044-0x104c
        P float rz3 = rcp_c(ea.z);                                // 0x1054
        P float dyy = ea.y - sa.y;                                // 0x1058
        P float dxx = ea.x - sa.x;                                // 0x105c
        P float dzz = ea.z - sa.z;                                // 0x1060
        P float ry3 = rcp_c(ea.y);                                // 0x1064
        P float fz = sat(lmul(sa.z, rz3));                        // 0x1068
        float4 c190 = float4(cbv_f(a9a0, 0x190u), cbv_f(a9a0, 0x194u), cbv_f(a9a0, 0x198u), cbv_f(a9a0, 0x19cu));
        float2 c180 = float2(cbv_f(b2c0, 0x180u), cbv_f(b2c0, 0x184u));
        P float fy3 = sat(lmul(sa.y, ry3));                       // 0x1094
        P float tx = sat(mad(k.p0.x, c190.x, c190.z));            // 0x10a0
        P float ty = sat(mad(k.p0.y, c190.y, c190.w));            // 0x10a8
        P float sk = lmul(asfloat(0x40bf4000u), c180.x);          // 0x10c4
        Texture2D<float4> t920 = ResourceDescriptorHeap[sA_920];
        float sz = t920.SampleLevel(samp_a, float2(tx, ty), 0.0f).z;    // 0x10d0
        P float rx3 = rcp_c(ea.x);                                // 0x10dc
        P float wt = sat(1.0f - c180.y);                          // 0x10e0
        P float fx3 = sat(lmul(sa.x, rx3));                       // 0x10f0
        sz = lmul(sk, sz);                                        // 0x10fc
        sb = float3(mad(fx3, sz, sa.x), mad(fy3, sz, sa.y), mad(fz, sz, sa.z));    // 0x1104-0x1114
        sck = 1.0f;                                               // 0x111c
        eb = float3(mad(wt, dxx, sb.x), mad(wt, dyy, sb.y), mad(wt, dzz, sb.z));   // 0x1120-0x1130
    }
    k.sa = sa; k.ea = ea; k.sb = sb; k.eb = eb; k.sck = sck;
    float3 c750 = float3(cbv_f(a980, 0x750u), cbv_f(a980, 0x754u), cbv_f(a980, 0x758u));
    k.g750 = c750.x;

    // 0x1138-0x1248: the current's offset, per lane.
    float4 a344 = float4(raw_f(a1e0, 0x344u), raw_f(a1e0, 0x348u), raw_f(a1e0, 0x34cu), raw_f(a1e0, 0x350u));
    float4 cab8 = float4(cbv_f(a980, 0xab8u), cbv_f(a980, 0xabcu), cbv_f(a980, 0xac0u), cbv_f(a980, 0xac4u));
    k.s48 = cab8.x; k.s49 = cab8.y;
    P float iw = rcp_c(a344.z - a344.x);                          // 0x1164, 0x1174
    P float wy = lmul(k.p0.y - a344.y, iw);                       // 0x1170, 0x1178
    P float wx = lmul(k.p0.x - a344.x, iw);                       // 0x116c, 0x117c
    P float cx = lmul(asfloat(0x3dcccccdu), cab8.w);              // 0x1180
    P float sy0 = sat(wy);                                        // 0x118c
    P float sx0 = sat(wx);                                        // 0x1194
    P float cy = lmul(asfloat(0x3dcccccdu), cab8.z);              // 0x11ac
    P float wk = 0.5f;                                            // 0x11b8
    if (wy == sy0 && wx == sx0) {                                 // 0x11a0-0x11c0
        Texture2D<float4> t700 = ResourceDescriptorHeap[sA_700];
        P float ex2 = mad(wx, 2.0f, -1.0f);                       // 0x11e8
        float3 w3 = t700.SampleLevel(samp_b, float2(wx, wy), 0.0f).xyz;   // 0x11f4
        P float ey2 = mad(wy, 2.0f, -1.0f);                       // 0x1200
        P float oy2 = -1.0f - cx;                                 // 0x1208
        P float e = fmax_c(abs(ex2), abs(ey2));                   // 0x120c
        P float ox2 = -1.0f - cy;                                 // 0x1214
        e = 1.0f - e;                                             // 0x1218
        e = sat(lmul(5.0f, e));                                   // 0x121c
        ox2 = mad(2.0f, w3.x, ox2);                               // 0x122c
        oy2 = mad(2.0f, w3.y, oy2);                               // 0x1230
        P float oz2 = -0.5f + w3.z;                               // 0x1234
        cy = mad(ox2, e, cy);                                     // 0x1238
        cx = mad(oy2, e, cx);                                     // 0x123c
        wk = mad(oz2, e, 0.5f);                                   // 0x1240
    }

    // 0x124c-0x1668: the phases, the hash of the cell for the caustics' offsets.
    float s29 = raw_f(a1e0, 0x608u);
    float s28 = cbv_f(a980, 0x72cu);
    float4 c760 = float4(cbv_f(a980, 0x760u), cbv_f(a980, 0x764u), cbv_f(a980, 0x768u), cbv_f(a980, 0x76cu));
    float s34 = cbv_f(a980, 0xa08u);
    k.c760y = c760.y; k.c760z = c760.z; k.c760w = c760.w;
    float g1 = c750.y, g2 = c750.z;
    P float h51 = lmul(0.5f, k.g750);                             // 0x1284
    P float q49 = mad(g1, g1, 1.0f);                              // 0x1288
    P float h35 = lmul(0.5f, g1);                                 // 0x1290
    P float h52 = lmul(0.5f, g2);                                 // 0x1294
    P float q50 = mad(g2, g2, 1.0f);                              // 0x1298
    P float q53 = mad(h51, h51, 1.0f);                            // 0x12a0
    q49 = mad(-cs, g1, q49);                                      // 0x12a8
    P float q53b = mad(h35, h35, 1.0f);                           // 0x12b0
    P float q53c = mad(h52, h52, 1.0f);                           // 0x12b8
    q50 = mad(-cs, g2, q50);                                      // 0x12c0
    q53 = mad(-cs, h51, q53);                                     // 0x12c8
    q49 = log2(q49);                                              // 0x12d0
    q53b = mad(-cs, h35, q53b);                                   // 0x12e0
    q53c = mad(-cs, h52, q53c);                                   // 0x12e8
    P float o51 = mad(-h51, h51, 1.0f);                           // 0x12f0
    q53 = log2(q53);                                              // 0x12f8
    P float q48 = mad(k.g750, k.g750, 1.0f);                      // 0x12fc
    P float o35 = mad(-h35, h35, 1.0f);                           // 0x1304
    P float o52 = mad(-h52, h52, 1.0f);                           // 0x130c
    q53b = log2(q53b);                                            // 0x131c
    q49 = lmul(1.5f, q49);                                        // 0x1320
    q48 = mad(-cs, k.g750, q48);                                  // 0x1328
    q53 = lmul(1.5f, q53);                                        // 0x1340
    q53c = log2(q53c);                                            // 0x1348
    q53b = lmul(1.5f, q53b);                                      // 0x1354
    P float ux4 = mad(asfloat(0x3dcbb7e4u), s29, k.p0.x);         // 0x1360
    P float uy4 = mad(asfloat(0x3dcbb7e4u), s29, k.p0.y);         // 0x136c
    q53 = exp2(q53);                                              // 0x1378
    ux4 = lmul(asfloat(0x3c5a740eu), ux4);                        // 0x137c
    uy4 = lmul(asfloat(0x3c5a740eu), uy4);                        // 0x1384
    q49 = exp2(q49);                                              // 0x138c
    q53c = lmul(1.5f, q53c);                                      // 0x1390
    Texture2D<float4> t4a0 = ResourceDescriptorHeap[sA_4a0];
    float swy = t4a0.SampleLevel(samp_e, float2(ux4, uy4), 0.0f).y;   // 0x1398
    q53 = rcp_c(q53);                                             // 0x13a4
    P float q53d = lmul(0.25f, k.g750);                           // 0x13a8
    cy = lmul(c760.y, cy);                                        // 0x13b0
    cx = lmul(c760.y, cx);                                        // 0x13b4
    q53b = exp2(q53b);                                            // 0x13b8
    q53c = exp2(q53c);                                            // 0x13bc
    P float p51 = lmul(o51, q53);                                 // 0x13c0
    P float q54 = lmul(0.25f, g1);                                // 0x13c4
    P float o44 = mad(-g1, g1, 1.0f);                             // 0x13cc
    q49 = rcp_c(q49);                                             // 0x13d4
    q50 = log2(q50);                                              // 0x13d8
    q53b = rcp_c(q53b);                                           // 0x13dc
    P float p44 = lmul(o44, q49);                                 // 0x13e0
    P float q30 = mad(q54, q54, 1.0f);                            // 0x13e4
    q53c = rcp_c(q53c);                                           // 0x13ec
    q50 = lmul(1.5f, q50);                                        // 0x13f0
    q30 = mad(-cs, q54, q30);                                     // 0x13f8
    P float o54 = mad(-q54, q54, 1.0f);                           // 0x1400
    q48 = log2(q48);                                              // 0x1408
    P float p35 = lmul(o35, q53b);                                // 0x140c
    P float q35 = lmul(0.25f, g2);                                // 0x1410
    P float o45 = mad(-g2, g2, 1.0f);                             // 0x1418
    q50 = exp2(q50);                                              // 0x1420
    P float p52 = lmul(o52, q53c);                                // 0x1424
    P float q49b = mad(q53d, q53d, 1.0f);                         // 0x1428
    P float q50b = mad(q35, q35, 1.0f);                           // 0x1430
    q30 = log2(q30);                                              // 0x1438
    q48 = lmul(1.5f, q48);                                        // 0x143c
    q49b = mad(-cs, q53d, q49b);                                  // 0x1444
    q50b = mad(-cs, q35, q50b);                                   // 0x144c
    q50 = rcp_c(q50);                                             // 0x1454
    q49b = log2(q49b);                                            // 0x1458
    q30 = lmul(1.5f, q30);                                        // 0x145c
    P float o50 = mad(-q53d, q53d, 1.0f);                         // 0x1464
    q48 = exp2(q48);                                              // 0x146c
    P float p45 = lmul(o45, q50);                                 // 0x1470
    p44 = lmul(asfloat(0x3da2f983u), p44);                        // 0x1474
    q30 = exp2(q30);                                              // 0x147c
    q49b = lmul(1.5f, q49b);                                      // 0x1480
    p45 = lmul(asfloat(0x3da2f983u), p45);                        // 0x1488
    P float o40 = mad(-k.g750, k.g750, 1.0f);                     // 0x1490
    p44 = mad(asfloat(0x3d22f983u), p35, p44);                    // 0x1498
    q48 = rcp_c(q48);                                             // 0x14a0
    p45 = mad(asfloat(0x3d22f983u), p52, p45);                    // 0x14a4
    q50b = log2(q50b);                                            // 0x14ac
    q49b = exp2(q49b);                                            // 0x14b0
    P float p48 = lmul(o40, q48);                                 // 0x14b4
    P float o35b = mad(-q35, q35, 1.0f);                          // 0x14b8
    q30 = rcp_c(q30);                                             // 0x14c0
    q50b = lmul(1.5f, q50b);                                      // 0x14c4
    p48 = lmul(asfloat(0x3da2f983u), p48);                        // 0x14cc
    q49b = rcp_c(q49b);                                           // 0x14d4
    p48 = mad(asfloat(0x3d22f983u), p51, p48);                    // 0x14d8
    q50b = exp2(q50b);                                            // 0x14e0
    P float p29 = lmul(o54, q30);                                 // 0x14e4
    P float p49 = lmul(o50, q49b);                                // 0x14e8
    p44 = mad(asfloat(0x3ca2f983u), p29, p44);                    // 0x14ec
    q50b = rcp_c(q50b);                                           // 0x14f4
    p48 = mad(asfloat(0x3ca2f983u), p49, p48);                    // 0x14f8
    P float p30 = lmul(o35b, q50b);                               // 0x1500
    p45 = mad(asfloat(0x3ca2f983u), p30, p45);                    // 0x1504
    k.ph_a = p48; k.ph_b = p44; k.ph_c = p45;
    P float wv5 = mad(swy, 2.0f, -1.0f);                          // 0x1510
    wv5 = mad(s29, 0.15915494f, wv5);                             // 0x1518
    uint a0 = uint(wv5);                                          // 0x1520
    k.s46 = fract_c(wv5);                                         // 0x1524

    const uint M = 0xc083c5u, C = 0x3c6ef35fu;
    uint h0 = C + (a0 & 0xffffffu) * M;                           // 0x152c
    uint h1 = C + ((a0 + 1u) & 0xffffffu) * M;                    // 0x1538
    uint h2 = C + (h0 & 0xffffffu) * M;
    uint h3 = C + (h1 & 0xffffffu) * M;
    h0 = h0 + (h2 & 0xffffffu) * M;
    h1 = h1 + (h3 & 0xffffffu) * M;
    h2 = h2 + (h0 & 0xffffffu) * M;
    h3 = h3 + (h1 & 0xffffffu) * M;
    uint x29 = h0 ^ (h0 >> 12u);                                  // 0x159c
    uint x31 = h2 ^ (h2 >> 12u);
    uint x30 = h1 ^ (h1 >> 12u);
    uint x35 = h3 ^ (h3 >> 12u);
    x29 = mad_u24(M, x31, x29);                                   // 0x15b0
    x30 = mad_u24(M, x35, x30);                                   // 0x15bc
    x31 = mad_u24(M, x29, x31);                                   // 0x15c8
    x35 = mad_u24(M, x30, x35);                                   // 0x15e0
    uint y29 = (x29 & 0xffffffu) ^ (x29 >> 12u);                  // 0x1610
    uint y31 = (x31 & 0xffffffu) ^ (x31 >> 12u);                  // 0x1614
    uint y52 = (x30 & 0xffffffu) ^ (x30 >> 12u);                  // 0x1618
    uint y35 = (x35 & 0xffffffu) ^ (x35 >> 12u);                  // 0x1628
    k.ds_supply = x30 & 0xffffffu;                                // 0x15f8
    P float k58 = lmul(asfloat(0x3e0e9a52u), s28);                // 0x161c
    P float v71 = asfloat(0xc2480000u) + s34;                     // 0x1638
    P float j67 = lmul(asfloat(0x33800000u), float(y29));         // 0x1648
    P float j68 = lmul(asfloat(0x33800000u), float(y31));         // 0x1650
    P float j69 = lmul(asfloat(0x33800000u), float(y52));         // 0x1658
    P float j70 = lmul(asfloat(0x33800000u), float(y35));         // 0x1664

    // 0x166c-0x1c00: the shadow of the detail map along the sun, for points above A+0x980 [0xa08] - 50.
    k.ds_in = d37 > v71;
    k.ds_t7 = 0.0f; k.ds_p7 = 0.0f; k.ds_ramp = 0.0f;
    if (k.ds_in) {
        Cbv b2e0 = cB_2e0;
        P float dx_ = 0.0f - raw_f(b0, 0x110u);                   // 0x169c
        P float dy_ = 0.0f - raw_f(b0, 0x114u);                   // 0x16a4
        P float dz_ = 0.0f - raw_f(b0, 0x118u);                   // 0x16ac
        if (cbv_u(b2e0, 0xa8u) != 0u) {                           // 0x16b4
            float sac = cbv_f(b2e0, 0xacu);
            uint iy = (uint(int(lmul(b48, k.v))) << 7u) & 0x3f80u;            // 0x16ec-0x1714
            uint ix = uint(int(lmul(b44, k.u))) & 0x7fu;
            uint iz = (raw_u(a1e0, 0x5f0u) << 14u) & 0xc000u;     // 0x16d8-0x16f8
            Buffer<float4> t2e0 = ResourceDescriptorHeap[sA_2e0];
            uint wq = asuint(t2e0.Load(int(ix | iz | iy)).x);   // 0x172c
            float4 cd0 = float4(cbv_f(b2e0, 0xd0u), cbv_f(b2e0, 0xd4u), cbv_f(b2e0, 0xd8u), 0.0f);
            float4 ce0 = float4(cbv_f(b2e0, 0xe0u), cbv_f(b2e0, 0xe4u), cbv_f(b2e0, 0xe8u), 0.0f);
            P float qa = float(wq & 0xffu) + 0.5f;                // 0x1740, 0x174c
            P float qb = float((wq >> 8u) & 0xffu) + 0.5f;        // 0x1744, 0x1748
            qa = mad(asfloat(0x3c000000u), qa, -1.0f);            // 0x175c
            qb = mad(asfloat(0x3c000000u), qb, -1.0f);            // 0x1750
            P float ang, rr;
            if (abs(qa) > abs(qb)) {                              // 0x1768
                ang = lmul(asfloat(0x3f490fdbu), lmul(qb, rcp_c(qa)));          // 0x1770-0x1778
                rr = qa;
            } else {
                ang = mad(lmul(qa, rcp_c(qb)), asfloat(0xbf490fdbu), asfloat(0x3fc90fdbu));   // 0x1788-0x179c
                rr = qb;
            }
            P float tr = lmul(0.15915494f, ang);                  // 0x17b0
            rr = lmul(sac, rr);                                   // 0x17b4
            tr = trunc(tr);                                       // 0x17b8
            tr = mad(ang, 0.15915494f, -tr);                      // 0x17bc
            P float rs = lmul(rr, sin_c(tr));                     // 0x17c4, 0x17cc
            P float rc = lmul(rr, cos_c(tr));                     // 0x17c8, 0x17d0
            P float q = mad(-rs, rs, 1.0f);                       // 0x17d4
            P float ox = lmul(cd0.x, rc);                         // 0x17e0
            q = mad(-rc, rc, q);                                  // 0x17e4
            P float oy = lmul(cd0.y, rc);                         // 0x17ec
            P float oz = lmul(cd0.z, rc);                         // 0x17f0
            ox = mad(ce0.x, rs, ox);                              // 0x17f4
            q = sqrt(q);                                          // 0x17f8
            oy = mad(ce0.y, rs, oy);                              // 0x17fc
            oz = mad(ce0.z, rs, oz);                              // 0x1800
            dx_ = mad(q, dx_, ox);                                // 0x1804
            dy_ = mad(q, dy_, oy);                                // 0x1808
            dz_ = mad(q, dz_, oz);                                // 0x180c
        }
        P float rz_ = rcp_c(abs(dz_));                            // 0x1824
        dx_ = lmul(asfloat(0x3d800000u), dx_);                    // 0x1834
        dy_ = lmul(asfloat(0x3d800000u), dy_);                    // 0x183c
        dz_ = lmul(asfloat(0x3d800000u), dz_);                    // 0x185c
        rz_ = lmul(asfloat(0x437a0000u), rz_);                    // 0x1864
        dx_ = lmul(dx_, rz_);                                     // 0x186c
        dy_ = lmul(dy_, rz_);                                     // 0x1870
        dz_ = lmul(dz_, rz_);                                     // 0x1874
        float4 e6e0 = float4(raw_f(a1e0, 0x6e0u), raw_f(a1e0, 0x6e4u), raw_f(a1e0, 0x6e8u), 0.0f);
        float4 e6ec = float4(raw_f(a1e0, 0x6ecu), raw_f(a1e0, 0x6f0u), raw_f(a1e0, 0x6f4u), 0.0f);
        Texture2D<float4> t8c0 = ResourceDescriptorHeap[sA_8c0];
        const float K1 = asfloat(0x3fa0902eu), K2 = asfloat(0x3f8f5c29u), K3 = asfloat(0x3fb3d4aeu), K4 = asfloat(0x3fc96915u);
        const float K5 = asfloat(0x3fe1946au), K6 = asfloat(0x3ffca639u), K7 = asfloat(0x400d7bceu);
        P float sx = lmul(e6e0.x, dx_);                           // 0x1890
        P float sy = lmul(e6e0.y, dy_);                           // 0x1894
        P float bu = mad(e6e0.x, k.p0.x, e6ec.x);                 // 0x1898
        P float bv = mad(e6e0.y, k.p0.y, e6ec.y);                 // 0x18a0
        P float bh = mad(e6e0.z, k.p0.z, e6ec.z);                 // 0x18a8
        P float s1x = lmul(K1, sx), s1y = lmul(K1, sy);           // 0x18b0, 0x18b8
        float h0_ = t8c0.SampleLevel(samp_d, float2(mad(sx, k.dither, bu), mad(sy, k.dither, bv)), 0.0f).x;   // 0x18e8
        bu = mad(e6e0.x, dx_, bu);                                // 0x18d0
        bv = mad(e6e0.y, dy_, bv);                                // 0x18d4
        P float s2x = lmul(K2, sx), s2y = lmul(K2, sy);           // 0x18d8, 0x18e0
        P float s3x = lmul(K3, sx), s3y = lmul(K3, sy);           // 0x18f4, 0x18fc
        float h1_ = t8c0.SampleLevel(samp_d, float2(mad(s2x, k.dither, bu), mad(s2y, k.dither, bv)), 0.0f).x;  // 0x1934
        bv = mad(K2, sy, bv);                                     // 0x1914
        bu = mad(K2, sx, bu);                                     // 0x191c
        P float s4x = lmul(K4, sx), s4y = lmul(K4, sy);           // 0x1924, 0x192c
        float h2_ = t8c0.SampleLevel(samp_d, float2(mad(s1x, k.dither, bu), mad(s1y, k.dither, bv)), 0.0f).x;  // 0x1960
        bv = mad(K1, sy, bv);                                     // 0x1950
        bu = mad(K1, sx, bu);                                     // 0x1958
        float h3_ = t8c0.SampleLevel(samp_d, float2(mad(s3x, k.dither, bu), mad(s3y, k.dither, bv)), 0.0f).x;  // 0x199c
        bv = mad(K1, s2y, bv);                                    // 0x197c
        bu = mad(K1, s2x, bu);                                    // 0x1984
        P float s5x = lmul(K5, sx), s5y = lmul(K5, sy);           // 0x198c, 0x1994
        float h4_ = t8c0.SampleLevel(samp_d, float2(mad(s4x, k.dither, bu), mad(s4y, k.dither, bv)), 0.0f).x;  // 0x19d8
        bu = mad(K1, s1x, bu);                                    // 0x19b8
        bv = mad(K1, s1y, bv);                                    // 0x19c0
        P float s6x = lmul(K6, sx), s6y = lmul(K6, sy);           // 0x19c8, 0x19d0
        float h5_ = t8c0.SampleLevel(samp_d, float2(mad(s5x, k.dither, bu), mad(s5y, k.dither, bv)), 0.0f).x;  // 0x1a14
        bv = mad(K1, s3y, bv);                                    // 0x19f4
        bu = mad(K1, s3x, bu);                                    // 0x19fc
        P float s7x = lmul(K7, sx), s7y = lmul(K7, sy);           // 0x1a04, 0x1a0c
        float h6_ = t8c0.SampleLevel(samp_d, float2(mad(s6x, k.dither, bu), mad(s6y, k.dither, bv)), 0.0f).x;  // 0x1a40
        bu = mad(K1, s4x, bu);                                    // 0x1a30
        bv = mad(K1, s4y, bv);                                    // 0x1a38
        float h7_ = t8c0.SampleLevel(samp_d, float2(mad(s7x, k.dither, bu), mad(s7y, k.dither, bv)), 0.0f).x;  // 0x1a54
        P float sz_ = lmul(e6e0.z, dz_);                          // 0x1a60
        P float r0 = mad(sz_, k.dither, bh);                      // 0x1a64
        bh = mad(e6e0.z, dz_, bh);                                // 0x1a6c
        P float s2z = lmul(K2, sz_), s1z = lmul(K1, sz_), s3z = lmul(K3, sz_), s4z = lmul(K4, sz_);   // 0x1a70-0x1a88
        P float r1 = mad(s2z, k.dither, bh);                      // 0x1a90
        bh = mad(K2, sz_, bh);                                    // 0x1a98
        P float t0 = h0_ > r0 ? 0.0f : 1.0f;                      // 0x1aa4, 0x1ab8
        P float r2 = mad(s1z, k.dither, bh);                      // 0x1aa8
        bh = mad(K1, sz_, bh);                                    // 0x1ab0
        P float t1 = h1_ > r1 ? 0.0f : 1.0f;                      // 0x1ac4, 0x1ac8
        P float r3 = mad(s3z, k.dither, bh);                      // 0x1ad8
        bh = mad(K1, s2z, bh);                                    // 0x1ae0
        P float pp = lmul(t1, t0);                                // 0x1ae8
        P float t2 = h2_ > r2 ? 0.0f : 1.0f;                      // 0x1ad4, 0x1aec
        P float s5z = lmul(K5, sz_);                              // 0x1afc
        pp = lmul(t2, pp);                                        // 0x1b04
        P float r4 = mad(s4z, k.dither, bh);                      // 0x1b08
        P float t3 = h3_ > r3 ? 0.0f : 1.0f;                      // 0x1af8, 0x1b10
        bh = mad(K1, s1z, bh);                                    // 0x1b18
        pp = lmul(t3, pp);                                        // 0x1b28
        P float r5 = mad(s5z, k.dither, bh);                      // 0x1b2c
        P float s6z = lmul(K6, sz_);                              // 0x1b34
        bh = mad(K1, s3z, bh);                                    // 0x1b3c
        P float t4 = h4_ > r4 ? 0.0f : 1.0f;                      // 0x1b24, 0x1b44
        P float s7z = lmul(K7, sz_);                              // 0x1b4c
        pp = lmul(t4, pp);                                        // 0x1b5c
        P float r6 = mad(s6z, k.dither, bh);                      // 0x1b60
        bh = mad(K1, s4z, bh);                                    // 0x1b68
        P float t5 = h5_ > r5 ? 0.0f : 1.0f;                      // 0x1b58, 0x1b70
        P float r7 = mad(s7z, k.dither, bh);                      // 0x1b80
        pp = lmul(t5, pp);                                        // 0x1b84
        P float t6 = h6_ > r6 ? 0.0f : 1.0f;                      // 0x1b7c, 0x1b88
        P float t7 = h7_ > r7 ? 0.0f : 1.0f;                      // 0x1b94, 0x1ba4
        pp = lmul(t6, pp);                                        // 0x1ba0
        P float rd = rcp_c(s34 - v71);                            // 0x1b98, 0x1bbc
        rd = isinf(rd) ? abs(rd) : rd;                            // 0x1bcc-0x1be8
        k.ds_ramp = sat(lmul(rd, d37 - v71));                     // 0x1b9c, 0x1bf4
        k.ds_t7 = t7; k.ds_p7 = pp;
    }

    // 0x1c0c-0x1c98: the map of A+0x9e0 [0xe4] bit 0.
    Cbv a9e0 = cA_9e0;
    uint s24 = cbv_u(a9e0, 0xe4u);
    P float lim = 1.0f;                                           // 0x1c14
    if ((s24 & 1u) == 1u) {
        uint sh = 1u & ~(s24 >> 2u);                              // 0x1c4c, 0x1c50
        uint mx = uint(lmul(b44, k.u)) >> sh;                     // 0x1c64-0x1c74
        uint my = uint(lmul(b48, k.v)) >> sh;
        Texture2D<float4> t8a0 = ResourceDescriptorHeap[sA_8a0];
        P float b = lmul(asfloat(0x3b808081u), ubyte(asuint(t8a0.Load(int3(mx, my, 0)).x), 0u));   // 0x1c7c-0x1c90
        lim = lmul(b, b);                                         // 0x1c98
    }
    k.lim = lim;

    // 0x1c9c-0x1f64: the sun, the offsets, the flags.
    Cbv b280 = cB_280;
    k.s86 = mad(swy, asfloat(0x3f19999au), asfloat(0xbe99999au));   // 0x1cbc
    k.wave_k = sat(lmul(c760.x, wk));                             // 0x1ce4
    P float sg = lmul(sb0.y, sunk);                               // 0x1d10
    k.ph_da = k58 - p48;                                          // 0x1cec
    k.ph_db = k58 - p44;                                          // 0x1cf8
    k.ph_dc = k58 - p45;                                          // 0x1d00
    P float sr = lmul(sb0.x, sunk);                               // 0x1d04
    P float sbb = lmul(sb0.z, sunk);                              // 0x1d14
    sg = lmul(a220_54, sg);                                       // 0x1d3c
    P float pl2 = lmul(k.posy, k.posy);                           // 0x1d40
    sr = lmul(a220_54, sr);                                       // 0x1d28
    sbb = lmul(a220_54, sbb);                                     // 0x1d40
    j67 = mad(-k.s46, cy, j67);                                   // 0x1d70
    pl2 = mad(k.posx, k.posx, pl2);                               // 0x1d24
    k.bitf = bit2 != 0u ? 1.0f : 0.0f;                            // 0x1d6c, 0x1d88
    pl2 = mad(k.posz, k.posz, pl2);                               // 0x1d24
    k.pl2 = pl2;
    P float sunr = lmul(sr, sunc.x);                              // 0x1d5c
    P float sung = lmul(sg, sunc.y);                              // 0x1d60
    P float sunb = lmul(sbb, sunc.z);                             // 0x1e20
    j68 = mad(-k.s46, cx, j68);                                   // 0x1d80
    k.bitn = 1.0f - k.bitf;                                       // 0x1da8
    k.sun_r = lmul(s55, sunr);                                    // 0x1d78
    k.sun_g = lmul(s55, sung);                                    // 0x1d7c
    k.sun_b = lmul(s55, sunb);                                    // 0x1e30
    float4 c4 = float4(cbv_f(b2c0, 0xc4u), cbv_f(b2c0, 0xc8u), cbv_f(b2c0, 0xccu), cbv_f(b2c0, 0xd0u));
    float s3c = cbv_f(b280, 0x3cu);
    k.amb = cbv_f(b2c0, 0x8cu);
    uint s26 = cbv_u(b280, 0x1c4u), s27 = cbv_u(b280, 0x1c8u);
    uint s24b = cbv_u(b280, 0x88u);
    float s25b = cbv_f(b280, 0x8cu);
    float s29b = cbv_f(b280, 0x158u);
    k.a20 = float4(cbv_f(b280, 0x20u), cbv_f(b280, 0x24u), cbv_f(b280, 0x28u), cbv_f(b280, 0x2cu));
    k.a230 = float4(cbv_f(b280, 0x230u), cbv_f(b280, 0x234u), cbv_f(b280, 0x238u), cbv_f(b280, 0x23cu));
    k.b170 = float3(cbv_f(b2c0, 0x170u), cbv_f(b2c0, 0x174u), cbv_f(b2c0, 0x178u));
    float2 c1d0 = float2(cbv_f(a980, 0x1d0u), cbv_f(a980, 0x1d4u));
    k.s59 = cbv_f(a980, 0x75cu);
    k.s60 = cbv_f(a980, 0x778u);
    k.s73 = cbv_f(a980, 0x794u);
    k.fog_a = c4.y; k.fog_b = c4.z;
    k.s72 = cbv_f(b2c0, 0xd0u);
    k.fog = asuint(c4.x) != 0u;                                   // 0x1cd0
    k.f3c = asuint(s3c) != 0u;                                    // 0x1df8
    int casc = int(s25b);                                         // 0x1dfc
    k.s75 = 0.5f - s29b;                                          // 0x1e04 (first lane 0x1e14: made from scalars)
    k.fc8 = (s27 & 2u) == 0u;                                     // 0x1e80-0x1eb0
    k.f1c4 = s26 != 0u;                                           // 0x1eb4
    k.f88 = s24b != 0u;                                           // 0x1ecc
    k.casc3 = casc == 3;                                          // 0x1edc
    k.f3c3 = 3.0f == s3c;                                         // 0x1e8c
    P float s46m = -1.0f + k.s46;                                 // 0x1e24
    j69 = mad(-s46m, cy, j69);                                    // 0x1e34
    j70 = mad(-s46m, cx, j70);                                    // 0x1e3c
    k.fy = uint(lmul(c1d0.y, k.v));                               // 0x1e44, 0x1e6c
    k.f778 = k.s60 > 0.0f;                                        // 0x1ee8
    k.fx = uint(lmul(c1d0.x, k.u));                               // 0x1e58, 0x1e70
    k.below = k.p0.z >= k.surf;                                   // 0x1f14
    k.j67 = j67; k.j68 = j68; k.j69 = j69; k.j70 = j70;
    return k;
}

// v_cubeid/cubema/cubesc/cubetc on (x, y, z), with the face index shifted by `sh`.
float3 cube_face(float x, float y, float z, uint sh)
{
    float ax = abs(x), ay = abs(y), az = abs(z);
    bool zm = (az >= ax) && (az >= ay);
    bool ym = ay >= ax;
    P float ma = (zm ? z : (ym ? y : x)) * 2.0f;
    P float sc = zm ? (z < 0.0f ? -x : x) : (ym ? x : (x < 0.0f ? z : -z));
    P float tc = zm ? -y : (ym ? (y < 0.0f ? -z : z) : -y);
    float id = zm ? (z < 0.0f ? 5.0f : 4.0f) : (ym ? (y < 0.0f ? 3.0f : 2.0f) : (x < 0.0f ? 1.0f : 0.0f));
    P float r = 1.0f / abs(ma);
    P float u = mad(r, sc, 0.5f);
    P float v = mad(r, tc, 0.5f);
    return float3(u, v, float(uint(id) >> sh));
}

// ---- the lane's state through the march ----
static Setup K;
static float tt;              // the sample's distance
static float dep;             // depth below B+0x2c0 [0xd8]
static float3 rp;             // the sample's position (camera added back, 0x2ff4-0x2ffc)
static float phk;
static float3 accI;           // the lights' in-scatter, without phase
static float3 accP;           // the lights' in-scatter, with the phase
static float3 ek;             // (0x2a0c-0x2a20): -log2(e) * extinction

// One light of the cluster (0x3118-0x4968).
void light_one(uint L)
{
    Raw a200 = rA_200;
    Raw a1e0 = rA_1e0;
    uint base = L << 9u;                                          // 0x3128
    uint b16 = base | 16u;                                        // 0x312c
    uint r10 = raw_u(a200, b16), r14 = raw_u(a200, b16 + 4u), r18 = raw_u(a200, b16 + 8u), r1c = raw_u(a200, b16 + 12u);
    uint r20 = raw_u(a200, b16 + 16u), r24 = raw_u(a200, b16 + 20u), r28 = raw_u(a200, b16 + 24u), r2c = raw_u(a200, b16 + 28u);
    float lpx = raw_f(a200, base), lpy = raw_f(a200, base + 4u), lpz = raw_f(a200, base + 8u);
    P float qb = mad(h_hi(r14), h_hi(r14), 0.0f);                 // 0x3148
    P float qa = mad(h_hi(r20), h_hi(r20), 0.0f);                 // 0x3150
    P float dy = lpy - rp.y;                                      // 0x3158
    P float dx = lpx - rp.x;                                      // 0x315c
    P float dz = lpz - rp.z;                                      // 0x3160
    qb = mad(h_lo(r14), h_lo(r14), qb);
    qa = mad(h_lo(r20), h_lo(r20), qa);
    P float d2 = lmul(dy, dy);                                    // 0x3174
    qb = mad(h_lo(r18), h_lo(r18), qb);
    qa = mad(h_lo(r24), h_lo(r24), qa);
    d2 = mad(dx, dx, d2);
    float hs_lo = h_lo(r2c);                                      // 0x319c
    float hs_hi = h_hi(r2c);                                      // 0x319c
    qb = rsqrt(qb);
    d2 = mad(dz, dz, d2);                                         // 0x31a8
    qa = rsqrt(qa);
    // A = normalised (lo r20, hi r20, lo r24), B = normalised (lo r14, hi r14, lo r18), C = A x B (0x31b0-0x3210).
    P float Ax = mad(qa, h_lo(r20), 0.0f);
    P float Ay = mad(qa, h_hi(r20), 0.0f);
    P float By = mad(qb, h_hi(r14), 0.0f);
    P float Az = mad(qa, h_lo(r24), 0.0f);
    P float Bx = mad(qb, h_lo(r14), 0.0f);
    P float Bz = mad(qb, h_lo(r18), 0.0f);
    P float rd = rsqrt(d2);                                       // 0x31c0
    P float t96 = lmul(Ax, By);
    P float t85 = lmul(Ay, Bz);
    P float dl = sqrt(d2);                                        // 0x31ec
    P float t89 = lmul(Az, Bx);
    P float Cx = mad(Az, By, -t85);
    P float Cz = mad(Ay, Bx, -t96);
    P float Lz = lmul(rd, dz);
    P float Ly = lmul(rd, dy);
    P float Lx = lmul(rd, dx);
    P float Cy = mad(Ax, Bz, -t89);

    // 0x3218-0x3420: the light's strength.
    P float inten = 0.0f;
    if ((r18 & 0x20000u) == 0u) {
        P float en = 1.0f;
        if ((raw_u(a1e0, 0x70cu) & 0x200000u) != 0u) {
            uint f = raw_u(a200, b16 + 8u);
            bool b22 = ((f >> 22u) & 1u) == 1u;
            bool n23 = (f & 0x800000u) == 0u;
            en = (n23 && b22) ? 0.0f : 1.0f;                      // 0x3290
        }
        uint f = raw_u(a200, b16 + 8u);
        P float e94 = lmul(en, K.bitf);                           // 0x32a4
        e94 = ((f >> 20u) & 1u) == 1u ? e94 : en;                 // 0x32cc
        P float e90 = lmul(e94, K.bitn);                          // 0x32dc
        e90 = ((f >> 21u) & 1u) == 1u ? e90 : e94;                // 0x32f0
        if ((f & 0x1000000u) != 0u) {
            uint w3c = raw_u(a200, base + 60u);                   // 0x331c
            P float occ = 1.0f;
            if (w3c > 0xffffffu) {
                uint n = w3c >> 24u;
                uint kk = 0u;
                do {                                              // 0x3340-0x3398: n planes, at most 255
                    uint off = base + ((((kk << 5u) | 16u) + 0x90u));
                    kk++;
                    float4 pl = float4(raw_f(a200, off), raw_f(a200, off + 4u), raw_f(a200, off + 8u), raw_f(a200, off + 12u));
                    P float o = lmul(-dy, pl.y);
                    o = mad(-dx, pl.x, o);
                    o = mad(-dz, pl.z, o);
                    o = sat(o + pl.w);
                    o = lmul(o, o);
                    occ = lmul(o, occ);
                } while (kk < n);
            }
            P float om = 1.0f - occ;
            occ = ((raw_u(a200, b16 + 8u) >> 27u) & 1u) == 1u ? om : occ;
            e90 = lmul(occ, e90);
        }
        inten = mad(h_lo((raw_u(a200, b16) >> 17u) & 0x7fe0u), e90, 0.0f);
    }

    uint type = raw_u(a200, b16 + 8u) >> 30u;
    if (!(inten < 0.0f || inten > 0.0f)) return;                  // v_cmpx_lg: the light has no strength

    // The light's own shadow.
    uint si = (raw_u(a200, b16) >> 9u) & 0x1ffu;
    P float shd = 1.0f;
    uint off60 = base + 0x60u;
    if (si != 0x1ffu) {
        Raw a0 = rA_0;
        Raw a180 = rA_180;
        uint sb = si * 0x88u;
        uint w0 = raw_u(a0, sb);
        float3 dc = float3(raw_f(a180, 0xdcu), raw_f(a180, 0xe0u), raw_f(a180, 0xe4u));
        float m10 = raw_f(a0, sb + 16u), m14 = raw_f(a0, sb + 20u), m18 = raw_f(a0, sb + 24u), m1c = raw_f(a0, sb + 28u);
        float m20 = raw_f(a0, sb + 32u), m24 = raw_f(a0, sb + 36u), m28 = raw_f(a0, sb + 40u), m2c = raw_f(a0, sb + 44u);
        float m30 = raw_f(a0, sb + 48u), m34 = raw_f(a0, sb + 52u), m38 = raw_f(a0, sb + 56u), m3c = raw_f(a0, sb + 60u);
        uint hw = raw_u(a0, sb + 4u);
        float k5c = raw_f(a0, sb + 0x5cu), k64 = raw_f(a0, sb + 0x64u);
        P float py = m38 + rp.y;
        P float px = m34 + rp.x;
        P float pz = m3c + rp.z;
        py = dc.y + py;
        px = dc.x + px;
        pz = dc.z + pz;
        if ((w0 & 3u) == 3u) {
            // A projected map.
            P float w = lmul(m2c, py);
            P float pp = lmul(py, py);
            P float v = lmul(m20, py);
            w = mad(m28, px, w);
            P float u = lmul(m14, py);
            pp = mad(px, px, pp);
            w = mad(m30, pz, w);
            u = mad(m10, px, u);
            v = mad(m1c, px, v);
            pp = mad(pz, pz, pp);
            P float rw = rcp_c(w);
            u = mad(m18, pz, u);
            v = mad(m24, pz, v);
            P float pl = sqrt(pp);
            u = lmul(u, rw);
            v = lmul(v, rw);
            u = mad(u, -0.5f, 0.5f);
            v = mad(v, 0.5f, 0.5f);
            P float dref = mad(k5c, pl, -k64);
            Texture2D<float4> st = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(hw))];
            shd = st.SampleCmpLevelZero(samp_f, float2(u, v), dref);
        } else {
            // A cube of faces in a 2D array.
            P float a = lmul(m14, py);
            P float b = lmul(m20, py);
            P float c = lmul(m2c, py);
            a = mad(m10, px, a);
            b = mad(m1c, px, b);
            c = mad(m28, px, c);
            a = mad(m18, pz, a);
            b = mad(m24, pz, b);
            c = mad(m30, pz, c);
            P float l2 = lmul(a, a);
            l2 = mad(b, b, l2);
            l2 = mad(c, c, l2);
            P float rl = rsqrt(l2);
            P float pl = sqrt(l2);
            P float z = lmul(-c, rl);
            P float y = lmul(-b, rl);
            P float x = lmul(-a, rl);
            P float dref = mad(k5c, pl, -k64);
            float3 f = cube_face(x, y, z, (w0 >> 6u) & 1u);
            Texture2DArray<float4> st = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(hw))];
            shd = st.SampleCmpLevelZero(samp_f, f, dref);
        }
        P float s = shd + -1.0f;
        s = lmul(asfloat(0x3b808081u), s);
        shd = mad(s, ubyte(raw_u(a200, off60), 3u), 1.0f);
    }
    P float s2 = shd + -1.0f;
    s2 = lmul(asfloat(0x3b808081u), s2);
    uint w60 = raw_u(a200, off60);
    shd = mad(s2, ubyte(w60, 3u), 1.0f);
    P float str = lmul(shd, inten);
    if (!(str < 0.0f || str > 0.0f)) return;

    // What every type reads.
    P float dB = lmul(dy, By);
    dB = mad(dx, Bx, dB);
    dB = mad(dz, Bz, dB);
    uint w30 = raw_u(a200, base + 48u), w3c = raw_u(a200, base + 60u);
    uint w4c = raw_u(a200, base + 0x4cu);
    uint w40 = raw_u(a200, base + 64u), w44 = raw_u(a200, base + 68u);
    float w50 = raw_f(a200, base + 0x50u), w54 = raw_f(a200, base + 0x54u), w58 = raw_f(a200, base + 0x58u);
    uint w50u = raw_u(a200, base + 0x50u), w5c = raw_u(a200, base + 0x5cu);
    float w38 = raw_f(a200, base + 0x38u);
    uint w70 = raw_u(a200, base + 0x70u), w74 = raw_u(a200, base + 0x74u), w78 = raw_u(a200, base + 0x78u), w7c = raw_u(a200, base + 0x7cu);
    uint gobo = w30 & 0xffffffu;
    float h3c = h_lo(w3c);
    P float hh = mad(h_lo(r2c), h_lo(r2c), 0.0f);
    uint proj = w4c & 0xffffffu;
    P float lod = float((raw_u(a200, b16) >> 18u) & 15u);
    P float g78x = h_lo(w78);
    P float g78y = h_hi(w78);
    float3 gc = 1.0f;
    P float d2c = d2;
    float3 pc = 1.0f;
    P float att;
    P float3 Ln;
    if (type == 1u) {
        // A spot.
        Raw a80 = rA_80;
        P float b107 = ubyte(w40, 3u);
        P float y93 = mad(By, dB, -dy);
        P float n99 = mad(-dB, 1.0f, -h_hi(w5c));
        P float t106 = lmul(By, Ly);
        P float x92 = mad(Bx, dB, -dx);
        P float k100 = lmul(asfloat(0x3b808081u), b107);
        y93 = lmul(y93, y93);
        P float c102 = fmax_c(0.0f, n99);
        P float z91 = mad(Bz, dB, -dz);
        P float a108 = mad(h_lo(w44), 1.0f, -h_hi(w44));
        P float p101 = mad(k100, By, lpy);
        P float p103 = mad(k100, Bx, lpx);
        y93 = mad(x92, x92, y93);
        P float p105 = mad(k100, Bz, lpz);
        P float c92 = mad(Bx, -Lx, -t106);
        P float p99 = p101 - rp.y;
        P float f101 = mad(h_hi(w7c), d2, 0.0f);
        float a80w = raw_f(a80, L << 3u);
        P float p100 = p103 - rp.x;
        P float q103 = lmul(p99, p99);
        c102 = sat(mad(c102, h_lo(w5c), 0.0f));
        y93 = mad(z91, z91, y93);
        f101 = sat(mad(-f101, f101, 1.0f));
        c92 = sat(mad(-Bz, Lz, c92));
        p105 = p105 - rp.z;
        P float c91 = lmul(c102, c102);
        q103 = mad(p100, p100, q103);
        f101 = lmul(f101, f101);
        y93 = sqrt(y93);
        c102 = mad(c102, -2.0f, 3.0f);
        c91 = lmul(c91, a108);
        q103 = mad(p105, p105, q103);
        P float r104 = sat(mad(d2, h3c, w38));
        bool front = a80w >= -dB;
        c91 = mad(c91, c102, h_hi(w44));
        P float q102 = q103 + hh;
        c92 = sat(mad(c92, h_lo(r1c), h_hi(r1c)));
        P float m97 = mad(asfloat(0xbb808081u), b107, -dB);
        P float on = front ? 1.0f : 0.0f;
        c91 = sat(lmul(c91, y93));
        P float rq = rcp_c(q102);
        P float e108 = mad(-c92, c92, 3.0f);
        P float e102 = mad(c92, -c92, c92);
        P float s98 = lmul(on, str);
        e108 = mad(-c92, c92, e108);
        s98 = lmul(f101, s98);
        P float e101 = lmul(c92, c92);
        P float a90 = lmul(hh, rq);
        s98 = lmul(s98, r104);
        e101 = lmul(e101, e101);
        P float e104 = mad(c91, -2.0f, 3.0f);
        c91 = lmul(c91, c91);
        a90 = lmul(w58, a90);
        P float s92 = lmul(s98, c92);
        e102 = mad(e101, e108, e102);
        P float rn = rsqrt(q103);
        c91 = mad(-c91, e104, 1.0f);
        s92 = lmul(s92, e102);
        P float s104 = lmul(s92, c91);
        Ln.z = lmul(p105, rn);
        Ln.y = lmul(p99, rn);
        Ln.x = lmul(p100, rn);
        att = lmul(a90, s104);
        if (gobo != 0u) {
            P float b106 = mad(Bx, Lx, t106);
            P float g98 = lmul(Ay, Ly);
            P float g89 = lmul(Cy, Ly);
            P float hv = mad(h_hi(w70), 0.5f, 0.0f);
            P float hu = mad(h_lo(w70), 0.5f, 0.0f);
            b106 = mad(Bz, Lz, b106);
            g98 = mad(Ax, Lx, g98);
            g89 = mad(Cx, Lx, g89);
            g98 = mad(Az, Lz, g98);
            g89 = mad(Cz, Lz, g89);
            P float g88 = mad(h_hi(r28), b106, 0.0f);
            g89 = mad(h_lo(r28), g89, 0.0f);
            g98 = mad(g98, h_lo(r28), 0.0f);
            g88 = rcp_c(g88);
            g98 = lmul(g98, g88);
            g88 = lmul(g89, g88);
            P float gv = mad(-hv, g98, 0.5f);
            P float gu = mad(hu, g88, 0.5f);
            Texture2D<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
            gc = gt.SampleLevel(samp_d, float2(gu, gv), 0.0f).xyz;
        }
        if (proj != 0u) {
            P float p88 = lmul(p99, Cy);
            P float p89 = lmul(Ay, p99);
            P float p98 = 1.0f + m97;
            p88 = mad(-p100, Cx, -p88);
            p89 = mad(-p100, Ax, -p89);
            P float p97 = sat(mad(h_lo(w50u), m97, 0.0f));
            p98 = rcp_c(p98);
            p88 = mad(-p105, Cz, p88);
            p89 = mad(-p105, Az, p89);
            P float pl = lmul(p97, lod);
            p88 = mad(p88, h_lo(w74), 0.0f);
            p89 = mad(p89, h_hi(w74), 0.0f);
            P float pu = mad(p88, p98, g78x);
            P float pv = mad(-p89, p98, g78y);
            Texture2D<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_c, float2(pu, pv), pl).xyz;
        }
    } else if (type == 2u) {
        // A line.
        P float hl = lmul(0.5f, hs_hi);
        P float Dy = mad(hs_hi, By, 0.0f);
        P float Dz = mad(hs_hi, Bz, 0.0f);
        P float Sy = mad(By, -hl, lpy);
        P float Sx = mad(Bx, -hl, lpx);
        P float Sz = mad(Bz, -hl, lpz);
        P float Dx = mad(hs_hi, Bx, 0.0f);
        P float qy = rp.y - Sy;
        P float qx = rp.x - Sx;
        P float qz = rp.z - Sz;
        qy = lmul(qy, Dy);
        qy = mad(qx, Dx, qy);
        P float dd = lmul(Dy, Dy);
        qy = mad(qz, Dz, qy);
        dd = mad(Dx, Dx, dd);
        dd = mad(Dz, Dz, dd);
        dd = rcp_c(dd);
        P float s = sat(lmul(qy, dd));
        Sy = mad(s, Dy, Sy);
        Sx = mad(s, Dx, Sx);
        Sz = mad(s, Dz, Sz);
        P float ty = Sy - rp.y;
        P float tx = Sx - rp.x;
        P float tz = Sz - rp.z;
        P float uy = lpy - Sy;
        P float ux = lpx - Sx;
        P float c2 = lmul(ty, ty);
        P float uz = lpz - Sz;
        c2 = mad(tx, tx, c2);
        c2 = mad(tz, tz, c2);
        d2c = c2;
        P float f100 = mad(c2, h_hi(w7c), 0.0f);
        P float r99 = rcp_c(c2);
        P float f101 = sat(mad(h3c, c2, w38));
        f100 = sat(mad(-f100, f100, 1.0f));
        P float rq = rsqrt(c2);
        f100 = lmul(f100, f100);
        P float a90 = lmul(hh, r99);
        P float s98 = lmul(f100, str);
        a90 = lmul(w58, a90);
        Ln.y = lmul(ty, rq);
        Ln.x = lmul(tx, rq);
        Ln.z = lmul(tz, rq);
        s98 = lmul(s98, f101);
        att = lmul(a90, s98);
        P float k = lmul(asfloat(0x3b808081u), ubyte(w30, 3u));
        ty = mad(k, uy, ty);
        tx = mad(k, ux, tx);
        tz = mad(k, uz, tz);
        P float gz = lmul(By, ty);
        P float gx = lmul(Cy, ty);
        P float gy = lmul(Ay, ty);
        gz = mad(Bx, tx, gz);
        gx = mad(Cx, tx, gx);
        gy = mad(Ax, tx, gy);
        gz = mad(Bz, tz, gz);
        gx = mad(Cz, tz, gx);
        gy = mad(-Az, tz, -gy);
        if (gobo != 0u) {
            TextureCube<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
            gc = gt.SampleLevel(samp_b, float3(gx, gy, gz), 0.0f).xyz;
        }
        if (proj != 0u) {
            TextureCube<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_e, float3(gx, gy, gz), mad(40.0f, h_lo(r2c), 0.0f)).xyz;
        }
    } else if (type == 0u) {
        // A point.
        P float f91 = mad(h_hi(w7c), d2, 0.0f);
        P float f92 = sat(mad(d2, h3c, w38));
        P float bl = lmul(By, Ly);
        f91 = sat(mad(-f91, f91, 1.0f));
        bl = mad(Bx, Lx, bl);
        f91 = lmul(f91, f91);
        bl = mad(Bz, Lz, bl);
        f91 = lmul(f91, str);
        f91 = lmul(f91, f92);
        P float r92 = rcp_c(d2);
        P float a90 = lmul(r92, hh);
        P float ay = lmul(Ay, Ly);
        a90 = lmul(w58, a90);
        ay = mad(Ax, Lx, ay);
        att = lmul(a90, f91);
        P float cl = lmul(Cy, Ly);
        ay = mad(-Az, Lz, -ay);
        cl = mad(Cx, Lx, cl);
        cl = mad(Cz, Lz, cl);
        if (gobo != 0u) {
            TextureCube<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
            gc = gt.SampleLevel(samp_b, float3(cl, ay, bl), 0.0f).xyz;
        }
        if (proj != 0u) {
            TextureCube<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_e, float3(cl, ay, bl), mad(40.0f, h_lo(r2c), 0.0f)).xyz;
        }
        Ln = float3(Lx, Ly, Lz);
    } else {
        // A rectangle, for samples in front of it (dB < -0).
        att = 0.0f;
        if (dB < -0.0f) {
            P float a90 = lmul(Ay, dy);
            P float c100 = lmul(dy, Cy);
            P float e103 = mad(Cy, hs_hi, 0.0f);
            P float p106 = mad(hs_lo, -Ax, dx);
            P float p107 = mad(hs_lo, -Ay, dy);
            P float n99 = mad(-dx, Ax, -a90);
            c100 = mad(-dx, Cx, -c100);
            P float p108 = mad(hs_lo, -Az, dz);
            P float p109 = mad(Ax, hs_lo, dx);
            P float p110 = mad(Ay, hs_lo, dy);
            n99 = mad(-dz, Az, n99);
            c100 = mad(-dz, Cz, c100);
            P float p111 = mad(Az, hs_lo, dz);
            P float e90 = mad(Cx, hs_hi, 0.0f);
            P float e105 = mad(Cz, hs_hi, 0.0f);
            bool sa_ = 0.0f <= n99;
            P float q112 = mad(-c100, Cy, -dy);
            P float q114 = mad(-c100, Cx, -dx);
            P float q115 = mad(-c100, Cz, -dz);
            bool sc_ = 0.0f <= c100;
            P float sl = sa_ ? hs_lo : -hs_lo;
            p107 = mad(-Cy, hs_hi, p107);
            p110 = mad(Cy, hs_hi, p110);
            p106 = mad(-Cx, hs_hi, p106);
            p108 = mad(-Cz, hs_hi, p108);
            q112 = mad(-sl, Ay, q112);
            q114 = mad(-sl, Ax, q114);
            q115 = mad(-sl, Az, q115);
            e103 = mad(Ay, hs_lo, -e103);
            p109 = mad(Cx, hs_hi, p109);
            P float l116 = lmul(q112, q112);
            p111 = mad(Cz, hs_hi, p111);
            P float q118 = mad(-n99, Ay, -dy);
            P float sh_ = sc_ ? hs_hi : -hs_hi;
            P float q122 = mad(-n99, Ax, -dx);
            l116 = mad(q114, q114, l116);
            e90 = mad(Ax, hs_lo, -e90);
            e105 = mad(Az, hs_lo, -e105);
            P float p117 = e103 + dy;
            q118 = mad(-sh_, Cy, q118);
            l116 = mad(q115, q115, l116);
            P float l121 = lmul(p107, p107);
            P float l123 = lmul(p110, p110);
            P float q124 = mad(-n99, Az, -dz);
            P float p113 = e90 + dx;
            l116 = rsqrt(l116);
            P float l126 = lmul(p117, p117);
            q122 = mad(-sh_, Cx, q122);
            P float l125 = lmul(q118, q118);
            l121 = mad(p106, p106, l121);
            l123 = mad(p109, p109, l123);
            P float p120 = e105 + dz;
            l126 = mad(p113, p113, l126);
            q124 = mad(-sh_, Cz, q124);
            l125 = mad(q122, q122, l125);
            q112 = lmul(l116, q112);
            q114 = lmul(l116, q114);
            P float p93 = dy - e103;
            l121 = mad(p108, p108, l121);
            l125 = mad(q124, q124, l125);
            q112 = lmul(Ay, q112);
            q115 = lmul(l116, q115);
            l126 = mad(p120, p120, l126);
            l123 = mad(p111, p111, l123);
            P float p90 = dx - e90;
            q112 = mad(Ax, q114, q112);
            P float r114 = rsqrt(l121);
            P float l119 = lmul(p93, p93);
            P float p91 = dz - e105;
            q112 = mad(Az, q115, q112);
            P float r115 = rsqrt(l123);
            l119 = mad(p90, p90, l119);
            P float f101 = mad(h_hi(w7c), d2, 0.0f);
            P float t102 = 3.0f;
            P float c103 = sa_ ? -q112 : q112;
            P float r116 = rsqrt(l125);
            P float n105 = lmul(r114, p106);
            P float n108 = lmul(r114, p108);
            l119 = mad(p91, p91, l119);
            P float n107 = lmul(r114, p107);
            P float r92 = rsqrt(l126);
            P float n111 = lmul(r115, p111);
            P float n109 = lmul(r115, p109);
            P float n110 = lmul(r115, p110);
            f101 = sat(mad(-f101, f101, 1.0f));
            P float m112 = lmul(r116, q118);
            P float r115b = rsqrt(l119);
            P float m106 = lmul(r116, q122);
            P float m116 = lmul(r116, q124);
            P float n118 = lmul(r92, p120);
            P float n117 = lmul(r92, p117);
            P float n92 = lmul(r92, p113);
            m112 = lmul(m112, Cy);
            P float x113 = lmul(n118, n105);
            P float x114 = lmul(n117, n108);
            P float x119 = lmul(n111, n92);
            P float x120 = lmul(n92, n107);
            P float x122 = lmul(n110, n118);
            x113 = mad(n92, n108, -x113);
            x114 = mad(n118, n107, -x114);
            P float x118 = mad(n109, n118, -x119);
            x120 = mad(n117, n105, -x120);
            P float x119b = mad(n111, n117, -x122);
            P float l121b = lmul(x113, x113);
            P float x117 = lmul(n109, n117);
            P float l122 = lmul(x118, x118);
            P float n91 = lmul(r115b, p91);
            m112 = mad(Cx, m106, m112);
            l121b = mad(x114, x114, l121b);
            P float x92 = mad(n110, n92, -x117);
            l122 = mad(x119b, x119b, l122);
            P float n90 = lmul(r115b, p90);
            P float n93 = lmul(r115b, p93);
            P float x115 = lmul(n91, n109);
            m112 = mad(Cz, m116, m112);
            l121b = mad(x120, x120, l121b);
            l122 = mad(x92, x92, l122);
            P float x116 = lmul(n93, n111);
            P float x111 = mad(n90, n111, -x115);
            P float x117b = lmul(n90, n108);
            P float r106 = rsqrt(l121b);
            c103 = sat(mad(c103, h_lo(r1c), h_hi(r1c)));
            x116 = mad(n91, n110, -x116);
            P float l121c = lmul(x111, x111);
            P float x110 = lmul(n90, n110);
            P float r115c = rsqrt(l122);
            P float x122b = lmul(n91, n107);
            P float x91 = mad(n91, n105, -x117b);
            l121c = mad(x116, x116, l121c);
            P float x109 = mad(n93, n109, -x110);
            x113 = lmul(r106, x113);
            P float x108 = mad(n93, n108, -x122b);
            P float x93 = lmul(n93, n105);
            P float l105 = lmul(x91, x91);
            l121c = mad(x109, x109, l121c);
            P float y110 = lmul(r115c, x118);
            x114 = lmul(r106, x114);
            P float x90 = mad(n90, n107, -x93);
            l105 = mad(x108, x108, l105);
            P float r107 = rsqrt(l121c);
            P float y117 = lmul(r115c, x119b);
            P float d93 = lmul(x113, y110);
            P float y106 = lmul(r106, x120);
            l105 = mad(x90, x90, l105);
            P float y92 = lmul(r115c, x92);
            P float t102m = -2.0f * c103;                         // v_mac_f32: unfused
            t102 = t102m + t102;
            d93 = mad(x114, y117, d93);
            P float u101 = f101 * c103;                           // v_mul_f32
            P float r105 = rsqrt(l105);
            P float y111 = lmul(r107, x111);
            P float y116 = lmul(r107, x116);
            d93 = mad(y106, y92, d93);
            P float y107 = lmul(r107, x109);
            P float rr104 = sat(mad(d2, h3c, w38));
            y110 = lmul(y110, y111);
            m112 = sc_ ? -m112 : m112;
            P float pa = mad(asfloat(0xbb8edf71u), abs(d93), asfloat(0x3c9f7a3du));
            P float sa = 1.0f - abs(d93);
            P float y91 = lmul(r105, x91);
            y110 = mad(y117, y116, y110);
            P float y108 = lmul(r105, x108);
            pa = mad(pa, abs(d93), asfloat(0xbd38da84u));
            P float y90 = lmul(r105, x90);
            y111 = lmul(y111, y91);
            y110 = mad(y92, y107, y110);
            y91 = lmul(y91, x113);
            pa = mad(pa, abs(d93), asfloat(0x3db42b3cu));
            P float q92 = sqrt(sa);
            y111 = mad(y116, y108, y111);
            P float pb = mad(asfloat(0xbb8edf71u), abs(y110), asfloat(0x3c9f7a3du));
            y91 = mad(y108, x114, y91);
            pa = mad(pa, abs(d93), asfloat(0xbe5bae85u));
            P float s98 = lmul(rr104, str);
            y111 = mad(y107, y90, y111);
            pb = mad(pb, abs(y110), asfloat(0xbd38da84u));
            y91 = mad(y90, y106, y91);
            pa = mad(pa, abs(d93), asfloat(0x3fc90fdbu));
            bool n93_ = -0.0f > d93;
            P float pc_ = mad(asfloat(0xbb8edf71u), abs(y111), asfloat(0x3c9f7a3du));
            pb = mad(pb, abs(y110), asfloat(0x3db42b3cu));
            P float pd = mad(asfloat(0xbb8edf71u), abs(y91), asfloat(0x3c9f7a3du));
            P float aa = lmul(pa, q92);
            P float ab = mad(-pa, q92, asfloat(0x40490fdbu));
            pc_ = mad(pc_, abs(y111), asfloat(0xbd38da84u));
            P float sb = 1.0f - abs(y110);
            pb = mad(pb, abs(y110), asfloat(0xbe5bae85u));
            P float sc = 1.0f - abs(y111);
            pd = mad(pd, abs(y91), asfloat(0xbd38da84u));
            pc_ = mad(pc_, abs(y111), asfloat(0x3db42b3cu));
            sb = sqrt(sb);
            pb = mad(pb, abs(y110), asfloat(0x3fc90fdbu));
            P float sd = 1.0f - abs(y91);
            pd = mad(pd, abs(y91), asfloat(0x3db42b3cu));
            pc_ = mad(pc_, abs(y111), asfloat(0xbe5bae85u));
            sc = sqrt(sc);
            P float ang0 = n93_ ? aa : ab;
            bool n110_ = -0.0f > y110;
            pd = mad(pd, abs(y91), asfloat(0xbe5bae85u));
            P float pc2 = mad(pc_, abs(y111), asfloat(0x3fc90fdbu));
            P float ba = lmul(pb, sb);
            P float bb = mad(-pb, sb, asfloat(0x40490fdbu));
            sd = sqrt(sd);
            m112 = sat(mad(m112, h_lo(r28), h_hi(r28)));
            pd = mad(pd, abs(y91), asfloat(0x3fc90fdbu));
            P float ca = lmul(pc2, sc);
            P float ang1 = n110_ ? ba : bb;
            ang0 = asfloat(0xc0c90fdbu) + ang0;
            P float cb = mad(-pc2, sc, asfloat(0x40490fdbu));
            bool n111_ = -0.0f > y111;
            P float t115 = mad(m112, -2.0f, 3.0f);
            u101 = u101 * m112;                                   // v_mul_f32
            P float sum = ang0 + ang1;
            P float t92 = lmul(s98, t102);
            P float ang2 = n111_ ? ca : cb;
            P float da = lmul(pd, sd);
            P float db = mad(-pd, sd, asfloat(0x40490fdbu));
            bool n91_ = -0.0f > y91;
            P float u98 = u101 * u101;                            // v_mul_f32
            sum = sum + ang2;
            t92 = lmul(t92, t115);
            P float ang3 = n91_ ? da : db;
            sum = sum + ang3;
            P float t91 = lmul(t92, u98);
            sum = fmax_c(0.0f, sum);
            t91 = lmul(w58, t91);
            att = lmul(t91, sum);                                 // the rectangle's solid angle, scaled
            if (gobo != 0u) {
                P float g91 = 1.0f - dB;
                P float g92 = mad(c100, h_hi(w50u), 0.0f);
                P float g93 = mad(n99, h_lo(w50u), 0.0f);
                g91 = rcp_c(g91) * 0.5f;                          // v_rcp_f32 div:2
                g92 = mad(g92, h_lo(w70), 0.0f);
                g93 = mad(g93, h_hi(w70), 0.0f);
                g92 = mad(g92, g91, 0.5f);
                g91 = mad(-g93, g91, 0.5f);
                Texture2D<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
                gc = gt.SampleLevel(samp_b, float2(g92, g91), 0.0f).xyz;
            }
            if (proj != 0u) {
                P float g91 = 1.0f - dB;
                P float g93 = lmul(-0.5f, dB);
                P float g92 = mad(h_hi(w50u), 1.0f, h_lo(w50u));
                P float g97 = mad(c100, h_lo(w74), 0.0f);
                g91 = rcp_c(g91);
                P float g98 = mad(n99, h_hi(w74), 0.0f);
                g92 = sat(lmul(g93, g92));
                P float pu = mad(g97, g91, g78x);
                P float pv = mad(-g98, g91, g78y);
                P float pl = lmul(g92, lod);
                Texture2D<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
                pc = pt.SampleLevel(samp_c, float2(pu, pv), pl).xyz;
            }
        }
        Ln = float3(Lx, Ly, Lz);
    }
    // 0x4670-0x4968: colour, the gobo's and the projection's weights, the transmittance to the light.
    Raw a240 = rA_240;
    uint w34 = raw_u(a200, base + 0x34u);
    uint w54u = raw_u(a200, base + 0x54u);
    uint w64 = raw_u(a200, base + 0x64u);
    P float pxm = -1.0f + pc.x;
    P float pym = -1.0f + pc.y;
    P float pzm = -1.0f + pc.z;
    P float kp = lmul(asfloat(0x3b808081u), float((w54u >> 9u) & 0xffu));
    P float3 pw = float3(mad(kp, pxm, 1.0f), mad(kp, pym, 1.0f), mad(kp, pzm, 1.0f));
    uint ci = (raw_u(a200, b16) & 0x1ffu) << 4u;                  // 0x46d4, 0x46d8
    float4 c4 = float4(raw_f(a240, ci), raw_f(a240, ci + 4u), raw_f(a240, ci + 8u), raw_f(a240, ci + 12u));
    P float3 col = float3(lmul(c4.x, c4.w), lmul(c4.y, c4.w), lmul(c4.z, c4.w));   // 0x46e8-0x46f8
    if (gobo != 0u) {
        uint tint = w40 & 0xffffffu;                              // 0x4710
        if (tint != 0u) {
            P float o = 1.0f - gc.y;                              // 0x4720
            P float tz = sat(mad(asfloat(0x3b808081u), float((tint >> 16u) & 0xffu), o));
            P float tx = sat(mad(asfloat(0x3b808081u), float(tint & 0xffu), o));
            P float ty = sat(mad(asfloat(0x3b808081u), float((tint >> 8u) & 0xffu), o));
            gc = float3(lmul(tx, gc.x), lmul(ty, gc.x), lmul(tz, gc.x));      // 0x475c-0x4764
        }
        P float gt = sat(mad(h_lo(w34), d2c, asfloat(w64)));      // 0x4770
        P float ogx = 1.0f - gc.x;
        P float ogy = 1.0f - gc.y;
        P float ogz = 1.0f - gc.z;
        gc = float3(mad(gt, ogx, gc.x), mad(gt, ogy, gc.y), mad(gt, ogz, gc.z));
        col = float3(lmul(gc.x, col.x), lmul(gc.y, col.y), lmul(gc.z, col.z));
    }
    bool b18 = ((raw_u(a200, b16 + 8u) >> 18u) & 1u) == 1u;       // 0x47bc-0x47c8
    bool wet = 0.0f < dep;                                        // 0x2f9c
    P float pl = dl;
    if (wet) {
        P float q = max(asfloat(0x38d1b717u), Lz);             // 0x47d0
        q = rcp_c(q);
        q = lmul(q, dep);
        q = max(asfloat(0x3dcccccdu), q);
        pl = fmin_c(q, pl);                                       // 0x47e8
    }
    P float trx = 1.0f, try_ = 1.0f, trz = 1.0f;
    if (wet || b18) {
        P float a = lmul(ek.x, pl);
        P float b = lmul(ek.y, pl);
        P float c = lmul(ek.z, pl);
        trx = exp2(a);
        try_ = exp2(b);
        trz = exp2(c);
    }
    if (wet != b18) {
        P float sg = b18 ? -1.0f : 1.0f;                          // 0x4830
        P float c = lmul(sg, Lz);
        c = fmax_c(0.0f, c);
        if (b18) {
            P float c2 = lmul(c, c);
            c = lmul(c2, c);
        } else {
            c = 1.0f - c;
            P float c2 = lmul(c, c);
            c2 = lmul(c2, c2);
            c = lmul(c2, c);
            c = mad(c, asfloat(0xbf7ae148u), asfloat(0x3f7ae148u));          // 0x4870
        }
        trx = lmul(c, trx);
        try_ = lmul(c, try_);
        trz = lmul(c, trz);
    }
    P float cv = lmul(-K.view.y, Ln.y);                           // 0x4894
    P float tcx = lmul(trx, col.x);
    P float tcy = lmul(try_, col.y);
    P float tcz = lmul(trz, col.z);
    cv = mad(-K.view.x, Ln.x, cv);
    P float kg = float((w34 >> 25u) & 0xffu);                     // 0x48a8, 0x48b4
    P float tpx = lmul(tcx, pw.x);
    P float tpy = lmul(tcy, pw.y);
    P float tpz = lmul(tcz, pw.z);
    P float cs = mad(-Ln.z, -K.view.z, -cv);                      // 0x48c4
    P float k100 = lmul(asfloat(0x3c010204u), kg);
    P float fx = proj != 0u ? tpx : tcx;                          // 0x48d4-0x48e4
    P float fy = proj != 0u ? tpy : tcy;
    P float fz = proj != 0u ? tpz : tcz;
    if (0.0f < att) {                                             // 0x48f8
        P float g = mad(phk, -k100, phk);
        P float m2 = lmul(-2.0f, cs);
        P float hy = lmul(fy, att);
        P float hz = lmul(fz, att);
        P float q = mad(g, g, 1.0f);
        q = mad(m2, g, q);
        P float og = mad(-g, g, 1.0f);
        q = log2(q);
        P float hx = lmul(fx, att);
        q = lmul(1.5f, q);
        q = exp2(q);
        q = rcp_c(q);
        og = lmul(og, q);
        P float ia = lmul(asfloat(0x3da2f983u), att);             // 0x4944
        og = lmul(asfloat(0x3da2f983u), og);
        accI.x = mad(ia, fx, accI.x);                             // 0x4954
        accI.y = mad(ia, fy, accI.y);
        accI.z = mad(ia, fz, accI.z);
        accP.x = mad(hx, og, accP.x);                             // 0x4960
        accP.y = mad(hy, og, accP.y);
        accP.z = mad(hz, og, accP.z);
    }
}

// The froxel volumes' slice of a distance (0x714-0x73c, 0x4df0-0x4e34, 0x5224-0x526c, 0x56c0-0x5708).
int slice_of(float t)
{
    Raw a180 = rA_180;
    float d240 = raw_f(a180, 0x240u), d250 = raw_f(a180, 0x250u), d254 = raw_f(a180, 0x254u);
    P float r = rcp_c(d240);
    P float k = lmul(asfloat(0x42880000u), d250);
    P float x = sat(lmul(t, r));
    x = mad(x, d254, 1.0f);
    x = log2(x);
    x = lmul(k, x);
    return int(x);
}

// The chosen lane's stores of the averages into slices lo..top of B+0x1e0 and B+0x200 (0x7a0-0x80c,
// 0x4e80-0x4ed4, 0x52b0-0x530c, 0x5750-0x57ac): the loop stops at z == top, z >= top.
void store_slices(int lo, int top, float3 sumS, float3 sumT, float count, uint fx, uint fy)
{
    if (lo > top) return;
    P float r = rcp_c(count);
    P float3 aS = float3(lmul(sumS.x, r), lmul(sumS.y, r), lmul(sumS.z, r));
    P float3 aT = float3(lmul(sumT.x, r), lmul(sumT.y, r), lmul(sumT.z, r));
    RWTexture3D<float4> v1e0 = ResourceDescriptorHeap[sB_1e0];
    RWTexture3D<float4> v200 = ResourceDescriptorHeap[sB_200];
    int z = lo;
    for (;;) {
        v1e0[uint3(fx, fy, uint(z))] = float4(aS, 0.0f);
        v200[uint3(fx, fy, uint(z))] = float4(aT, 0.0f);
        if (z >= top) break;
        z++;
    }
}

// One copy of the program (0x194-0x587c for the first, 0x5888-0xaef0 the second): every thread of the
// group calls it, `inc` says whether the thread is one of the copy's lanes.
void run_copy(bool inc, uint lx, uint ly)
{
    if (!group_any(inc)) return;                                  // s_cbranch_execz before each copy

    // 0x1b8-0x1d4, 0x3c0-0x4b4: LDS dword 1 keeps the least (f16 near distance, y, x) of the copy's lanes,
    // dword 0 the greatest (f16 far distance, y, x); both start from their identities (by_hash's values).
    if (lx == 0u && ly == 0u) { g_lds[0] = 0u; g_lds[1] = 0xffffffffu; }
    GroupMemoryBarrierWithGroupSync();
    uint key = (ly << 8u) | lx;                                   // 0x36c
    if (inc) {
        InterlockedMin(g_lds[1], (f16_bits(K.z21) << 16u) | key); // 0x3c0
        InterlockedMax(g_lds[0], (f16_bits(K.dist) << 16u) | key);// 0x414
    }
    GroupMemoryBarrierWithGroupSync();
    uint kmax = g_lds[0], kmin = g_lds[1];                        // 0x4b4
    // LDS is written again only by the next copy, after that copy's first meeting.
    bool go = inc && K.go;                                        // the lanes that march
    bool chosen = go && lx == (kmax & 0xffu) && ly == ((kmax >> 8u) & 0xffu);   // 0x4f4, 0x4fc, 0x524
    bool first = go && lx == (kmin & 0xffu) && ly == ((kmin >> 8u) & 0xffu);   // 0x534, 0x50c, 0x544

    // 0x564-0x80c: over the copy's lanes the sums of 0 and of 1 and the count; the least lane writes them
    // into the slices from 0 to its near distance's.
    {
        // The sum of 0 is 0 and the sum of 1 the count, exactly (64 lanes at most): one meeting, the count.
        float cnt = float(group_count(go));                      // 0x5b8-0x67c (f64 sum of 1.0)
        P float s0 = 0.0f;                                       // 0x564-0x5ac
        P float s1 = cnt;                                        // 0x690-0x6dc
        if (first) store_slices(0, min(slice_of(K.z21) + 1, 67), s0, s1, cnt, K.fx, K.fy);
    }

    // 0x1bb0-0x1c00: the detail shadow's tests, averaged over the quad (quad_perm [3,2,1,0], then [2,3,0,1],
    // fetching the lanes outside the branch too: their own value, here the hash word of a marching lane, 0 for others).
    P float ds = 1.0f;
    {
        uint own = (go && K.ds_in) ? asuint(lmul(K.ds_t7, K.ds_p7)) : (go ? K.ds_supply : 0u);
        uint d1 = QuadReadAcrossDiagonal(own);
        P float a = mad(K.ds_t7, K.ds_p7, asfloat(d1));           // 0x1bb8
        uint after = (go && K.ds_in) ? asuint(a) : own;
        uint d2 = QuadReadAcrossY(after);
        P float q = a + asfloat(d2);                              // 0x1bc8
        q = lmul(0.25f, q);                                       // 0x1be0
        q = sat(mad(q, q, 1.0f));                                 // 0x1bec
        P float qm = -1.0f + q;                                   // 0x1bfc
        if (go && K.ds_in) ds = mad(K.ds_ramp, qm, 1.0f);        // 0x1c00
    }

    Cbv b2a0 = cB_2a0;
    Cbv b280 = cB_280;
    Raw a180 = rA_180;
    Raw a1e0 = rA_1e0;
    float3 cam = float3(cbv_f(b2a0, 0xc0u), cbv_f(b2a0, 0xc4u), cbv_f(b2a0, 0xc8u));

    P float3 T = 1.0f;
    P float3 S = 0.0f;
    P float3 F = 0.0f;
    P float D = K.z21;
    bool alive = go;
    bool exited = false;                                          // the console's -1 mark
    P float a0x = 0.0f, e1x = 0.0f;                               // of the lane's last pass

    for (uint i = 0u; i < 6u; i++) {                              // 0x1f68-0x4ef0; the counter > 5 ends it (0x4eec)
        P float a0 = 0.0f, a1 = 0.0f, e0 = 0.0f, seg = 0.0f;
        if (alive) {
            P float x0 = lmul(asfloat(0x3fd55556u), float(int(i)));
            P float x1 = lmul(asfloat(0x3fd55556u), float(int(i + 1u)));
            x0 = exp2(x0);
            x1 = exp2(x1);
            e0 = -1.0f + x0;                                      // 0x1fc4
            P float e1 = -1.0f + x1;                              // 0x1fc8
            a0 = lmul(asfloat(0x3e7851ebu), e0);                  // 0x1fcc (first lane 0x1fe0: the same in every lane)
            a1 = lmul(asfloat(0x3e7851ebu), e1);                  // 0x1fd4
            seg = fmin_c(K.dlim, a1);                             // 0x1fdc
            seg = i == 5u ? K.dlim : seg;                         // 0x1fe4
            seg = mad(asfloat(0xbe7851ebu), e0, seg);             // 0x1ff0
            tt = mad(seg, K.dither, a0);                          // 0x1ff8
            a0x = a0;
            e1x = e1;
            if (tt > K.dlim) { alive = false; exited = true; }    // 0x2000
            if (alive && T.x == 0.0f && T.y == 0.0f && T.z == 0.0f) { alive = false; exited = true; }   // 0x201c-0x2038
        }
        if (!group_any(alive)) break;                             // 0x2010, 0x2048: both to 0x4ef8

        // 0x2054-0x2c40: the medium at the sample, the sun, the ambient.
        P float3 sc = 0.0f, ext = 0.0f;
        P float3 sun = 0.0f;
        P float3 amb = 0.0f;
        P float wd = 0.0f;
        P float maxd = 0.0f;
        bool inr = false;
        uint lo = 0u, hi = 0u, c13 = 0u;
        accI = 0.0f; accP = 0.0f;
        if (alive) {
            P float pz = mad(tt, K.n.z, K.p0.z);                  // 0x2054
            P float px = mad(tt, K.n.x, K.p0.x);                  // 0x205c
            P float py = mad(tt, K.n.y, K.p0.y);                  // 0x2064
            rp = float3(px, py, pz);
            P float v93 = K.surf - pz;                            // 0x2074
            dep = fmax_c(0.0f, v93);                              // 0x2078
            P float fog = 1.0f;
            if (K.fog) {
                fog = lmul(K.fog_a, dep);                         // 0x20a0
                fog = min(1.0f, fog);
                fog = mad(fog, K.fog_b, 1.0f);
            }
            P float ox = px - K.b170.x;                           // 0x20b0
            P float oy = py - K.b170.y;                           // 0x20b4
            P float k65 = lmul(K.s72, fog);                       // 0x20fc
            P float dm = sat(1.0f - dep);                         // 0x20e0
            P float qx = lmul(K.b170.z, ox);                      // 0x20d0
            P float qy = lmul(K.b170.z, oy);                      // 0x20d4
            sc = float3(lmul(k65, K.sa.x), lmul(k65, K.sa.y), lmul(k65, K.sa.z));   // 0x2118-0x2120
            P float m88 = mad(qx, 2.0f, -1.0f);
            P float m96 = mad(qy, 2.0f, -1.0f);
            ext.x = lmul(k65, K.ea.x);                            // 0x212c
            dm = lmul(dm, K.mskv);                                // 0x2100
            P float e97 = 1.0f - abs(m88);
            P float e98 = 1.0f - abs(m96);
            ext.y = lmul(k65, K.ea.y);                            // 0x2130
            ext.z = lmul(k65, K.ea.z);                            // 0x2134
            e97 = sat(fmin_c(e97, e98) * 4.0f);                   // 0x2124
            P float v96 = 0.0f, v98 = 0.0f;
            if (0.0f < e97) {
                Texture2D<float4> t140 = ResourceDescriptorHeap[sB_140];
                P float k98 = lmul(asfloat(0x404c0000u), e97);    // 0x2168
                float2 mm = t140.SampleLevel(samp_d, float2(qx, qy), 0.0f).xy;   // 0x2174
                v96 = lmul(mm.x, e97);
                v98 = lmul(k98, mm.y);
            }
            P float r94 = rcp_c(v98);                             // 0x2194
            P float d95 = dep - v98;                              // 0x2198
            P float ey_ = K.eb.y - ext.y;                         // 0x219c
            P float ez_ = K.eb.z - ext.z;                         // 0x21a0
            r94 = lmul(d95, r94);                                 // 0x21b8
            P float by = K.sb.y - sc.y;                           // 0x21bc
            r94 = sat(lmul(1.5f, r94));                           // 0x21c4
            v96 = mad(-r94, v96, v96);                            // 0x21d0
            P float bx = K.sb.x - sc.x;                           // 0x21d8
            dm = v96 + dm;                                        // 0x21dc
            P float bz = K.sb.z - sc.z;                           // 0x21e0
            P float bl = sat(lmul(dm, K.sck));                    // 0x21e4
            sc.z = mad(bl, bz, sc.z);
            sc.x = mad(bl, bx, sc.x);
            sc.y = mad(bl, by, sc.y);
            P float ex_ = K.eb.x - ext.x;                         // 0x21f8
            ext.y = mad(bl, ey_, ext.y);
            ext.z = mad(bl, ez_, ext.z);
            P float mx3 = fmax_c(fmax_c(sc.x, sc.y), sc.z);       // 0x2204
            ext.x = mad(bl, ex_, ext.x);
            P float h = sat(lmul(K.s48, mx3));                    // 0x2210
            h = lmul(h, h);
            P float phx = mad(h, K.ph_da, K.ph_a);
            P float phy = mad(h, K.ph_db, K.ph_b);
            P float phz = mad(h, K.ph_dc, K.ph_c);
            phk = mad(K.g750, -h, K.g750);                        // 0x2234

            // 0x223c-0x281c: the sun's shadow.
            P float sh = 0.0f;
            if (K.f3c) {
                P float tx = trunc(lmul(asfloat(0x3d000000u), px));
                P float ty = trunc(lmul(asfloat(0x3d000000u), py));
                float4 cd0 = float4(cbv_f(b2a0, 0xd0u), cbv_f(b2a0, 0xd4u), cbv_f(b2a0, 0xd8u), cbv_f(b2a0, 0xdcu));
                uint cdc = asuint(cd0.w);
                P float lox = float(int(cdc << 16u) >> 16);       // 0x2294
                P float loy = float(int(cdc) >> 16);              // 0x22a4
                P float sx = px - cd0.x;                          // 0x229c
                P float sy = py - cd0.y;                          // 0x22ac
                sx = mad(asfloat(0xc2000000u), tx, sx);
                tx = tx - lox;
                sy = mad(asfloat(0xc2000000u), ty, sy);
                sx = mad(asfloat(0x42000000u), tx, sx);
                ty = ty - loy;
                P float sz = pz - cd0.z;                          // 0x22dc
                float4 m210 = float4(cbv_f(b280, 0x210u), cbv_f(b280, 0x214u), cbv_f(b280, 0x218u), cbv_f(b280, 0x21cu));
                float4 m220 = float4(cbv_f(b280, 0x220u), cbv_f(b280, 0x224u), cbv_f(b280, 0x228u), cbv_f(b280, 0x22cu));
                P float cu = lmul(m210.x, sx);
                sy = mad(asfloat(0x42000000u), ty, sy);
                P float cv = lmul(m220.x, sx);
                P float cw = lmul(K.a230.x, sx);
                cu = mad(m210.y, sy, cu);
                cv = mad(m220.y, sy, cv);
                cw = mad(K.a230.y, sy, cw);
                cu = mad(m210.z, sz, cu);
                cv = mad(m220.z, sz, cv);
                cw = mad(K.a230.z, sz, cw);
                cu = m210.w + cu;                                 // 0x2330
                cv = m220.w + cv;
                cw = K.a230.w + cw;
                P float ux = mad(cu, 2.0f, -1.0f);
                P float uy = mad(cv, 2.0f, -1.0f);
                float3 cs3 = 0.0f;
                P float cf = 1.0f;
                if (abs(ux) <= 1.0f && abs(uy) <= 1.0f) {
                    Texture2D<float4> t680 = ResourceDescriptorHeap[sA_680];
                    cs3 = t680.SampleLevel(samp_b, float2(cu, cv), 1.0f).xyz;    // 0x23a8
                    cf = fmax_c(abs(ux), abs(uy));
                    cf = cf + asfloat(0xbf666666u);
                    cf = sat(lmul(10.0f, cf));
                }
                P float cl = mad(cs3.y, cw, -cs3.x);              // 0x23e0
                cl = fmax_c(0.0f, cl);
                cl = fmin_c(cs3.z, cl);
                cl = lmul(asfloat(0xbfb8aa3bu), cl);
                cl = exp2(cl);
                float a244 = raw_f(a180, 0x244u), a248 = raw_f(a180, 0x248u);
                cl = sat(cl + a248);                              // 0x243c
                P float d108 = a244 - cl;
                float4 m00 = float4(cbv_f(b280, 0x0u), cbv_f(b280, 0x4u), cbv_f(b280, 0x8u), 0.0f);
                float4 m10 = float4(cbv_f(b280, 0x10u), cbv_f(b280, 0x14u), cbv_f(b280, 0x18u), 0.0f);
                P float qx3 = lmul(m00.x, sx);
                P float qy3 = lmul(m00.y, sx);
                P float qz3 = lmul(m00.z, sx);
                qx3 = mad(m10.x, sy, qx3);
                qy3 = mad(m10.y, sy, qy3);
                qz3 = mad(m10.z, sy, qz3);
                qx3 = mad(K.a20.x, sz, qx3);
                qy3 = mad(K.a20.y, sz, qy3);
                cl = mad(d108, cf, cl);                           // 0x248c
                qz3 = mad(K.a20.z, sz, qz3);
                bool depthc = K.fc8 && K.f1c4;                    // first lane 0x2494: made from scalars
                bool fade_on = K.fc8 ? K.f88 : true;              // first lane 0x2494
                P float cx[4], cy[4], cz[4], cr[4];
                [unroll] for (uint c = 0u; c < 4u; c++) {
                    uint o = c << 4u;
                    float3 scl = float3(cbv_f(b280, 0x90u + o), cbv_f(b280, 0x94u + o), cbv_f(b280, 0x98u + o));
                    float3 off = float3(cbv_f(b280, 0xd0u + o), cbv_f(b280, 0xd4u + o), cbv_f(b280, 0xd8u + o));
                    cx[c] = mad(scl.x, qx3, off.x);
                    cy[c] = mad(scl.y, qy3, off.y);
                    cz[c] = mad(scl.z, qz3, off.z);
                    cr[c] = fmax_c(abs(cx[c]), abs(cy[c]));
                    if (depthc) {
                        P float e = -0.5f + cz[c];
                        e = abs(e) + asfloat(0xbecccccdu);
                        e = fmax_c(0.0f, e);
                        e = lmul(asfloat(0x40a00001u), e);
                        cr[c] = fmax_c(e, cr[c]);
                    }
                }
                uint bits = 8u;                                   // 0x24f0
                if (K.s75 > cr[0]) bits = raw_u(a1e0, 0x52cu) == 0x3f800000u ? 9u : 8u;
                bits = K.s75 > cr[1] ? (bits | 2u) : bits;
                bits = K.s75 > cr[2] ? (bits | 4u) : bits;
                int ci = int(firstbitlow(bits));                  // 0x2690
                bool c1 = ci == 1, c2 = ci == 2, c3 = ci == 3;
                P float yy = c1 ? cy[1] : cy[0];
                P float xx = c1 ? cx[1] : cx[0];
                P float fc = float(ci);
                P float zz = c1 ? cz[1] : cz[0];
                yy = c2 ? cy[2] : yy;
                xx = c2 ? cx[2] : xx;
                P float fc5 = 0.5f + fc;
                zz = c2 ? cz[2] : zz;
                yy = c3 ? cy[3] : yy;
                xx = c3 ? cx[3] : xx;
                zz = c3 ? cz[3] : zz;
                yy = fc5 + yy;
                xx = 0.5f + xx;
                P float vv = lmul(0.25f, yy);
                P float fade = 0.0f;
                if (fade_on) {
                    bool sel = !K.fc8 ? K.casc3 : K.f3c3;         // 0x2720-0x2764
                    P float m = fmin_c(fmin_c(cr[0], cr[1]), cr[2]);   // 0x2724 v_min3
                    m = min(1.0f, m);
                    P float m3 = fmin_c(m, cr[3]);
                    m = sel ? m : m3;
                    m = sat(mad(m, asfloat(0x41855556u), asfloat(0xc0e00000u)));
                    fade = lmul(m, m);
                }
                P float shv = 1.0f;
                if (1.0f > fade) {
                    P float f01 = lmul(asfloat(0x3dcccccdu), fc);
                    P float w93 = fmax_c(0.0f, v93);
                    P float f005 = lmul(asfloat(0x3d4ccccdu), fc);
                    P float bias = w93 < f01 ? f005 : 0.0f;
                    float bw = cbv_f(b280, (((uint(ci) + 9u) * 16u) + 8u) & 0xfffffffcu);   // 0x27d4 idxen, offset 8
                    zz = mad(-bias, bw, zz);
                    Texture2D<float4> ta0 = ResourceDescriptorHeap[sB_a0];
                    shv = ta0.SampleCmpLevelZero(samp_f, float2(xx, vv), zz);        // 0x27f8
                }
                P float om = K.lim - shv;                         // 0x2810
                shv = mad(om, fade, shv);                         // 0x2814
                P float c93 = lmul(cl, ds);                       // 0x2818
                sh = lmul(c93, shv);                              // 0x281c
            }

            // 0x2820-0x2a08: the caustics.
            P float plen0 = sqrt(K.pl2);                          // 0x2820
            P float sz4 = max(asfloat(0x38d1b717u), K.sun_dir.z);
            P float3 cau = 1.0f;
            P float v84c = sat(lmul(K.s49, mx3));                 // 0x2834
            P float dt = plen0 + tt;                              // 0x2844
            sz4 = rcp_c(sz4);
            P float fd = dt + asfloat(0xc1c80000u);
            fd = sat(lmul(asfloat(0x3d23d70au), fd));
            P float plen = lmul(dep, sz4);                        // 0x2860
            fd = fmax_c(fd, v84c);                                // 0x2864
            if (1.0f > fd) {
                P float ox2 = lmul(K.sun_dir.x, plen);
                P float oy2 = lmul(K.sun_dir.y, plen);
                P float kk = lmul(K.c760z, plen);
                if (K.f778) {
                    P float q = lmul(K.s60, plen);
                    q = max(asfloat(0x38d1b717u), q);
                    q = rcp_c(q);
                    kk = q + kk;
                }
                P float km = -1.0f + kk;
                P float c106 = lmul(K.wave_k, km);
                P float c107 = mad(K.wave_k, km, 1.0f);
                if (0.0f < c107) {
                    P float lv = lmul(K.s73, dt);                 // 0x28e0
                    P float l2 = mad(asfloat(0x43fa0000u), v84c, 1.0f);
                    P float cy2 = py + K.s86;
                    P float cx2 = px + K.s86;
                    int li = int(lv);
                    l2 = lmul(l2, plen);
                    cy2 = cy2 + oy2;
                    cx2 = cx2 + ox2;
                    li = li + 1;
                    l2 = mad(l2, K.c760w, 1.0f);
                    P float u104 = mad(K.c760y, cy2, K.j68);
                    P float u105 = mad(K.c760y, cx2, K.j67);
                    P float flv = float(li);
                    l2 = log2(l2);
                    P float u102 = mad(K.c760y, cx2, K.j69);
                    P float u101 = mad(K.c760y, cy2, K.j70);
                    flv = log2(flv);
                    flv = fmax_c(flv, l2);
                    Texture2D<float4> t8e0 = ResourceDescriptorHeap[sA_8e0];
                    float3 ca = t8e0.SampleLevel(samp_e, float2(u102, u101), flv).xyz;   // 0x2968
                    float3 cb = t8e0.SampleLevel(samp_e, float2(u105, u104), flv).xyz;   // 0x2974
                    P float w104 = sat(mad(K.wave_k, c106, 1.0f));
                    P float dxa = ca.x - cb.x;
                    P float dya = ca.y - cb.y;
                    P float dza = ca.z - cb.z;
                    P float qx2 = mad(dxa, K.s46, cb.x);
                    P float qy2 = mad(dya, K.s46, cb.y);
                    P float qz2 = mad(dza, K.s46, cb.z);
                    P float n82 = mad(-K.s59, qx2, 1.0f);
                    P float m75 = lmul(K.s59, qx2);
                    P float n69 = mad(-K.s59, qy2, 1.0f);
                    P float m78 = lmul(K.s59, qy2);
                    P float n70 = mad(-K.s59, qz2, 1.0f);
                    P float m79 = lmul(K.s59, qz2);
                    m75 = mad(n82, w104, m75);
                    n82 = mad(-n82, w104, n82);
                    m78 = mad(n69, w104, m78);
                    n69 = mad(-n69, w104, n69);
                    m79 = mad(n70, w104, m79);
                    n70 = mad(-n70, w104, n70);
                    m75 = mad(n82, fd, m75);
                    m78 = mad(n69, fd, m78);
                    m79 = mad(n70, fd, m79);
                    cau = float3(m75, m78, m79);
                }
            }

            // 0x2a0c-0x2aa4: the sun's in-scatter.
            ek = float3(lmul(asfloat(0xbfb8aa3bu), ext.x), lmul(asfloat(0xbfb8aa3bu), ext.y), lmul(asfloat(0xbfb8aa3bu), ext.z));
            wd = tt + K.d37;                                      // 0x2a1c
            P float pr = lmul(K.sun_r, phx);
            P float a104 = lmul(ek.x, plen);
            P float a105 = lmul(ek.y, plen);
            P float a100 = lmul(ek.z, plen);
            P float f106 = sat(lmul(asfloat(0x3b800000u), wd));   // 0x2a40
            P float pg = lmul(K.sun_g, phy);
            pr = lmul(pr, sh);
            P float x107 = exp2(a100);
            pg = lmul(pg, sh);
            P float pb = lmul(K.sun_b, phz);
            pr = lmul(pr, cau.x);
            P float x104 = exp2(a104);
            pg = lmul(pg, cau.y);
            pb = lmul(pb, sh);
            P float s99 = sat((f106 + -0.5f) * 2.0f);             // 0x2a5c clamp mul:2
            P float x105 = exp2(a105);
            P float pb2 = lmul(pb, cau.z);
            P float s102 = mad(s99, -2.0f, 3.0f);
            s99 = lmul(s99, s99);
            sun.x = lmul(pr, x104);
            sun.z = lmul(pb2, x107);
            P float sm = lmul(s99, s102);                         // 0x2a90
            sun.y = lmul(pg, x105);

            // 0x2aa8-0x2c40: the ambient.
            P float ar = 0.0f, ag = 0.0f, ab = 0.0f;
            if (1.0f > sm) {
                Raw a120 = rA_120;
                P float om = 1.0f - sm;
                float a400 = raw_f(a180, 0x400u), a404 = raw_f(a180, 0x404u);
                float a120_0 = raw_f(a120, 0x0u);
                P float w = mad(a404, wd, 1.0f);
                w = log2(w);
                w = lmul(a400, w);
                w = fmax_c(0.0f, w);
                Texture3D<float4> t800 = ResourceDescriptorHeap[sA_800];
                float3 s3 = t800.SampleLevel(samp_b, float3(K.u, K.v, w), 0.0f).xyz;  // 0x2b10
                P float r = lmul(asfloat(0x3f62dfcfu), s3.x);
                P float g = lmul(asfloat(0x3f62dfcfu), s3.y);
                P float b = lmul(asfloat(0x3f62dfcfu), s3.z);
                r = fmax_c(0.0f, r);
                g = fmax_c(0.0f, g);
                b = fmax_c(0.0f, b);
                r = lmul(r, om);
                g = lmul(g, om);
                b = lmul(b, om);
                ar = lmul(a120_0, r);
                ag = lmul(a120_0, g);
                ab = lmul(a120_0, b);
            }
            if (K.below && 0.0f < sm) {
                Raw a120 = rA_120;
                P float e = lmul(asfloat(0xbfb8aa3bu), dep);
                P float ws = lmul(asfloat(0x3f62dfcfu), sm);
                P float eb = lmul(e, ext.z);
                P float eg = lmul(e, ext.y);
                P float er = lmul(e, ext.x);
                eb = exp2(eb);
                er = exp2(er);
                float4 a7cc = float4(raw_f(a180, 0x7ccu), raw_f(a180, 0x7d0u), raw_f(a180, 0x7d4u), 0.0f);
                float a120_8 = raw_f(a120, 0x8u);
                eg = exp2(eg);
                P float tu = mad(a7cc.z, K.posx, a7cc.x);         // 0x2be8
                P float tv = mad(a7cc.z, K.posy, a7cc.y);         // 0x2bf0
                Texture2DArray<float4> t4e0 = ResourceDescriptorHeap[sA_4e0];
                float3 s3 = t4e0.SampleLevel(samp_b, float3(tu, tv, 0.0f), 0.0f).xyz;   // 0x2c0c
                P float sb_ = lmul(ws, s3.z);
                P float sg = lmul(ws, s3.y);
                P float sr = lmul(ws, s3.x);
                sg = lmul(a120_8, sg);
                sr = lmul(a120_8, sr);
                sb_ = lmul(a120_8, sb_);
                ag = mad(sg, eg, ag);
                ar = mad(sr, er, ar);
                ab = mad(sb_, eb, ab);
            }

            // 0x2c44-0x2e50: the cluster of the sample, for samples within the clusters' range.
            Buffer<float4> tc0 = ResourceDescriptorHeap[sA_c0];
            P float ib = lmul(asfloat(0x3ea2f983u), ab);
            P float ir = lmul(asfloat(0x3ea2f983u), ar);
            P float ig = lmul(asfloat(0x3ea2f983u), ag);
            amb = float3(lmul(K.amb, ir), lmul(K.amb, ig), lmul(K.amb, ib));   // 0x2c78-0x2ca8
            maxd = h_lo(asuint(tc0.Load(1024).x) & 0xffffu);   // 0x2c88, 0x2cb0
            inr = wd <= maxd;                                     // 0x2cb8
            if (inr) {
                Raw b40 = rB_40;
                P float f = rcp_c(maxd);
                f = sat(lmul(wd, f));
                f = lmul(asfloat(0x44800000u), f);
                uint kf = min(uint(f), 0x3ffu);
                float2 lh = tc0.Load(int(kf)).xy;   // 0x2e78
                lo = asuint(lh.x);
                hi = asuint(lh.y);
                uint d518 = raw_u(a1e0, 0x518u), d514 = raw_u(a1e0, 0x514u), d510 = raw_u(a1e0, 0x510u);
                float b44 = raw_f(b40, 0x44u), b48 = raw_f(b40, 0x48u), b34 = raw_f(b40, 0x34u);
                uint qy = udiv_c(uint(lmul(b48, K.v)), d518);    // 0x2d3c-0x2dec
                uint qx = udiv_c(uint(lmul(b44, K.u)), d518);    // 0x2d30-0x2db0
                uint y105 = d514 * qy;                            // 0x2e04
                Texture2D<float4> t5a0 = ResourceDescriptorHeap[sA_5a0];
                float zf = t5a0.Load(int3(qx, qy, 0)).y;          // 0x2df0
                uint x106 = (d514 * qx) * d510;                   // 0x2dfc, 0x2e14
                P float zr = med3(zf, b34, maxd);
                zr = rcp_c(zr);
                zr = sat(lmul(wd, zr));
                zr = lmul(float(d514), zr);
                uint zi = min(uint(zr), d514 - 1u);               // 0x2e3c
                uint cidx = y105 + zi + x106;                     // 0x2e40
                c13 = cidx * 13u;                                 // 0x2e48, 0x2e50
            }
        }

        // 0x2e80-0x2f2c: the least first light and the greatest last light of the samples in range.
        uint2 mm = group_min_max(inr, lo, hi);
        uint mn = mm.x, mx = mm.y;
        uint minw = mn >> 5u, maxw = mx >> 5u;                    // 0x2f38, 0x2f40
        uint w0 = 0u;
        bool lw = false;
        if (inr) {
            Buffer<float4> t2c0 = ResourceDescriptorHeap[sA_2c0];
            w0 = asuint(t2c0.Load(int(min(c13, MAX_ELEMENT))).x);     // 0x2f68
            lw = minw <= maxw && w0 != 0u;                        // 0x2f4c-0x2f7c
        }
        if (lw) rp = rp + cam;                                    // 0x2ff4-0x2ffc: the camera added back
        // The console walks the bits of the OR over the wave of the lanes' words (0x304c-0x309c) and a lane
        // takes those in its own word, lowest first; here each lane walks its own word's bits of the same
        // mask, lowest first: the same lights in the same order. The skip over the wave (0x2f80) is then
        // the lane's own test: nothing else between it and its target passes data between lanes.
        if (lw) {
            uint s74 = (1u - mn) + mx;                            // 0x2fcc, 0x2fd0
            uint w = minw;
            for (;;) {                                            // the words, 0x3008-0x4984
                uint my = 0u;
                if ((w0 & (1u << (w & 31u))) != 0u) {
                    Buffer<float4> t2c0 = ResourceDescriptorHeap[sA_2c0];
                    my = asuint(t2c0.Load(int(min(w + c13 + 1u, MAX_ELEMENT))).x);   // 0x3040
                }
                uint s79 = w << 5u;
                int lo5 = clamp(int(mn - s79), 0, 31);            // 0x30b0 v_med3_i32
                int n = min(int(s74), 32 - lo5);
                uint mask = n != 32 ? (((1u << (uint(n) & 31u)) - 1u) << (uint(lo5) & 31u)) : 0xffffffffu;   // 0x30c0-0x30cc
                uint bits = mask & my;
                while (bits != 0u) {                              // the bits, 0x30f0-0x497c
                    uint b = firstbitlow(bits);
                    light_one(b + s79);
                    bits ^= 1u << b;
                }
                if (w == maxw) break;                             // 0x4980
                w++;
            }
        }

        // 0x4a14-0x4afc: the step.
        P float3 Sn = 0.0f, Tn = 0.0f, Fn = 0.0f;
        P float Dn = 0.0f;
        if (alive) {
            P float k84 = lmul(asfloat(0xbfb8aa3bu), seg);
            P float lx_ = amb.x + sun.x;
            P float ly_ = amb.y + sun.y;
            P float lz_ = amb.z + sun.z;
            P float tw = tt - D;                                  // 0x4a28
            P float x94 = lmul(k84, ext.x);
            P float x95 = lmul(k84, ext.y);
            P float x84 = lmul(k84, ext.z);
            lx_ = lx_ + accP.x;
            ly_ = ly_ + accP.y;
            x94 = exp2(x94);
            lz_ = lz_ + accP.z;
            P float m91 = max(asfloat(0x358637bdu), ext.x);
            P float m88 = max(asfloat(0x358637bdu), ext.y);
            P float m89 = max(asfloat(0x358637bdu), ext.z);
            x84 = exp2(x84);
            ly_ = lmul(sc.y, ly_);
            lz_ = lmul(sc.z, lz_);
            lx_ = lmul(sc.x, lx_);
            x95 = exp2(x95);
            P float o92 = 1.0f - x94;
            Fn.x = i == 0u ? accI.x : F.x;                        // 0x4a80
            P float r93 = rcp_c(m91);
            lx_ = lmul(lx_, o92);
            P float o97 = 1.0f - x84;
            Tn.x = lmul(x94, T.x);
            Fn.y = i == 0u ? accI.y : F.y;                        // 0x4a98
            P float o96 = 1.0f - x95;
            P float r88 = rcp_c(m88);
            lz_ = lmul(lz_, o97);
            ly_ = lmul(ly_, o96);
            P float r89 = rcp_c(m89);
            lx_ = lmul(lx_, r93);
            P float t2 = lmul(Tn.x, Tn.x);
            Fn.z = i == 0u ? accI.z : F.z;                        // 0x4abc
            ly_ = lmul(ly_, r88);
            Tn.z = lmul(x84, T.z);
            lz_ = lmul(lz_, r89);
            Sn.x = mad(lx_, T.x, S.x);
            P float t4 = lmul(t2, t2);
            Sn.y = mad(ly_, T.y, S.y);
            Tn.y = lmul(x95, T.y);
            Sn.z = mad(lz_, T.z, S.z);
            Dn = mad(t4, tw, D);                                  // 0x4af0
        }

        // 0x4af8-0x4dc4: the sums over the samples that took the step; 0x4dc8-0x4ed4: the chosen lane's slices.
        Sums sa = group_sums(alive, Sn, Tn);
        if (alive && chosen) store_slices(slice_of(a0), min(slice_of(a1) + 1, 67), sa.s, sa.t, sa.n, K.fx, K.fy);
        if (alive) { S = Sn; T = Tn; F = Fn; D = Dn; }
    }

    // 0x4f0c-0x530c: the samples that left the march: their sums, and the chosen lane's slices from its last pass.
    // No skip over the wave (0x4f14): with no lane that left, the block stores nothing.
    {
        Sums se = group_sums(exited, S, T);
        if (exited && chosen) store_slices(slice_of(a0x), min(slice_of(lmul(asfloat(0x3e7851ebu), e1x)) + 1, 67), se.s, se.t, se.n, K.fx, K.fy);
    }

    // 0x5344-0x57ac: what lies past the march, over all the copy's lanes, and the chosen lane's slices from its
    // far distance to the one B+0x180 holds for its 8 x 8 tile.
    Raw a120 = rA_120;
    float a120_0 = raw_f(a120, 0x0u), a120_4 = raw_f(a120, 0x4u);
    if (go) {
        Texture2D<float4> t120 = ResourceDescriptorHeap[sB_120];
        float3 far = t120.SampleLevel(samp_c, float2(K.u, K.v), 0.0f).xyz;    // 0x5368
        S.x = mad(a120_0, far.x, S.x);
        S.y = mad(a120_0, far.y, S.y);
        S.z = mad(a120_0, far.z, S.z);
    }
    {
        Sums sg = group_sums(go, S, T);
        if (chosen) {
            Texture2D<float4> t180 = ResourceDescriptorHeap[sB_180];
            float tile = t180.Load(int3(K.px >> 3u, K.py >> 3u, 0)).x;     // 0x5690
            store_slices(slice_of(K.dist), min(slice_of(tile) + 1, 67), sg.s, sg.t, sg.n, K.fx, K.fy);
        }
    }

    // 0x57c8-0x5874: the outputs.
    if (inc) {
        RWTexture2D<float4> o260 = ResourceDescriptorHeap[sB_260];
        RWTexture2D<float4> o240 = ResourceDescriptorHeap[sB_240];
        RWTexture2D<float4> o1c0 = ResourceDescriptorHeap[sB_1c0];
        RWTexture2D<float4> o220 = ResourceDescriptorHeap[sB_220];
        bool none = 0.0f == fmax_c(K.o19, K.o20);                 // 0x57f4, 0x5808
        o260[uint2(K.px, K.py)] = float4(lmul(a120_4, S.x), lmul(a120_4, S.y), lmul(a120_4, S.z), 0.0f);   // 0x585c
        o240[uint2(K.px, K.py)] = float4(none ? 0.0f : T.x, none ? 0.0f : T.y, none ? 0.0f : T.z, 1.0f);   // 0x5864
        o1c0[uint2(K.px, K.py)] = float4(D, 0.0f, 0.0f, 0.0f);    // 0x586c
        o220[uint2(K.px, K.py)] = float4(lmul(a120_4, F.x), lmul(a120_4, F.y), lmul(a120_4, F.z), 0.0f);   // 0x5874
    }
}

[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID, uint idx : SV_GroupIndex)
{
    uint lx = idx & 7u, ly = (idx >> 3u) & 7u;                    // console thread
    if (idx == 0u) g_count = 0u;
    GroupMemoryBarrierWithGroupSync();
    // Each host wave's own dword of the meetings: its number in the order the waves take one.
    uint first = 0u;
    if (WaveIsFirstLane()) InterlockedAdd(g_count, 1u, first);
    wave_id = WaveReadLaneFirst(first);
    wave_n = (64u + WaveGetLaneCount() - 1u) / WaveGetLaneCount();
    meet_set = 0u;
    views_init();

#ifdef TV_TILED_LOCAL_LIGHTS
    // 0x30-0x8c. The list grows backwards. Its entries are pixel origins,
    // with x in the low 16 bits. Dword 8 is the base of a split dispatch.
    Cbv frame = cB_2c0;
    Buffer<float4> tiles = ResourceDescriptorHeap[min(entry(ud[1].y, 0x40u), NULL_SLOT)];
    uint slot = cbv_u(frame, 0xbcu) - 1u - (gid.x + ud[2].x);
    uint origin = asuint(tiles.Load(int(min(slot, MAX_ELEMENT))).x);
    uint2 block = uint2(origin & 0xffffu, origin >> 16u) >> 3u;
    K = setup(lx, ly, uint3(block, 0u));

    // 0x90-0x13c. Dword 6 selects the side of the depth comparison to write.
    bool live = K.px < uint(cbv_f(frame, 0x10u)) && K.py < uint(cbv_f(frame, 0x14u));
    bool selected = live && (K.front == (ud[1].z == 0u));
    if (selected && K.dry) {
        // 0x1e4-0x1f4. A dry lane in this pass also clears the depth target.
        RWTexture2D<float4> scatter = ResourceDescriptorHeap[sB_260];
        RWTexture2D<float4> transmittance = ResourceDescriptorHeap[sB_240];
        RWTexture2D<float4> depth = ResourceDescriptorHeap[sB_1c0];
        uint2 p = uint2(K.px, K.py);
        scatter[p] = 0.0f;
        transmittance[p] = float4(1.0f, 1.0f, 1.0f, 0.0f);
        depth[p] = 0.0f;
    }
    run_copy(selected && !K.dry, lx, ly);
#else
    // 0x0-0x190: the pixel, its depths, and which copy takes it.
    Cbv b2c0 = cB_2c0;
    uint px = (gid.x << 3u) + lx, py = (gid.y << 3u) + ly;
    uint w = uint(cbv_f(b2c0, 0x10u)), h = uint(cbv_f(b2c0, 0x14u));   // 0x54, 0x58
    bool live = !(w <= px || h <= py);                            // 0x5c-0x74
    K = setup(lx, ly, gid);
    bool copy1 = false, copy2 = false;
    if (live) {
        Texture2D<float4> t160 = ResourceDescriptorHeap[sB_160];
        Texture2D<float4> t100 = ResourceDescriptorHeap[sB_100];
        float4 g160 = t160.GatherRed(samp_a, float2(K.u, K.v));   // 0xc0
        float4 g100 = t100.GatherRed(samp_a, float2(K.u, K.v));   // 0xc8
        bool dry160 = g160.x == 0.0f && g160.y == 0.0f && g160.z == 0.0f && g160.w == 0.0f;   // 0xd4-0x100
        bool dry100 = g100.x == 0.0f && g100.y == 0.0f && g100.z == 0.0f && g100.w == 0.0f;   // 0x10c-0x134
        if (dry160 && dry100) {
            RWTexture2D<float4> o260 = ResourceDescriptorHeap[sB_260];
            RWTexture2D<float4> o240 = ResourceDescriptorHeap[sB_240];
            o260[uint2(px, py)] = float4(0.0f, 0.0f, 0.0f, 0.0f);   // 0x178
            o240[uint2(px, py)] = float4(1.0f, 1.0f, 1.0f, 0.0f);   // 0x180
        }
        copy1 = dry160 && !dry100;
        copy2 = !dry160;
    }
    run_copy(copy1, lx, ly);                                      // 0x194-0x587c
    run_copy(copy2, lx, ly);                                      // 0x5888-0xaef0
#endif
}
