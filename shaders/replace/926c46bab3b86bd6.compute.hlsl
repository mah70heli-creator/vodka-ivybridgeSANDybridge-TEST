// 926c46bab3b86bd6, compute: CS_TransmissionVolumetricsSubmerged, the in-scatter and transmittance of the
// water seen with the camera under it. Each group of 8 x 8 threads is one console wave of 64 over an 8 x 8
// block of pixels (lane = y * 8 + x).
//
// The text: written by hand from the console listing (addresses below are the
// first copy's, 0x1e4-0x4ba4). The decompiler refuses the translation (packDouble2x32); its SPIR-V, with
// those packs made bit casts, was decompiled to GLSL and HLSL and read beside the listing as a cross-check:
// the views' types (float views read with bit casts), the near-plane mask's loads, the key of the LDS max,
// and the meetings (each host wave's sum, then wave 0's plus wave 1's, as here). Per copy, the texture
// stores, samples, comparison samples, texture loads and typed-buffer loads are the translation's in
// number (dxil-ops: 33, 92, 12, 28, 16 there; 9, 23, 3, 10, 4 here: one zero store and four mask loads at
// the entry, the rest four times there and once here).
//
// What it does.
// - Entry (0x0-0x1e0). Thread (0, 0) zeroes LDS dword 0 (0x68). Each thread takes its pixel (group * 8 +
//   thread, 0x44-0x50), its texel in the near-plane mask (table 0 +0x720, one bit per row in R16 words:
//   x = int(u * table 1 +0x40 [0x44]), y = int(v * [0x48]), u, v = pixel centre * table 1 +0x1e0 [0x28],
//   [0x2c]; clamped to table 0 +0x1e0 [0x384] - 1 and [0x388] - 1, 0xb0-0xe0) and picks the copy by the first
//   bit set of: its own (copy 4), (x + 1, y) (copy 3), (x + 1, y + 1) (copy 2), (x, y + 1) (copy 1); with none
//   it stores 0 to table 1 +0x160 (0x1d4). The four copies run in the order 1, 2, 3, 4 (0x1e4, 0x4bb0,
//   0x9568, 0xdef8), each over its own lanes.
// - The four copies are taken as one body. Shown: with the register numbers taken out, the instructions of
//   copies 2 and 3 are copy 1's as a multiset, scalar loads with their offsets, moves and modifiers
//   included, but for 9 lines each that name vcc where copy 1 names a scalar register; copy 4's differ
//   from copy 1's in the EXEC it saves and restores for the copies after it (copy 1 is the innermost of
//   the entry's branches, 0x100-0x1dc) and in two scalar-made values that copy 1 passes through a
//   first-lane read; copies 2 to 4 begin with an s_setreg of the f64 rounding mode to nearest (the
//   default). Not shown: that the data flows the same way in each; copy 1 was read instruction by
//   instruction, the others were not.
// - LDS dword 0 is not cleared between the copies: a later copy's max holds the earlier copies' keys, and
//   where an earlier copy's lane holds the greatest, no lane of the later copy is `chosen` and that copy
//   writes no slice (0x3ec, 0x444, 0x45c, 0x4170), as on the console.
// - Per copy: setup() (0x1e4-0x13b0), then the key (f16 of the distance << 16 | y << 8 | x) is maxed into
//   LDS dword 0 (0x3ec) and read back (0x404): the lane it names is `chosen`, the one that writes the
//   froxel slices. A march of 8 segments (s47, 0x13c8-0x42a0): segment i spans
//   0.2425 (2^(1.25 i) - 1) to 0.2425 (2^(1.25 (i + 1)) - 1), the last ending at the lane's distance,
//   sampled at a dithered point. A lane leaves when the point is past its distance (0x1438) or its
//   transmittance is 0 (0x1454-0x147c); the march ends when no lane is left (0x1448, 0x1480) or after the
//   eighth segment. Each sample: the medium (0x148c-0x1628), the sun's shadow from the cloud map and the
//   cascades (0x162c-0x1bcc), the caustics (0x1bd0-0x1da4), the sun (0x1dac-0x1e44), the ambient
//   (0x1e48-0x1fd8), the clustered lights (0x1fdc-0x3d2c, light_one: one light, 0x24c8-0x3d14), the step
//   (0x3dfc-0x3ea4). The wave's sums of the new in-scatter and transmittance and its count of lanes
//   (0x3eac-0x415c) give the averages the chosen lane writes into the slices of table 1 +0x120 and +0x140
//   that the segment covers (0x4160-0x4270). After the march: the same for the lanes that left, with their
//   last segment (0x42ac-0x4698); then the far in-scatter of table 1 +0xc0 added, and the same over all the
//   copy's lanes for the slices from the distance to it + 250 (0x46bc-0x4af4); the outputs, table 1 +0x180
//   (in-scatter) and +0x160 (transmittance with a 1/1024 dither, 0 where the three depths are 0), at the
//   pixel (0x4afc-0x4b6c).
// - The lights: the cluster of the sample (table 0 +0xc0, +0x5a0; 0x1fdc-0x21ec); over the wave, the least
//   first light and the greatest last light of the samples within the clusters' range (0x21f4-0x2294); words
//   of the cluster's bit list from the least to the greatest (0x23c0-0x3d2c), and in each the bits of the
//   wave's OR of the lanes' words within that range, lowest first (0x2408-0x3d24); a lane takes a light whose
//   bit is in its own word.
//
// Devices of the translator not written here, and why.
// - Its 4096 guards on loops: each loop has its own stop: the march s47 > 7 (0x429c); the words w == the
//   greatest (0x3d28); the bits, the lowest bit removed each pass (0x3d1c-0x3d24); the slices, z >= the
//   last, at most 67 (0x41f0, 0x4270); the light's planes, n <= 255 (0x26f4).
// - Its first-lane reads (ballots and shuffles over the wave): every v_readfirstlane in the listing reads
//   a value made from scalar registers and constants alone, so it is the lane's own value: the setup's
//   (0xaac-0x129c), the segment bounds (0x1410, 0x1414), the cascade flags (0x1860, 0x1874), the
//   division's reciprocal (0x20d8), the word counter (0x23c8), the bits (0x2484, 0x24a8), the light record's
//   words (0x2568-0x25d8), the slices (0x41e4, 0x41e8).
// - Its count of host waves as the console lane: the console lane is the thread's index in the group (the
//   translation's numbering of x = lane % 8, y = lane / 8 kept). The waves still take a number each, for
//   their dwords of the meetings.
// - The OR of the lanes' words (0x2408-0x2450) and the test over the wave that skips the lights (0x22e0):
//   the console walks the bits of the OR and a lane takes those in its own word, lowest first; each lane
//   here walks its own word's bits of the same mask, lowest first: the same lights in the same order. No
//   other operation across lanes lies between 0x22e0 and its target, so the skip is the lane's own test.
// - The two tests over the wave at the march's head (0x1448, 0x1480) branch to the same place (0x42a8):
//   one test after both exits.
// Slots and bounds.
// - Each table entry is read from its list once, at the start (views_init), with its view's shift; the
//   handles are made where the console loads the descriptor. The slot's min(word, 999999) stays.
// - The read of a table's list has no bound (below 2^29 by its arithmetic). A heap index from an address
//   word keeps one bound, min(x, 606782).
// - Raw views read at a constant offset, table 0 +0x240 at ((w & 0x1ff) << 4) + 12 at most (0x3a94) and
//   table 0 +0x0 at a 9-bit field * 0x88 + 4 at most (0x2834, 0x2860) have neither the wrap test nor the
//   bound; reads at offsets made from a light's number (table 0 +0x80, +0x200) or from the setup's region
//   (table 0 +0x20, 0x550) keep both, as do the constant views (their base comes from the table's word).
// - The cluster's z bin (table 0 +0xc0) at k <= 1023 (0x20ac) has no bound; the cluster's words (table 0
//   +0x2c0 at 13 c and after, 0x22c4, 0x23f8) keep theirs.
// Float forms.
// - The console's min and max with a non-zero constant operand (0x14d4, 0x1b04, 0x1bd0, 0x1c44, 0x3b90,
//   0x3ba0, 0x3e28-0x3e38) are plain min and max: the select that orders -0 below +0 needs both operands
//   zero. The median at 0x474 has ordered constant bounds: clamp.
// - Every other legacy multiply, min, max and median keeps the console's form: that no operand is infinite
//   or NaN, or that the sign of a zero is not read, is not shown.
// Meetings kept (data between lanes), each one barrier, the host waves' parts in their own dwords: the LDS
// max (0x3ec, 0x404; LDS dword 0 is written again only in the next copy, after a meeting); the least and
// greatest light (0x21f4-0x2294) in one; the sums and the count (0x3eac-0x415c, and the two after the
// march) in one each; the tests over the wave that end the march, skip the block of the lanes that left
// (0x42b4) and skip a copy with no lane.
//
// Not established.
// - The gobo and projection cubes (0x310c, 0x31bc, 0x32a4, 0x3354) are sampled here as cubes with the
//   console's direction; the console picks the face with v_cubeid and samples the face with its own
//   coordinates. Where two components tie in magnitude the face may differ.
// - The order of the wave sums: the console adds by DPP rows, here each host wave adds its 32 lanes and
//   then the two are added (the translation's order).

#define P

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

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
uint tbl_b(uint b) { return entry(ud[1].y, b); }   // table 1 (user-data dword 5, s[72:73])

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

// A raw buffer view, read at the console's byte offset plus the view's shift (t253).
struct Raw { uint slot; uint shift; };
Raw raw(uint e)
{
    Raw r;
    r.slot = min(e, NULL_SLOT);
    r.shift = view_shifts.Load(min(min(e, 2097151u) << 2u, MAX_BYTE));
    return r;
}
uint raw_u(Raw r, uint off)
{
    uint a = off + r.shift;
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    return b.Load((min(a < r.shift ? off : a, MAX_BYTE) >> 2u) << 2u);
}
float raw_f(Raw r, uint off) { return asfloat(raw_u(r, off)); }
// At an offset the listing bounds (a constant, or 0x3a94's (w & 0x1ff) << 4 plus 12 at most): far below
// 2^31 - 12, so neither the wrap test nor the bound.
uint raw_ku(Raw r, uint off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    return b.Load(((off + r.shift) >> 2u) << 2u);
}
float raw_kf(Raw r, uint off) { return asfloat(raw_ku(r, off)); }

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

// The console's unsigned division sequence (0x20c0-0x218c: v_rcp_iflag_f32 of the divisor, two corrections).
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

// The views, each read from its table once (the tables' lists do not change within a dispatch).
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
static Cbv cB_1a0;
static Cbv cB_1c0;
static Cbv cB_1e0;
static uint sA_c0;
static uint sA_2c0;
static uint sA_3e0;
static uint sA_440;
static uint sA_4a0;
static uint sA_4e0;
static uint sA_5a0;
static uint sA_660;
static uint sA_680;
static uint sA_700;
static uint sA_720;
static uint sA_780;
static uint sA_800;
static uint sA_880;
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
    cB_1a0 = cbv(tbl_b(0x1a0u));
    cB_1c0 = cbv(tbl_b(0x1c0u));
    cB_1e0 = cbv(tbl_b(0x1e0u));
    sA_c0 = min(tbl_a(0xc0u), NULL_SLOT);
    sA_2c0 = min(tbl_a(0x2c0u), NULL_SLOT);
    sA_3e0 = min(tbl_a(0x3e0u), NULL_SLOT);
    sA_440 = min(tbl_a(0x440u), NULL_SLOT);
    sA_4a0 = min(tbl_a(0x4a0u), NULL_SLOT);
    sA_4e0 = min(tbl_a(0x4e0u), NULL_SLOT);
    sA_5a0 = min(tbl_a(0x5a0u), NULL_SLOT);
    sA_660 = min(tbl_a(0x660u), NULL_SLOT);
    sA_680 = min(tbl_a(0x680u), NULL_SLOT);
    sA_700 = min(tbl_a(0x700u), NULL_SLOT);
    sA_720 = min(tbl_a(0x720u), NULL_SLOT);
    sA_780 = min(tbl_a(0x780u), NULL_SLOT);
    sA_800 = min(tbl_a(0x800u), NULL_SLOT);
    sA_880 = min(tbl_a(0x880u), NULL_SLOT);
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
}

// ---- group memory ----
// g_lds0: the console's LDS dword 0 (0x68, 0x3ec, 0x404). g_meet: the meetings through which a wave-wide
// value of the console's wave of 64 is made from the host waves' own: each host wave writes its part into
// its own dwords, one barrier, every thread reads them all. Two sets used in turn: a set is written again
// only two meetings later, after the barrier of the meeting between, so every thread has read it by then.
// Every meeting is reached by every thread of the group (uniform control flow).
static const uint MAX_WAVES = 16u;                                // 64 threads, waves of 4 lanes or more
groupshared uint g_lds0;
groupshared uint g_meet[2][MAX_WAVES][8];
groupshared uint g_count;
static uint wave_id;          // the host wave's number in the group
static uint wave_n;           // host waves in the group
static uint meet_set;         // the set the next meeting uses

uint meet_begin() { uint m = meet_set; meet_set ^= 1u; return m; }

bool meet_any(bool b)
{
    uint m = meet_begin();
    bool w = WaveActiveAnyTrue(b);
    if (WaveIsFirstLane()) g_meet[m][wave_id][0] = w ? 1u : 0u;
    GroupMemoryBarrierWithGroupSync();
    uint r = 0u;
    for (uint k = 0u; k < wave_n; k++) r |= g_meet[m][k][0];
    return r != 0u;
}

// The least of `lo` and the greatest of `hi` over the lanes with `act`.
uint2 meet_minmax(bool act, uint lo, uint hi)
{
    uint m = meet_begin();
    uint wl = WaveActiveMin(act ? lo : 0xffffffffu);
    uint wh = WaveActiveMax(act ? hi : 0u);
    if (WaveIsFirstLane()) { g_meet[m][wave_id][0] = wl; g_meet[m][wave_id][1] = wh; }
    GroupMemoryBarrierWithGroupSync();
    uint2 r = uint2(0xffffffffu, 0u);
    for (uint k = 0u; k < wave_n; k++) { r.x = min(r.x, g_meet[m][k][0]); r.y = max(r.y, g_meet[m][k][1]); }
    return r;
}

// The sums of S and T over the lanes with `act` (each host wave's sum, then the waves' in their order) and
// their count.
struct Sums { float3 S; float3 T; uint n; };
Sums meet_sums(bool act, float3 S, float3 T)
{
    uint m = meet_begin();
    float sx = WaveActiveSum(act ? S.x : 0.0f), sy = WaveActiveSum(act ? S.y : 0.0f), sz = WaveActiveSum(act ? S.z : 0.0f);
    float tx = WaveActiveSum(act ? T.x : 0.0f), ty = WaveActiveSum(act ? T.y : 0.0f), tz = WaveActiveSum(act ? T.z : 0.0f);
    uint n = WaveActiveCountBits(act);
    if (WaveIsFirstLane()) {
        g_meet[m][wave_id][0] = asuint(sx); g_meet[m][wave_id][1] = asuint(sy); g_meet[m][wave_id][2] = asuint(sz);
        g_meet[m][wave_id][3] = asuint(tx); g_meet[m][wave_id][4] = asuint(ty); g_meet[m][wave_id][5] = asuint(tz);
        g_meet[m][wave_id][6] = n;
    }
    GroupMemoryBarrierWithGroupSync();
    Sums r;
    P float3 rs = float3(asfloat(g_meet[m][0][0]), asfloat(g_meet[m][0][1]), asfloat(g_meet[m][0][2]));
    P float3 rt = float3(asfloat(g_meet[m][0][3]), asfloat(g_meet[m][0][4]), asfloat(g_meet[m][0][5]));
    r.n = g_meet[m][0][6];
    for (uint k = 1u; k < wave_n; k++) {
        rs = rs + float3(asfloat(g_meet[m][k][0]), asfloat(g_meet[m][k][1]), asfloat(g_meet[m][k][2]));
        rt = rt + float3(asfloat(g_meet[m][k][3]), asfloat(g_meet[m][k][4]), asfloat(g_meet[m][k][5]));
        r.n += g_meet[m][k][6];
    }
    r.S = rs;
    r.T = rt;
    return r;
}

// ---- what every lane computes before the march (0x1e4-0x13a8), the same in each copy ----
struct Setup
{
    uint px, py;                     // v6, v7
    float u, v;                      // v9, v8
    float d0, d1, dg;                // v10, v11, v12: the three depths
    float dither;                    // v13
    float dist;                      // v14
    float level;                     // v15
    float3 ray;                      // v17, v16, v18 (x, y, z as the positions pair them)
    float3 view;                     // v20, v19, v21
    float3 sc_a;                     // v27, v26, v25
    float3 ex_a;                     // v37, v38, v39
    float3 sc_b;                     // v32, v33, v34
    float3 ex_b;                     // v41, v42, v43
    float sc_k;                      // v28
    float ph_a, ph_b, ph_c;          // v48, v44, v45
    float ph_da, ph_db, ph_dc;       // v54, v55, v56
    float g750;                      // v40
    float wave_k;                    // v52
    float j49, j50, j51, j53;        // v49, v50, v51, v53
    uint2 cellBegin, cellEnd;
    bool below;                      // v128 18/19: -cbB1c0[0xc8] >= level
    // uniform values
    float sun_r, sun_g, sun_b;       // s74, s75, s82
    float s83, s86, s46, s45, s104;
    bool fog, f3c, fc8, f1c4, f88, casc3, f3c3, f778;
    float s778, s794, s75c, s72c;
    float4 c760;                     // s64..s67
    float3 sun_dir;                  // s52, s53, s54 (A+0x180 0xec..0xf4)
    float s58, s59, s60;             // cbB1e0 0xc8, 0xcc, 0xd4
    float3 b170;                     // s68, s69, s70: cbB1e0 0x170..0x178
    float s40, s41;                  // cbA980 0xab8, 0xabc
    float amb;                       // cbB1e0 0x8c (v128 16)
    float4 a20, a230;                // s76..s79 cbB1a0 0x20..0x2c, s88..s91 cbB1a0 0x230..0x23c
};

Setup setup(uint lx, uint ly, uint3 gid)
{
    Setup k;
    Cbv b1e0 = cB_1e0;
    Cbv a980 = cA_980;
    Raw b40 = rB_40;
    Raw a1e0 = rA_1e0;

    k.px = (gid.x << 3u) + lx;                                    // 0x44
    k.py = (gid.y << 3u) + ly;                                    // 0x50
    P float fy = float(k.py) + 0.5f;                              // 0x88-0x94
    P float fx = float(k.px) + 0.5f;
    k.v = asfloat(cbv_u(b1e0, 0x2cu)) * fy;                       // 0xb0
    k.u = asfloat(cbv_u(b1e0, 0x28u)) * fx;                       // 0xb4

    // 0x208-0x384: depths, distance, dither, water level.
    P float ndcx = mad(k.u, 2.0f, -1.0f);                         // v23
    float s40 = cbv_f(a980, 0x930u);
    uint s41 = cbv_u(b1e0, 0x0u);
    P float qx = cbv_f(b1e0, 0x40u) * k.u;
    P float qy = cbv_f(b1e0, 0x44u) * k.v;
    Texture2D<float4> t100 = ResourceDescriptorHeap[sB_100];
    Texture2D<float4> t60 = ResourceDescriptorHeap[sB_60];
    Texture2D<float4> ta0 = ResourceDescriptorHeap[sB_a0];
    Texture2DArray<float4> noise = ResourceDescriptorHeap[sA_780];
    float4 g = t100.GatherRed(samp_a, float2(k.u, k.v));          // 0x264
    k.d0 = t60.Load(int3(k.px, k.py, 0)).x;                       // 0x270
    k.d1 = ta0.Load(int3(uint(int(qx)), uint(int(qy)), 0)).y;     // 0x278
    float nz = noise.Load(int4(k.px & 63u, k.py & 63u, 1, 0)).x;  // 0x2a0
    P float vf = 1.0f - k.v;                                      // 0x2b4
    P float ndcy = mad(vf, 2.0f, -1.0f);                          // 0x2b8
    P float k1 = raw_kf(b40, 0xcu) + 1.0f;                         // 0x2c4
    P float frame = float((s41 & 63u) & 0xffu);                   // 0x2cc-0x2d8
    bool lvl_m1 = s40 == -1.0f;                                   // 0x2dc
    P float ry = mad(raw_kf(b40, 0x20u), ndcy, raw_kf(b40, 0x24u)); // 0x2d0
    ry = mad(raw_kf(b40, 0x1cu), ndcx, ry);                        // 0x2e4
    k.dg = fmax_c(fmax_c(fmax_c(g.x, g.y), g.z), g.w);            // 0x2ec, 0x304
    P float r0 = rcp_c(k1 - k.d0);                                // 0x2f8, 0x308
    P float r1 = rcp_c(k1 - k.d1);                                // 0x300, 0x314
    P float r2 = rcp_c(k1 - k.dg);                                // 0x310, 0x328
    P float rx = mad(raw_kf(b40, 0x14u), ndcy, raw_kf(b40, 0x18u)); // 0x318
    P float rz = mad(ndcy, raw_kf(b40, 0x2cu), raw_kf(b40, 0x30u)); // 0x320
    rz = mad(raw_kf(b40, 0x28u), ndcx, rz);                        // 0x330
    rx = mad(raw_kf(b40, 0x10u), ndcx, rx);                        // 0x334
    float b8 = raw_kf(b40, 0x8u);
    P float z0 = lmul(b8, r0);                                    // 0x32c
    P float z1 = lmul(b8, r1);                                    // 0x338
    P float z2 = lmul(b8, r2);                                    // 0x34c
    P float dn = mad(asfloat(0x3f1e377au), frame, nz);            // 0x340
    P float dd = fmin_c(z0, z1);                                  // 0x348
    dd = k.d1 != 0.0f ? dd : z0;                                  // 0x30c, 0x350
    k.dither = fract_c(dn);                                       // 0x354
    k.dist = fmin_c(z2, dd);                                      // 0x35c
    k.level = lvl_m1 ? cbv_f(a980, 0x74cu) : s40;                 // 0x358-0x384

    // 0x388-0x504: the view ray, the sun's colour and phase.
    Cbv b1c0 = cB_1c0;
    Raw b0 = rB_0;
    Raw a180 = rA_180;
    Raw a220 = rA_220;
    P float l2 = lmul(ry, ry);                                    // 0x398
    l2 = mad(rx, rx, l2);                                         // 0x3b8
    l2 = mad(rz, rz, l2);                                         // 0x3d4
    P float rl = rsqrt(l2);                                       // 0x3f4
    P float ny = lmul(rl, ry);                                    // 0x424 v16
    P float nx = lmul(rl, rx);                                    // 0x428 v17
    P float nzz = lmul(rl, rz);                                   // 0x42c v18
    k.ray = float3(nx, ny, nzz);
    P float m2 = lmul(ny, ny);                                    // 0x430
    m2 = mad(nx, nx, m2);                                         // 0x43c
    m2 = mad(nzz, nzz, m2);                                       // 0x458
    k.sun_dir = float3(raw_kf(a180, 0xecu), raw_kf(a180, 0xf0u), raw_kf(a180, 0xf4u));
    float s10c8 = cbv_f(b1c0, 0xc8u);
    P float fogt = lmul(asfloat(0xb903126fu), s10c8);             // 0x44c
    fogt = log2(fogt);                                            // 0x46c
    P float ml = rsqrt(m2);                                       // 0x470
    P float gph = clamp(k.sun_dir.z, asfloat(0x38d1b717u), 1.0f); // 0x474
    fogt = lmul(0.25f, fogt);                                     // 0x480
    P float omg = 1.0f - gph;                                     // 0x488
    fogt = exp2(fogt);                                            // 0x48c
    P float vx = lmul(ml, nx);                                    // 0x490 v20
    P float vz = lmul(ml, nzz);                                   // 0x494 v21
    P float omg2 = lmul(omg, omg);                                // 0x498
    Texture1D<float4> t880 = ResourceDescriptorHeap[sA_880];
    float3 sunc = t880.SampleLevel(samp_b, fogt, 0.0f).xyz;      // 0x49c
    P float vy = lmul(ml, ny);                                    // 0x4b8 v19
    k.view = float3(vx, vy, vz);
    float a220_54 = raw_kf(a220, 0x54u);                           // 0x4bc s55
    P float g98 = lmul(asfloat(0x3f7ae148u), omg);                // 0x4cc
    P float omg4 = lmul(omg2, omg2);                              // 0x4d4
    P float cs = lmul(k.sun_dir.y, vy);                           // 0x4d8
    uint s74w = cbv_u(a980, 0x73cu);                              // 0x414
    bool bit3_clear = (s74w & 8u) == 0u;                          // 0x4e0-0x4f8
    P float sunk = mad(-omg4, g98, asfloat(0x3f7ae148u));         // 0x4e8 v30
    cs = mad(k.sun_dir.x, vx, cs);                                // 0x4f4
    cs = mad(k.sun_dir.z, vz, cs) * 2.0f;                         // 0x4fc v29
    float3 c730 = float3(cbv_f(a980, 0x730u), cbv_f(a980, 0x734u), cbv_f(a980, 0x738u));   // s60..s62
    float3 c740 = float3(cbv_f(a980, 0x740u), cbv_f(a980, 0x744u), cbv_f(a980, 0x748u));   // s0..s2
    int s56 = asint(cbv_u(b1e0, 0xc0u));

    // 0x504-0xbdc: the scattering colours.
    P float3 sa, ea, sb, eb;
    P float sck = 0.0f;
    uint s44 = 0u;
    bool f40 = (s74w & 40u) == 40u;
    bool f16 = (s74w & 16u) != 0u;
    if (s56 > -1) {
        // 0x50c-0x610
        sa = c730; ea = c740; sb = c730; eb = c740;
        uint bit2 = 0u;
        if (!bit3_clear) {
            Raw a20 = rA_20;
            uint base = uint(s56) << 6u;                          // 0x550
            uint w = raw_u(a20, base + 24u);                      // 0x560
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
                // 0xa70
                sa = 0.0f; ea = 0.0f; sb = 0.0f; eb = 0.0f; sck = 0.0f; bit2 = 0u;
            }
        }
        // 0xaa8
        s44 = bit2;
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
        ea = float3(fmax_c(ea.x, sa.x), fmax_c(ea.y, sa.y), fmax_c(ea.z, sa.z));   // 0xb34-0xb3c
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
        eb = float3(fmax_c(eb.x, sb.x), fmax_c(eb.y, sb.y), fmax_c(eb.z, sb.z));   // 0xbb8-0xbc0
    } else {
        // 0x614-0xa6c
        sa = c730; sb = c740;
        if (!bit3_clear) {
            Cbv a9c0 = cA_9c0;
            float2 b44 = float2(raw_kf(b40, 0x44u), raw_kf(b40, 0x48u));
            uint s3 = raw_ku(a1e0, 0x5f0u) & 63u;                  // 0x670, 0x684
            int qxi = int(lmul(b44.x, k.u)) & 63;                 // 0x67c-0x690
            int qyi = int(lmul(b44.y, k.v)) & 63;
            float n2 = noise.Load(int4(qxi, qyi, 2, 0)).x;        // 0x698
            float n1 = noise.Load(int4(qxi, qyi, 1, 0)).x;        // 0x6a4
            P float fr = float(s3 & 0xffu);                       // 0x6c4
            float s82 = cbv_f(b1e0, 0x98u), s83 = cbv_f(b1e0, 0x9cu);
            float s76 = cbv_f(b1c0, 0xc0u), s77 = cbv_f(b1c0, 0xc4u);
            float c0 = cbv_f(a9c0, 0x0u), c4 = cbv_f(a9c0, 0x4u), c8 = cbv_f(a9c0, 0x8u), cc = cbv_f(a9c0, 0xcu);
            float c10 = cbv_f(a9c0, 0x10u), c14 = cbv_f(a9c0, 0x14u), c18 = cbv_f(a9c0, 0x18u), c1c = cbv_f(a9c0, 0x1cu);
            P float jr = rcp_c(s83) * 4.0f;                       // 0x700
            P float r1c = rcp_c(c1c);                             // 0x708
            jr = (isinf(jr)) ? abs(jr) : jr;                      // 0x70c-0x724
            P float r18 = rcp_c(c18);                             // 0x720
            P float rcc = rcp_c(cc);                              // 0x728
            jr = sat(lmul(s83, -jr));                             // 0x730
            jr = lmul(s82, jr);                                   // 0x738
            P float j2 = mad(asfloat(0x3f1e377au), fr, n2);       // 0x740
            P float j1 = mad(asfloat(0x3f1e377au), fr, n1);       // 0x74c
            j2 = fract_c(j2);                                     // 0x754
            j1 = fract_c(j1);                                     // 0x758
            P float r8 = rcp_c(c8);                               // 0x75c
            j2 = mad(j2, 2.0f, -1.0f);                            // 0x768
            j1 = mad(j1, 2.0f, -1.0f);                            // 0x770
            P float oy = mad(jr, j2, -s77);                       // 0x778 v48
            P float ox = mad(jr, j1, -s76);                       // 0x780 v49
            P float ay = mad(-(oy - c4), rcc, 1.0f);              // 0x788, 0x7a0
            P float ax = lmul(ox - c0, r8);                       // 0x78c, 0x7a8
            P float by = mad(-(oy - c14), r1c, 1.0f);             // 0x790, 0x7ac
            P float bx = lmul(ox - c10, r18);                     // 0x794, 0x7b4
            Texture2D<float4> t440 = ResourceDescriptorHeap[sA_440];
            Texture2D<float4> t660 = ResourceDescriptorHeap[sA_660];
            Texture2D<float4> t3e0 = ResourceDescriptorHeap[sA_3e0];
            Texture2D<float4> t900 = ResourceDescriptorHeap[sA_900];
            float4 x440 = t440.SampleLevel(samp_b, float2(ax, ay), 0.0f);   // 0x7bc
            float4 x660 = t660.SampleLevel(samp_b, float2(bx, by), 0.0f);   // 0x7c8
            float4 x3e0 = t3e0.SampleLevel(samp_b, float2(ax, ay), 0.0f);   // 0x7d4
            float4 x900 = t900.SampleLevel(samp_b, float2(bx, by), 0.0f);   // 0x7e0
            P float hy = lmul(c1c, 0.5f);                         // 0x7ec
            P float hx = lmul(c18, 0.5f);                         // 0x7f4
            P float ey = mad(-0.5f, c1c, oy);                     // 0x7fc
            P float ex = mad(-0.5f, c18, ox);                     // 0x804
            hy = rcp_c(hy);
            ey = ey - c14;                                        // 0x810
            ex = ex - c10;                                        // 0x814
            hx = rcp_c(hx);
            hy = sat(lmul(abs(ey), hy));                          // 0x81c
            hx = sat(lmul(abs(ex), hx));                          // 0x824
            P float t = fmax_c(hx, hy);                           // 0x82c
            t = t + asfloat(0xbf4ccccdu);                         // 0x830
            t = sat(lmul(asfloat(0x40a00001u), t));               // 0x838
            P float t2 = lmul(t, t);                              // 0x844
            t = mad(-2.0f, t, 3.0f);                              // 0x848
            t = lmul(t2, t);                                      // 0x850
            P float4 a = float4(mad(t, x440.x - x660.x, x660.x), mad(t, x440.y - x660.y, x660.y),
                                mad(t, x440.z - x660.z, x660.z), mad(t, x440.w - x660.w, x660.w));   // 0x858-0x898
            P float4 b = float4(mad(t, x3e0.x - x900.x, x900.x), mad(t, x3e0.y - x900.y, x900.y),
                                mad(t, x3e0.z - x900.z, x900.z), mad(t, x3e0.w - x900.w, x900.w));   // 0x864-0x8b0
            sa = float3(lmul(a.x, a.w), lmul(a.y, a.w), lmul(a.z, a.w));    // 0x8b8-0x8cc
            sb = float3(lmul(b.x, b.w), lmul(b.y, b.w), lmul(b.z, b.w));
        }
        // 0x8d0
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
        // 0x948-0xa6c: here sb is the extinction of the first set.
        Cbv a9a0 = cA_9a0;
        ea = float3(fmax_c(sb.x, sa.x), fmax_c(sb.y, sa.y), fmax_c(sb.z, sa.z));   // 0x968-0x970
        P float rz3 = rcp_c(ea.z);                                // 0x978
        P float dyy = ea.y - sa.y;                                // 0x97c
        P float dzz = ea.z - sa.z;                                // 0x980
        P float rx3 = rcp_c(ea.x);                                // 0x984
        P float ry3 = rcp_c(ea.y);                                // 0x988
        P float fz = sat(lmul(sa.z, rz3));                        // 0x98c
        float4 c190 = float4(cbv_f(a9a0, 0x190u), cbv_f(a9a0, 0x194u), cbv_f(a9a0, 0x198u), cbv_f(a9a0, 0x19cu));
        float2 cc0 = float2(cbv_f(b1c0, 0xc0u), cbv_f(b1c0, 0xc4u));
        float2 c180 = float2(cbv_f(b1e0, 0x180u), cbv_f(b1e0, 0x184u));
        P float fx3 = sat(lmul(sa.x, rx3));                       // 0x9c0
        P float fy3 = sat(lmul(sa.y, ry3));                       // 0x9c8
        P float wt = sat(1.0f - c180.y);                          // 0x9e4
        P float ty = sat(mad(c190.y, -cc0.y, c190.w));            // 0x9ec
        P float tx = sat(mad(c190.x, -cc0.x, c190.z));            // 0x9f4
        Texture2D<float4> t920 = ResourceDescriptorHeap[sA_920];
        float sz = t920.SampleLevel(samp_a, float2(tx, ty), 0.0f).z;    // 0xa10
        P float sk = lmul(asfloat(0x40bf4000u), c180.x);          // 0xa1c
        sz = lmul(sk, sz);                                        // 0xa2c
        P float dxx = ea.x - sa.x;                                // 0xa30
        sb = float3(mad(fx3, sz, sa.x), mad(fy3, sz, sa.y), mad(fz, sz, sa.z));    // 0xa34-0xa44
        sck = 1.0f;                                               // 0xa4c
        eb = float3(mad(wt, dxx, sb.x), mad(wt, dyy, sb.y), mad(wt, dzz, sb.z));   // 0xa54-0xa64
    }
    k.sc_a = sa; k.ex_a = ea; k.sc_b = sb; k.ex_b = eb; k.sc_k = sck;
    float3 c750 = float3(cbv_f(a980, 0x750u), cbv_f(a980, 0x754u), cbv_f(a980, 0x758u));
    k.g750 = c750.x;                                              // v40

    // 0xbe0-0xd24: the current's offset (uniform).
    float4 a344 = float4(raw_kf(a1e0, 0x344u), raw_kf(a1e0, 0x348u), raw_kf(a1e0, 0x34cu), raw_kf(a1e0, 0x350u));
    float4 cab8 = float4(cbv_f(a980, 0xab8u), cbv_f(a980, 0xabcu), cbv_f(a980, 0xac0u), cbv_f(a980, 0xac4u));
    float2 bc0 = float2(cbv_f(b1c0, 0xc0u), cbv_f(b1c0, 0xc4u));
    k.s40 = cab8.x; k.s41 = cab8.y;
    k.s60 = cbv_f(b1e0, 0xd4u);
    float s56f = cbv_f(b1e0, 0xe8u);
    P float iw = rcp_c(a344.z - a344.x);                          // 0xc18, 0xc40
    P float wy = lmul(-bc0.y - a344.y, iw);                       // 0xc28, 0xc44
    P float wx = lmul(-bc0.x - a344.x, iw);                       // 0xc20, 0xc48
    P float cy = lmul(asfloat(0x3dcccccdu), cab8.z);              // 0xc4c v47 (0xac0)
    P float sy0 = sat(wy);                                        // 0xc58
    P float sx0 = sat(wx);                                        // 0xc60
    P float cx = lmul(asfloat(0x3dcccccdu), cab8.w);              // 0xc78 v36 (0xac4)
    P float wk = 0.5f;                                            // 0xc84 v46
    if (wy == sy0 && wx == sx0) {                                 // 0xc6c-0xca4 (uniform)
        Texture2D<float4> t700 = ResourceDescriptorHeap[sA_700];
        float3 w3 = t700.SampleLevel(samp_b, float2(wx, wy), 0.0f).xyz;   // 0xcd4
        P float ex2 = mad(wx, 2.0f, -1.0f);                       // 0xcc8
        P float ey2 = mad(wy, 2.0f, -1.0f);                       // 0xce0
        P float e = fmax_c(abs(ex2), abs(ey2));                   // 0xcec
        e = sat(lmul(5.0f, 1.0f - e));                            // 0xcf8, 0xcfc
        P float ox2 = mad(2.0f, w3.x, -1.0f - cy);                // 0xcf4, 0xd0c
        P float oy2 = mad(2.0f, w3.y, -1.0f - cx);                // 0xce8, 0xd10
        P float oz2 = w3.z - 0.5f;                                // 0xd14
        cy = mad(ox2, e, cy);                                     // 0xd18
        cx = mad(oy2, e, cx);                                     // 0xd1c
        wk = mad(oz2, e, 0.5f);                                   // 0xd20
    }

    // 0xd28-0x13a8: phases, the sun, the hash, flags.
    Cbv b1a0 = cB_1a0;
    float2 c1d0 = float2(cbv_f(a980, 0x1d0u), cbv_f(a980, 0x1d4u));
    float s37 = raw_kf(a1e0, 0x608u);
    float s36 = cbv_f(b1a0, 0x3cu);
    float s12a = cbv_f(b1a0, 0x88u), s13a = cbv_f(b1a0, 0x8cu);
    k.s83 = 0.0f;
    float s38 = cbv_f(b1a0, 0x158u);
    uint s14a = cbv_u(b1a0, 0x1c4u), s15a = cbv_u(b1a0, 0x1c8u);
    k.s72c = cbv_f(a980, 0x72cu);
    k.s75c = cbv_f(a980, 0x75cu);
    k.c760 = float4(cbv_f(a980, 0x760u), cbv_f(a980, 0x764u), cbv_f(a980, 0x768u), cbv_f(a980, 0x76cu));
    float g1 = c750.y, g2 = c750.z;                               // v44, v45 (s1, s2 of 0x750)
    P float h51 = lmul(0.5f, k.g750);                             // 0xd80
    P float h52 = lmul(0.5f, g2);                                 // 0xd84
    P float q49 = mad(g1, g1, 1.0f);                              // 0xd88
    P float q50 = mad(g2, g2, 1.0f);                              // 0xd90
    P float q54 = lmul(0.25f, g1);                                // 0xd98
    P float q53 = mad(h51, h51, 1.0f);                            // 0xda0
    P float q48 = mad(k.g750, k.g750, 1.0f);                      // 0xda8
    q49 = mad(-cs, g1, q49);                                      // 0xdb0
    q50 = mad(-cs, g2, q50);                                      // 0xdb8
    q53 = mad(-cs, h51, q53);                                     // 0xe04
    P float o51 = mad(-h51, h51, 1.0f);                           // 0xe0c
    q49 = log2(q49);                                              // 0xe14
    q48 = mad(-cs, k.g750, q48);                                  // 0xe18
    q53 = log2(q53);                                              // 0xe38
    q49 = lmul(1.5f, q49);                                        // 0xe50
    P float ux = mad(asfloat(0x3dcbb7e4u), s37, -bc0.x);          // 0xe5c
    P float uy = mad(asfloat(0x3dcbb7e4u), s37, -bc0.y);          // 0xe68
    q50 = log2(q50);                                              // 0xe74
    q53 = lmul(1.5f, q53);                                        // 0xe78
    ux = lmul(asfloat(0x3c5a740eu), ux);                          // 0xe80
    uy = lmul(asfloat(0x3c5a740eu), uy);                          // 0xe88
    q49 = exp2(q49);                                              // 0xe90
    Texture2D<float4> t4a0 = ResourceDescriptorHeap[sA_4a0];
    float swy = t4a0.SampleLevel(samp_e, float2(ux, uy), 0.0f).y; // 0xe94
    q53 = exp2(q53);                                              // 0xea0
    P float h35 = lmul(0.5f, g1);                                 // 0xea4
    P float o44 = mad(-g1, g1, 1.0f);                             // 0xea8
    q50 = lmul(1.5f, q50);                                        // 0xeb0
    cy = lmul(k.c760.y, cy);                                      // 0xeb8 v47
    q49 = rcp_c(q49);                                             // 0xebc
    cx = lmul(k.c760.y, cx);                                      // 0xec0 v36
    q53 = rcp_c(q53);                                             // 0xec4
    P float p44 = lmul(o44, q49);                                 // 0xec8
    q50 = exp2(q50);                                              // 0xecc
    P float p51 = lmul(o51, q53);                                 // 0xed0
    P float q53b = mad(h35, h35, 1.0f);                           // 0xed4
    p44 = lmul(asfloat(0x3da2f983u), p44);                        // 0xedc
    q48 = log2(q48);                                              // 0xee4
    q53b = mad(-cs, h35, q53b);                                   // 0xee8
    P float o35 = mad(-h35, h35, 1.0f);                           // 0xef0
    q50 = rcp_c(q50);                                             // 0xef8
    q53b = log2(q53b);                                            // 0xefc
    q48 = lmul(1.5f, q48);                                        // 0xf00
    q48 = exp2(q48);                                              // 0xf08
    q53b = lmul(1.5f, q53b);                                      // 0xf0c
    q53b = exp2(q53b);                                            // 0xf14
    q48 = rcp_c(q48);                                             // 0xf18
    q53b = rcp_c(q53b);                                           // 0xf1c
    P float p35 = lmul(o35, q53b);                                // 0xf20
    P float q53c = mad(h52, h52, 1.0f);                           // 0xf24
    p44 = mad(asfloat(0x3d22f983u), p35, p44);                    // 0xf2c
    q53c = mad(-cs, h52, q53c);                                   // 0xf34
    P float o52 = mad(-h52, h52, 1.0f);                           // 0xf3c
    P float q35 = lmul(0.25f, g2);                                // 0xf44
    P float o45 = mad(-g2, g2, 1.0f);                             // 0xf4c
    q53c = log2(q53c);                                            // 0xf54
    P float p45 = lmul(o45, q50);                                 // 0xf58
    p45 = lmul(asfloat(0x3da2f983u), p45);                        // 0xf5c
    q53c = lmul(1.5f, q53c);                                      // 0xf64
    q53c = exp2(q53c);                                            // 0xf6c
    q53c = rcp_c(q53c);                                           // 0xf70
    P float p52 = lmul(o52, q53c);                                // 0xf74
    P float q53d = lmul(0.25f, k.g750);                           // 0xf78
    p45 = mad(asfloat(0x3d22f983u), p52, p45);                    // 0xf80
    P float q49b = mad(q53d, q53d, 1.0f);                         // 0xf88
    P float o50 = mad(-q53d, q53d, 1.0f);                         // 0xf90
    P float sg = lmul(raw_kf(b0, 0x130u), sunk);                   // 0xf98 (s69)
    q49b = mad(-cs, q53d, q49b);                                  // 0xf9c
    sg = lmul(a220_54, sg);                                       // 0xfa4
    q49b = log2(q49b);                                            // 0xfa8
    P float sungy = lmul(sg, sunc.y);                             // 0xfb0
    P float o54 = mad(-q54, q54, 1.0f);                           // 0xfb4
    sungy = lmul(s56f, sungy);                                    // 0xfbc
    q49b = lmul(1.5f, q49b);                                      // 0xfc0
    k.sun_g = sungy;                                              // 0xfc8 s75
    k.s83 = 0.5f - s38;                                           // 0xfcc, 0xfd8
    q49b = exp2(q49b);                                            // 0xfd4
    q49b = rcp_c(q49b);                                           // 0xfdc
    P float p49 = lmul(o50, q49b);                                // 0xfe0
    P float sr = lmul(raw_kf(b0, 0x12cu), sunk);                   // 0xfe4 (s68)
    P float sbb = lmul(raw_kf(b0, 0x134u), sunk);                  // 0xfe8 (s70)
    sr = lmul(a220_54, sr);                                       // 0xfec
    sbb = lmul(a220_54, sbb);                                     // 0xff0
    P float sunr = lmul(sr, sunc.x);                              // 0xff4
    P float sunb = lmul(sbb, sunc.z);                             // 0xff8
    P float q30 = mad(q54, q54, 1.0f);                            // 0xffc
    P float q50b = mad(q35, q35, 1.0f);                           // 0x1004
    sunr = lmul(s56f, sunr);                                      // 0x100c
    sunb = lmul(s56f, sunb);                                      // 0x1010
    q30 = mad(-cs, q54, q30);                                     // 0x1014
    q50b = mad(-cs, q35, q50b);                                   // 0x101c
    P float o35b = mad(-q35, q35, 1.0f);                          // 0x1024
    k.sun_r = sunr;                                               // 0x102c s74
    k.sun_b = sunb;                                               // 0x1030 s82
    q30 = log2(q30);                                              // 0x1034
    q50b = log2(q50b);                                            // 0x103c
    P float o40 = mad(-k.g750, k.g750, 1.0f);                     // 0x1040
    q30 = lmul(1.5f, q30);                                        // 0x104c
    P float p24 = lmul(o40, q48);                                 // 0x1054
    int casc = int(s13a);                                         // 0x1058, 0x1068
    P float p48 = lmul(asfloat(0x3da2f983u), p24);                // 0x106c
    q30 = exp2(q30);                                              // 0x105c
    q50b = lmul(1.5f, q50b);                                      // 0x1060
    q50b = exp2(q50b);                                            // 0x1078
    p48 = mad(asfloat(0x3d22f983u), p51, p48);                    // 0x107c
    q30 = rcp_c(q30);                                             // 0x1084
    p48 = mad(asfloat(0x3ca2f983u), p49, p48);                    // 0x1088
    q50b = rcp_c(q50b);                                           // 0x1090
    P float p29 = lmul(o54, q30);                                 // 0x1094
    p44 = mad(asfloat(0x3ca2f983u), p29, p44);                    // 0x1098
    P float p30 = lmul(o35b, q50b);                               // 0x10a0
    k.ph_db = mad(asfloat(0x3e0e9a52u), k.s72c, -p44);            // 0x10a4 v55
    p45 = mad(asfloat(0x3ca2f983u), p30, p45);                    // 0x10b0
    k.ph_dc = mad(asfloat(0x3e0e9a52u), k.s72c, -p45);            // 0x10b8 v56
    k.ph_a = p48; k.ph_b = p44; k.ph_c = p45;
    P float wv = mad(swy, 2.0f, -1.0f);                           // 0x10c8
    P float s86 = mad(swy, asfloat(0x3f19999au), asfloat(0xbe99999au));   // 0x10d0
    wv = mad(s37, 0.15915494f, wv);                               // 0x10dc
    k.s86 = s86;                                                  // 0x10e4
    uint a0 = uint(wv);                                           // 0x10e8, 0x10f0 s13
    k.s46 = fract_c(wv);                                          // 0x10ec, 0x10f4

    // 0x10f8-0x1300: the hash of the cell (uniform) for the caustics' offsets.
    const uint M = 0xc083c5u, C = 0x3c6ef35fu;
    uint h0 = C + (a0 & 0xffffffu) * M;
    uint h1 = C + ((a0 + 1u) & 0xffffffu) * M;
    uint h2 = C + (h0 & 0xffffffu) * M;
    uint h3 = C + (h1 & 0xffffffu) * M;
    h0 = h0 + (h2 & 0xffffffu) * M;
    h1 = h1 + (h3 & 0xffffffu) * M;
    uint x29 = h0 ^ (h0 >> 12u);
    h2 = h2 + (h0 & 0xffffffu) * M;
    h3 = h3 + (h1 & 0xffffffu) * M;
    uint x30 = h1 ^ (h1 >> 12u);
    uint x35 = h3 ^ (h3 >> 12u);
    uint x31 = h2 ^ (h2 >> 12u);
    x30 = mad_u24(M, x35, x30);                                   // 0x1218
    x29 = mad_u24(M, x31, x29);                                   // 0x1228
    x31 = mad_u24(M, x29, x31);                                   // 0x124c
    uint y29 = (x29 & 0xffffffu) ^ (x29 >> 12u);                  // 0x1258, 0x125c, 0x1290
    x35 = mad_u24(M, x30, x35);                                   // 0x1278
    uint y52 = (x30 & 0xffffffu) ^ (x30 >> 12u);                  // 0x1284, 0x128c, 0x12a4
    uint y31 = (x31 & 0xffffffu) ^ (x31 >> 12u);                  // 0x12a8, 0x12b0, 0x12cc
    uint y35 = (x35 & 0xffffffu) ^ (x35 >> 12u);                  // 0x12b4, 0x12b8, 0x12e0
    k.s104 = s44 != 0u ? 1.0f : 0.0f;                             // 0x1224, 0x1248
    k.s45 = 1.0f - k.s104;                                        // 0x1270, 0x129c
    P float t51 = lmul(k.s46, cy);                                // 0x12a0
    P float f50 = float(y29);                                     // 0x12c0
    k.j49 = mad(asfloat(0x33800000u), f50, -t51);                 // 0x12e4
    P float s46m = k.s46 + -1.0f;                                 // 0x12f0
    P float t53 = lmul(s46m, cx);                                 // 0x1318
    P float t47 = lmul(s46m, cy);                                 // 0x131c
    P float t36 = lmul(k.s46, cx);                                // 0x132c
    k.j53 = mad(asfloat(0x33800000u), float(y35), -t53);          // 0x1330
    k.j50 = mad(asfloat(0x33800000u), float(y52), -t47);          // 0x1340
    k.j51 = mad(asfloat(0x33800000u), float(y31), -t36);          // 0x1354
    k.amb = cbv_f(b1e0, 0x8cu);                                   // 0x123c, 0x12fc
    k.s778 = cbv_f(a980, 0x778u);                                 // 0x12c4
    k.b170 = float3(cbv_f(b1e0, 0x170u), cbv_f(b1e0, 0x174u), cbv_f(b1e0, 0x178u));   // 0x12d0
    k.s794 = cbv_f(a980, 0x794u);                                 // 0x12d8
    k.below = -s10c8 >= k.level;                                  // 0x1308
    k.fog = cbv_u(b1e0, 0xc4u) != 0u;                             // 0x1198
    k.s58 = cbv_f(b1e0, 0xc8u); k.s59 = cbv_f(b1e0, 0xccu);
    k.a20 = float4(cbv_f(b1a0, 0x20u), cbv_f(b1a0, 0x24u), cbv_f(b1a0, 0x28u), cbv_f(b1a0, 0x2cu));        // 0xdd4
    k.a230 = float4(cbv_f(b1a0, 0x230u), cbv_f(b1a0, 0x234u), cbv_f(b1a0, 0x238u), cbv_f(b1a0, 0x23cu));    // 0xdfc
    k.f3c = asuint(s36) != 0u;                                    // 0x11a8
    k.fc8 = (s15a & 2u) == 0u;                                    // 0x11b8-0x11c8
    k.f1c4 = s14a != 0u;                                          // 0x11cc
    k.f88 = asuint(s12a) != 0u;                                   // 0x11dc
    k.casc3 = casc == 3;                                          // 0x11f4
    k.f3c3 = s36 == 3.0f;                                         // 0x136c
    k.f778 = k.s778 > 0.0f;                                       // 0x1380
    // Adapted from larp-more-better (GPL-3.0-or-later), #90. Adjacent groups
    // round the same boundary, independent of which pixel wins the depth vote.
    precise float2 groupUV = float2(cbv_f(b1e0, 0x28u), cbv_f(b1e0, 0x2cu)) * 8.0f;
    precise float2 begin = saturate(float2(gid.xy) * groupUV) * c1d0 + 0.5f;
    precise float2 end = saturate(float2(gid.xy + 1u) * groupUV) * c1d0 + 0.5f;
    k.cellBegin = uint2(floor(begin));
    k.cellEnd = uint2(floor(end));
    k.wave_k = sat(lmul(k.c760.x, wk));                           // 0x138c v52
    k.ph_da = mad(asfloat(0x3e0e9a52u), k.s72c, -p48);            // 0x1398 v54
    return k;
}

// v_cubeid/cubema/cubesc/cubetc on (x, y, z) (0x2a90-0x2aa8), with the face index shifted by `sh`.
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
static float tt;              // v81: the sample's distance
static float dep;             // v64: depth below the water (-1 as bits once the lane has left the loop)
static float3 rp;             // v58, v59, v63: tt * ray
static float3 ext;            // v66, v67, v65: extinction
static float phk;             // v68
static float3 acc;            // v78, v79, v80: the lights' in-scatter
static float3 ek;             // v69, v70, v71 (0x1dac-0x1dbc): -log2(e) * extinction
static float3 amb_s, sun_s, sc_s;   // v75..v77, v72..v74, v60..v62 kept across the cluster's meetings
static float seg_s;           // v57

// One light of the cluster (0x24c8-0x3cc0).
void light_one(uint L)
{
    Raw a200 = rA_200;
    Raw a1e0 = rA_1e0;
    uint base = L << 9u;                                          // 0x24d4 s32
    uint b16 = base | 16u;                                        // 0x24d8 s82
    uint r10 = raw_u(a200, b16), r14 = raw_u(a200, b16 + 4u), r18 = raw_u(a200, b16 + 8u), r1c = raw_u(a200, b16 + 12u);
    uint r20 = raw_u(a200, b16 + 16u), r24 = raw_u(a200, b16 + 20u), r28 = raw_u(a200, b16 + 24u), r2c = raw_u(a200, b16 + 28u);
    float lpx = raw_f(a200, base), lpy = raw_f(a200, base + 4u), lpz = raw_f(a200, base + 8u);   // s28..s30
    P float qa = mad(h_hi(r20), h_hi(r20), 0.0f);                 // 0x24f4
    P float qb = mad(h_hi(r14), h_hi(r14), 0.0f);                 // 0x24fc
    P float dy = lpy - rp.y;                                      // 0x2504 v93
    P float dx = lpx - rp.x;                                      // 0x2508 v92
    P float dz = lpz - rp.z;                                      // 0x250c v91
    qa = mad(h_lo(r20), h_lo(r20), qa);
    qb = mad(h_lo(r14), h_lo(r14), qb);
    P float d2 = lmul(dy, dy);                                    // 0x2520
    qa = mad(h_lo(r24), h_lo(r24), qa);
    qb = mad(h_lo(r18), h_lo(r18), qb);
    d2 = mad(dx, dx, d2);
    float hs_lo = h_lo(r2c);                                      // 0x2548 v117
    float hs_hi = h_hi(r2c);                                      // 0x2550 v119
    qa = rsqrt(qa);
    d2 = mad(dz, dz, d2);                                         // 0x2554 v87
    qb = rsqrt(qb);
    // A = normalised (lo r20, hi r20, lo r24), B = normalised (lo r14, hi r14, lo r18).
    // A's x, y, z are first-lane reads (0x2568, 0x2588, 0x259c): made from scalars, the lane's own value.
    P float Ax = mad(qa, h_lo(r20), 0.0f);                        // s61
    P float rd = rsqrt(d2);                                       // 0x2564 v95
    P float Ay = mad(qa, h_hi(r20), 0.0f);                        // s62
    P float By = mad(qb, h_hi(r14), 0.0f);                        // v103
    P float Az = mad(qa, h_lo(r24), 0.0f);                        // s60
    P float t96 = lmul(Ax, By);
    P float Bz = mad(qb, h_lo(r18), 0.0f);                        // v111
    P float Bx = mad(qb, h_lo(r14), 0.0f);                        // v110
    P float t85 = lmul(Ay, Bz);
    P float dl = sqrt(d2);                                        // 0x25a8 v86
    P float t89 = lmul(Az, Bx);
    P float Cx = mad(Az, By, -t85);                               // 0x25b0 s88 (first lane 0x25d0)
    P float Cz = mad(Ay, Bx, -t96);                               // 0x25b8 s44 (first lane 0x25d8)
    P float Lx = lmul(rd, dx);                                    // v88
    P float Lz = lmul(rd, dz);                                    // v85
    P float Cy = mad(Ax, Bz, -t89);                               // 0x25c8 v127
    P float Ly = lmul(rd, dy);                                    // v89

    // 0x25e0-0x27cc: the light's strength.
    P float inten = 0.0f;                                         // v94
    if ((r18 & 0x20000u) == 0u) {
        P float en = 1.0f;                                        // v90
        if ((raw_ku(a1e0, 0x70cu) & 0x200000u) != 0u) {
            uint f = raw_u(a200, b16 + 8u);
            bool b22 = ((f >> 22u) & 1u) == 1u;
            bool n23 = (f & 0x800000u) == 0u;
            en = (n23 && b22) ? 0.0f : 1.0f;                      // 0x2658
        }
        uint f = raw_u(a200, b16 + 8u);
        P float e94 = lmul(K.s104, en);                           // 0x266c
        e94 = ((f >> 20u) & 1u) == 1u ? e94 : en;                 // 0x26a4
        P float e90 = lmul(K.s45, e94);                           // 0x26b0
        e90 = ((f >> 21u) & 1u) == 1u ? e90 : e94;                // 0x26b4
        if ((f & 0x1000000u) != 0u) {
            uint w3c = raw_u(a200, base + 60u);                   // 0x26d4
            P float occ = 1.0f;                                   // v94
            if (w3c > 0xffffffu) {
                uint n = w3c >> 24u;
                uint kk = 0u;
                do {                                              // 0x2700-0x2758: at most 255 planes (0x26f4)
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
            P float om = 1.0f - occ;                              // 0x276c
            occ = ((raw_u(a200, b16 + 8u) >> 27u) & 1u) == 1u ? om : occ;
            e90 = lmul(occ, e90);                                 // 0x2798
        }
        inten = mad(h_lo((raw_u(a200, b16) >> 17u) & 0x7fe0u), e90, 0.0f);   // 0x27c4
    }

    uint type = raw_u(a200, b16 + 8u) >> 30u;                     // 0x2808 s87
    if (!(inten < 0.0f || inten > 0.0f)) return;                  // 0x280c v_cmpx_lg 0, v94

    // 0x2818-0x2b80: the light's own shadow.
    uint si = (raw_u(a200, b16) >> 9u) & 0x1ffu;                  // 0x2834 s31
    P float shd = 1.0f;                                           // v90
    uint off60 = base + 0x60u;
    if (si != 0x1ffu) {
        Raw a0 = rA_0;
        Raw a180 = rA_180;
        uint sb = si * 0x88u;                                     // 0x2860
        uint w0 = raw_ku(a0, sb);                                  // 0x2868 s33
        float3 dc = float3(raw_kf(a180, 0xdcu), raw_kf(a180, 0xe0u), raw_kf(a180, 0xe4u));
        float m10 = raw_f(a0, sb + 16u), m14 = raw_f(a0, sb + 20u), m18 = raw_f(a0, sb + 24u), m1c = raw_f(a0, sb + 28u);
        float m20 = raw_f(a0, sb + 32u), m24 = raw_f(a0, sb + 36u), m28 = raw_f(a0, sb + 40u), m2c = raw_f(a0, sb + 44u);
        float m30 = raw_f(a0, sb + 48u), m34 = raw_f(a0, sb + 52u), m38 = raw_f(a0, sb + 56u), m3c = raw_f(a0, sb + 60u);
        uint hw = raw_ku(a0, sb + 4u);
        float k5c = raw_f(a0, sb + 0x5cu), k64 = raw_f(a0, sb + 0x64u);
        P float py = m38 + rp.y;                                  // 0x28c8 / 0x29d0
        P float px = m34 + rp.x;
        P float pz = m3c + rp.z;
        py = dc.y + py;
        px = dc.x + px;
        pz = dc.z + pz;
        if ((w0 & 3u) == 3u) {
            // 0x2888-0x2994: a projected map.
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
            shd = st.SampleCmpLevelZero(samp_f, float2(u, v), dref);          // 0x2988
        } else {
            // 0x2998-0x2ae4: a cube of faces in a 2D array.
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
            shd = st.SampleCmpLevelZero(samp_f, f, dref);                     // 0x2ae4
        }
        P float s = shd + -1.0f;                                  // 0x2b04
        s = lmul(asfloat(0x3b808081u), s);
        shd = mad(s, ubyte(raw_u(a200, off60), 3u), 1.0f);        // 0x2b28
    }
    P float s2 = shd + -1.0f;                                     // 0x2b38
    s2 = lmul(asfloat(0x3b808081u), s2);
    uint w60 = raw_u(a200, off60);                                // 0x2b5c s90
    shd = mad(s2, ubyte(w60, 3u), 1.0f);                          // 0x2b6c
    P float str = lmul(shd, inten);                               // 0x2b78 v98
    if (!(str < 0.0f || str > 0.0f)) return;                      // 0x2b80

    // 0x2b88-0x2c48: what every type reads.
    P float dB = lmul(dy, By);                                    // 0x2bb8 v97
    dB = mad(dx, Bx, dB);
    dB = mad(dz, Bz, dB);
    uint w30 = raw_u(a200, base + 48u), w3c = raw_u(a200, base + 60u);
    uint w4c = raw_u(a200, base + 0x4cu);
    uint w40 = raw_u(a200, base + 64u), w44 = raw_u(a200, base + 68u);
    float w50 = raw_f(a200, base + 0x50u), w54 = raw_f(a200, base + 0x54u), w58 = raw_f(a200, base + 0x58u);
    uint w50u = raw_u(a200, base + 0x50u), w5c = raw_u(a200, base + 0x5cu);
    float w38 = raw_f(a200, base + 0x38u);
    uint w70 = raw_u(a200, base + 0x70u), w74 = raw_u(a200, base + 0x74u), w78 = raw_u(a200, base + 0x78u), w7c = raw_u(a200, base + 0x7cu);
    uint gobo = w30 & 0xffffffu;                                  // 0x2be4 s90
    float h3c = h_lo(w3c);                                        // 0x2be8 v104
    P float hh = mad(h_lo(r2c), h_lo(r2c), 0.0f);                 // 0x2bf0 v90
    uint proj = w4c & 0xffffffu;                                  // 0x2bfc s31
    P float lod = float((raw_u(a200, b16) >> 18u) & 15u);         // 0x2c20, 0x2c30 v96
    P float g78x = h_lo(w78);                                     // 0x2c3c v94
    P float g78y = h_hi(w78);                                     // 0x2c40 v95
    float3 gc = 1.0f;                                             // v101..v103: the gobo's colour
    P float d2c = d2;                                             // v87 at 0x3b30 (the line sets it to its own distance)
    float3 pc = 1.0f;                                             // v106..v108: the projected colour
    P float att;                                                  // v90 at 0x3a30
    P float3 Ln;                                                  // v92, v93, v91 at 0x3a30
    if (type == 1u) {
        // 0x2c58-0x2f64: a spot.
        Raw a80 = rA_80;
        P float b107 = ubyte(w40, 3u);                            // 0x2c6c
        P float y93 = mad(By, dB, -dy);                           // 0x2c70
        P float n99 = mad(-dB, 1.0f, -h_hi(w5c));                 // 0x2c78
        P float t106 = lmul(By, Ly);                              // 0x2c80
        P float x92 = mad(Bx, dB, -dx);                           // 0x2c84
        P float k100 = lmul(asfloat(0x3b808081u), b107);          // 0x2c8c
        y93 = lmul(y93, y93);
        P float c102 = fmax_c(0.0f, n99);                         // 0x2c98
        P float z91 = mad(Bz, dB, -dz);
        P float a108 = mad(h_lo(w44), 1.0f, -h_hi(w44));          // 0x2ca4
        P float p101 = mad(k100, By, lpy);
        P float p103 = mad(k100, Bx, lpx);
        y93 = mad(x92, x92, y93);
        P float p105 = mad(k100, Bz, lpz);
        P float c92 = mad(Bx, -Lx, -t106);                        // 0x2cc8
        P float p99 = p101 - rp.y;                                // 0x2cd0
        P float f101 = mad(h_hi(w7c), d2, 0.0f);                  // 0x2cd4
        float a80w = raw_f(a80, L << 3u);                         // 0x2ce0 s12
        P float p100 = p103 - rp.x;                               // 0x2cec
        P float q103 = lmul(p99, p99);
        c102 = sat(mad(c102, h_lo(w5c), 0.0f));                   // 0x2cfc
        y93 = mad(z91, z91, y93);
        f101 = sat(mad(-f101, f101, 1.0f));                       // 0x2d08
        c92 = sat(mad(-Bz, Lz, c92));                             // 0x2d10
        p105 = p105 - rp.z;
        P float c91 = lmul(c102, c102);
        q103 = mad(p100, p100, q103);
        f101 = lmul(f101, f101);
        y93 = sqrt(y93);                                          // 0x2d28
        c102 = mad(c102, -2.0f, 3.0f);
        c91 = lmul(c91, a108);
        q103 = mad(p105, p105, q103);
        P float r104 = sat(mad(d2, h3c, w38));                    // 0x2d40
        bool front = a80w >= -dB;                                 // 0x2d50
        c91 = mad(c91, c102, h_hi(w44));                          // 0x2d58
        P float q102 = q103 + hh;                                 // 0x2d60
        c92 = sat(mad(c92, h_lo(r1c), h_hi(r1c)));                // 0x2d64
        P float m97 = mad(asfloat(0xbb808081u), b107, -dB);       // 0x2d6c
        P float on = front ? 1.0f : 0.0f;                         // 0x2d78
        c91 = sat(lmul(c91, y93));                                // 0x2d80
        P float rq = rcp_c(q102);
        P float e108 = mad(-c92, c92, 3.0f);                      // 0x2d8c
        P float e102 = mad(c92, -c92, c92);                       // 0x2d98
        P float s98 = lmul(on, str);
        e108 = mad(-c92, c92, e108);                              // 0x2da4
        s98 = lmul(f101, s98);
        P float e101 = lmul(c92, c92);
        P float a90 = lmul(hh, rq);
        s98 = lmul(s98, r104);
        e101 = lmul(e101, e101);
        P float e104 = mad(c91, -2.0f, 3.0f);
        c91 = lmul(c91, c91);
        a90 = lmul(w58, a90);
        P float s92 = lmul(s98, c92);
        e102 = mad(e101, e108, e102);                             // 0x2dd8
        P float rn = rsqrt(q103);
        c91 = mad(-c91, e104, 1.0f);                              // 0x2de0
        s92 = lmul(s92, e102);
        P float s104 = lmul(s92, c91);
        Ln.z = lmul(p105, rn);
        Ln.y = lmul(p99, rn);
        Ln.x = lmul(p100, rn);
        att = lmul(a90, s104);                                    // 0x2e08
        if (gobo != 0u) {
            // 0x2e10-0x2eb4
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
            // 0x2ed8-0x2f58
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
        // 0x2f78-0x31c8: a line.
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
        P float s = sat(lmul(qy, dd));                            // 0x2fd8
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
        c2 = mad(tz, tz, c2);                                     // 0x300c v87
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
        att = lmul(a90, s98);                                     // 0x3054
        P float k = lmul(asfloat(0x3b808081u), ubyte(w30, 3u));   // 0x3058, 0x3060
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
        gy = mad(-Az, tz, -gy);                                   // 0x3098
        if (gobo != 0u) {
            TextureCube<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
            gc = gt.SampleLevel(samp_b, float3(gx, gy, gz), 0.0f).xyz;          // 0x310c
        }
        if (proj != 0u) {
            TextureCube<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_e, float3(gx, gy, gz), mad(40.0f, h_lo(r2c), 0.0f)).xyz;   // 0x31bc
        }
    } else if (type == 0u) {
        // 0x31d0-0x3360: a point.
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
            gc = gt.SampleLevel(samp_b, float3(cl, ay, bl), 0.0f).xyz;          // 0x32a4
        }
        if (proj != 0u) {
            TextureCube<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_e, float3(cl, ay, bl), mad(40.0f, h_lo(r2c), 0.0f)).xyz;   // 0x3354
        }
        Ln = float3(Lx, Ly, Lz);                                  // 0x3a20
    } else {
        // 0x3368-0x3a18: a rectangle, for samples in front of it (dB < -0).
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
            n99 = mad(-dz, Az, n99);                              // -(A.d)
            c100 = mad(-dz, Cz, c100);                            // -(C.d)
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
        Ln = float3(Lx, Ly, Lz);                                  // 0x3a20
    }
    // 0x3a30-0x3cac: colour, the gobo's and the projection's weights, the transmittance to the light.
    Raw a240 = rA_240;
    uint w34 = raw_u(a200, base + 0x34u);                         // s21
    uint w54u = raw_u(a200, base + 0x54u);                         // s25
    uint w64 = raw_u(a200, base + 0x64u);                         // s91
    P float pxm = -1.0f + pc.x;                                   // 0x3a50
    P float pym = -1.0f + pc.y;
    P float pzm = -1.0f + pc.z;
    P float kp = lmul(asfloat(0x3b808081u), float((w54u >> 9u) & 0xffu));   // 0x3a5c, 0x3a60
    P float3 pw = float3(mad(kp, pxm, 1.0f), mad(kp, pym, 1.0f), mad(kp, pzm, 1.0f));
    uint ci = (raw_u(a200, b16) & 0x1ffu) << 4u;                  // 0x3a94, 0x3a98
    float4 c4 = float4(raw_kf(a240, ci), raw_kf(a240, ci + 4u), raw_kf(a240, ci + 8u), raw_kf(a240, ci + 12u));
    P float3 col = float3(lmul(c4.x, c4.w), lmul(c4.y, c4.w), lmul(c4.z, c4.w));   // 0x3aa8-0x3ab8
    if (gobo != 0u) {
        uint tint = w40 & 0xffffffu;                              // 0x3ad0
        if (tint != 0u) {
            P float o = 1.0f - gc.y;                              // 0x3ae0
            P float tz = sat(mad(asfloat(0x3b808081u), float((tint >> 16u) & 0xffu), o));
            P float tx = sat(mad(asfloat(0x3b808081u), float(tint & 0xffu), o));
            P float ty = sat(mad(asfloat(0x3b808081u), float((tint >> 8u) & 0xffu), o));
            gc = float3(lmul(tx, gc.x), lmul(ty, gc.x), lmul(tz, gc.x));      // 0x3b1c-0x3b28
        }
        P float gt = sat(mad(h_lo(w34), d2c, asfloat(w64)));      // 0x3b30
        P float ogx = 1.0f - gc.x;
        P float ogy = 1.0f - gc.y;
        P float ogz = 1.0f - gc.z;
        gc = float3(mad(gt, ogx, gc.x), mad(gt, ogy, gc.y), mad(gt, ogz, gc.z));
        col = float3(lmul(gc.x, col.x), lmul(gc.y, col.y), lmul(gc.z, col.z));
    }
    bool b18 = ((raw_u(a200, b16 + 8u) >> 18u) & 1u) == 1u;       // 0x3b7c-0x3b88
    bool wet = 0.0f < dep;                                        // 0x22f8 s2
    P float pl = dl;                                              // v86
    if (wet) {
        P float q = max(asfloat(0x38d1b717u), Lz);             // 0x3b90
        q = rcp_c(q);
        q = lmul(q, dep);
        q = max(asfloat(0x3dcccccdu), q);
        pl = fmin_c(q, pl);                                       // 0x3ba8
    }
    P float trx = 1.0f, try_ = 1.0f, trz = 1.0f;                  // v87, v98, v99
    if (wet || b18) {
        P float a = lmul(ek.x, pl);
        P float b = lmul(ek.y, pl);
        P float c = lmul(ek.z, pl);
        trx = exp2(a);
        try_ = exp2(b);
        trz = exp2(c);
    }
    if (wet != b18) {
        P float sg = b18 ? -1.0f : 1.0f;                          // 0x3bf0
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
            c = mad(c, asfloat(0xbf7ae148u), asfloat(0x3f7ae148u));          // 0x3c30
        }
        trx = lmul(c, trx);
        try_ = lmul(c, try_);
        trz = lmul(c, trz);
    }
    P float cv = lmul(-K.view.y, Ln.y);                           // 0x3c54
    P float tcx = lmul(trx, col.x);
    P float tcy = lmul(try_, col.y);
    P float tcz = lmul(trz, col.z);
    cv = mad(-K.view.x, Ln.x, cv);
    P float kg = float((w34 >> 25u) & 0xffu);                     // 0x3c68, 0x3c74
    P float tpx = lmul(tcx, pw.x);
    P float tpy = lmul(tcy, pw.y);
    P float tpz = lmul(tcz, pw.z);
    P float cs = mad(-Ln.z, -K.view.z, -cv);                      // 0x3c84
    P float k100 = lmul(asfloat(0x3c010204u), kg);
    P float fx = proj != 0u ? tpx : tcx;                          // 0x3c94-0x3ca4
    P float fy = proj != 0u ? tpy : tcy;
    P float fz = proj != 0u ? tpz : tcz;
    if (0.0f < att) {                                             // 0x3cb8
        P float g = mad(phk, -k100, phk);
        P float m2 = lmul(-2.0f, cs);
        P float hz = lmul(fz, att);
        P float q = mad(g, g, 1.0f);
        q = mad(m2, g, q);
        P float og = mad(-g, g, 1.0f);
        q = log2(q);
        P float hy = lmul(fy, att);
        q = lmul(1.5f, q);
        q = exp2(q);
        q = rcp_c(q);
        og = lmul(og, q);
        P float hx = lmul(fx, att);
        og = lmul(asfloat(0x3da2f983u), og);
        acc.x = mad(hx, og, acc.x);                               // 0x3d0c
        acc.y = mad(hy, og, acc.y);
        acc.z = mad(hz, og, acc.z);
    }
}

// The froxel volumes' slice of a distance (0x4178-0x41f0, 0x458c-0x4604, 0x49e8-0x4a60).
int slice_of(float t)
{
    Raw a180 = rA_180;
    float d240 = raw_kf(a180, 0x240u), d250 = raw_kf(a180, 0x250u), d254 = raw_kf(a180, 0x254u);
    P float r = rcp_c(d240);
    P float k = lmul(asfloat(0x42880000u), d250);
    P float x = sat(lmul(t, r));
    x = mad(x, d254, 1.0f);
    x = log2(x);
    x = lmul(k, x);
    return int(x);
}

// The chosen lane's stores of the averages into slices lo..min(hi + 1, 67) (0x41ec-0x4270 and the two after).
void store_slices(int lo, int hi1, float3 sumS, float3 sumT, uint count)
{
    int top = min(hi1 + 1, 67);
    if (lo > top) return;
    P float r = rcp_c(float(count));
    P float3 aS = float3(lmul(sumS.x, r), lmul(sumS.y, r), lmul(sumS.z, r));
    P float3 aT = float3(lmul(sumT.x, r), lmul(sumT.y, r), lmul(sumT.z, r));
    RWTexture3D<float4> v120 = ResourceDescriptorHeap[sB_120];
    RWTexture3D<float4> v140 = ResourceDescriptorHeap[sB_140];
    for (uint y = K.cellBegin.y; y < K.cellEnd.y; ++y) {
        for (uint x = K.cellBegin.x; x < K.cellEnd.x; ++x) {
            for (int z = lo; z <= top; ++z) {
                v120[uint3(x, y, uint(z))] = float4(aS, 0.0f);
                v140[uint3(x, y, uint(z))] = float4(aT, 0.0f);
            }
        }
    }
}

// One copy of the program (0x1e4-0x4ba4 for the first; 0x4bb0, 0x9568, 0xdef8 the others): every thread of
// the group calls it, `inc` says whether the thread is one of the copy's lanes.
void run_copy(bool inc, uint lx, uint ly)
{
    if (!meet_any(inc)) return;                                   // s_cbranch_execz before each copy

    // 0x3ac-0x45c: the group's LDS word keeps the greatest (f16 distance, y, x) of the lanes so far.
    if (inc) InterlockedMax(g_lds0, (f16_bits(K.dist) << 16u) | (ly << 8u) | lx);
    GroupMemoryBarrierWithGroupSync();
    uint best = g_lds0;                                           // written again only in the next copy, after its first meeting
    bool chosen = inc && lx == (best & 0xffu) && ly == ((best >> 8u) & 0xffu);   // 0x444, 0x45c, 0xc90

    Cbv b1c0 = cB_1c0;
    Cbv b1a0 = cB_1a0;
    Raw a180 = rA_180;
    Raw a1e0 = rA_1e0;
    float3 cam = float3(cbv_f(b1c0, 0xc0u), cbv_f(b1c0, 0xc4u), cbv_f(b1c0, 0xc8u));

    P float3 T = 1.0f;                                            // v22, v23, v29
    P float3 S = 0.0f;                                            // v24, v30, v36
    bool alive = inc;                                             // s84
    bool exited = false;                                          // v64 == -1
    P float a0x = 0.0f, e1x = 0.0f;                               // v47, v46 of the lane's last pass

    for (uint i = 0u; i < 8u; i++) {                              // s47, 0x13c8-0x42a0
        P float a0 = 0.0f, a1 = 0.0f, e0 = 0.0f, seg = 0.0f;
        if (alive) {
            P float x0 = lmul(1.25f, float(int(i)));
            P float x1 = lmul(1.25f, float(int(i + 1u)));
            x0 = exp2(x0);
            x1 = exp2(x1);
            e0 = -1.0f + x0;
            P float e1 = -1.0f + x1;
            a0 = lmul(asfloat(0x3e7851ebu), e0);                  // s1 (first lane 0x1410: the same in every lane)
            a1 = lmul(asfloat(0x3e7851ebu), e1);                  // s0 (first lane 0x1414)
            seg = fmin_c(a1, K.dist);                             // 0x1418
            seg = i == 7u ? K.dist : seg;
            seg = mad(asfloat(0xbe7851ebu), e0, seg);             // 0x1428 v57
            tt = mad(seg, K.dither, a0);                          // 0x1430 v81
            a0x = a0;
            e1x = e1;
            if (tt > K.dist) { alive = false; exited = true; }    // 0x1438
        }
        if (alive && T.x == 0.0f && T.y == 0.0f && T.z == 0.0f) { alive = false; exited = true; }   // 0x1454-0x147c
        if (!meet_any(alive)) break;                              // 0x1448, 0x1480: both to 0x42a8

        // 0x148c-0x1fd8: the medium at the sample, the sun, the ambient.
        P float3 sc = 0.0f;                                       // v60, v61, v62
        P float3 sun = 0.0f;                                      // v72, v73, v74
        P float3 amb = 0.0f;                                      // v75, v76, v77
        P float maxd = 0.0f;                                      // v82
        bool inr = false;
        uint lo = 0u, hi = 0u, c13 = 0u;
        if (alive) {
            rp = float3(lmul(tt, K.ray.x), lmul(tt, K.ray.y), lmul(tt, K.ray.z));   // 0x1494-0x149c
            P float wz = mad(tt, K.ray.z, -cam.z);                // 0x14ac v77
            P float wx = mad(tt, K.ray.x, -cam.x);                // v69
            P float wy = mad(tt, K.ray.y, -cam.y);                // v70
            P float v71 = K.level - wz;
            dep = fmax_c(0.0f, v71);                              // 0x14c8 v64
            P float fog = 1.0f;
            if (K.fog) {
                fog = lmul(K.s58, dep);
                fog = min(1.0f, fog);
                fog = mad(fog, K.s59, 1.0f);
            }
            P float ox = wx - K.b170.x;                           // 0x14e0
            P float oy = wy - K.b170.y;
            P float k65 = lmul(K.s60, fog);
            P float qx = lmul(K.b170.z, ox);                      // v68
            P float qy = lmul(K.b170.z, oy);                      // v72
            sc = float3(lmul(k65, K.sc_a.x), lmul(k65, K.sc_a.y), lmul(k65, K.sc_a.z));
            P float m66 = mad(qx, 2.0f, -1.0f);
            P float m67 = mad(qy, 2.0f, -1.0f);
            P float e74 = 1.0f - abs(m66);
            P float e75 = 1.0f - abs(m67);
            ext = float3(lmul(k65, K.ex_a.x), lmul(k65, K.ex_a.y), lmul(k65, K.ex_a.z));
            e74 = sat(fmin_c(e74, e75) * 4.0f);                   // 0x1534
            P float v73 = 0.0f, v75 = 0.0f;
            if (0.0f < e74) {
                Texture2D<float4> te0 = ResourceDescriptorHeap[sB_e0];
                float2 m = te0.SampleLevel(samp_d, float2(qx, qy), 0.0f).xy;   // 0x156c
                P float k68 = lmul(asfloat(0x404c0000u), e74);
                v73 = lmul(m.x, e74);
                v75 = lmul(k68, m.y);
            }
            P float r68 = rcp_c(v75);
            P float d72 = dep - v75;
            P float bz = K.sc_b.z - sc.z;
            P float bw = K.ex_b.z - ext.z;
            r68 = lmul(d72, r68);
            r68 = sat(lmul(1.5f, r68));
            v73 = mad(-r68, v73, v73);
            P float bx = K.sc_b.x - sc.x;
            P float bl = sat(lmul(v73, K.sc_k));                  // 0x15c8 v72
            P float by = K.sc_b.y - sc.y;
            sc.z = mad(bl, bz, sc.z);
            sc.y = mad(bl, by, sc.y);
            sc.x = mad(bl, bx, sc.x);
            P float ex_ = K.ex_b.x - ext.x;
            P float ey_ = K.ex_b.y - ext.y;
            ext.z = mad(bl, bw, ext.z);
            P float mx3 = fmax_c(fmax_c(sc.x, sc.y), sc.z);       // 0x15ec v75
            ext.x = mad(bl, ex_, ext.x);
            ext.y = mad(bl, ey_, ext.y);
            P float h = sat(lmul(K.s40, mx3));                    // 0x15fc
            h = lmul(h, h);
            P float phx = mad(h, K.ph_da, K.ph_a);                // v74
            P float phy = mad(h, K.ph_db, K.ph_b);                // v73
            P float phz = mad(h, K.ph_dc, K.ph_c);                // v72
            phk = mad(K.g750, -h, K.g750);                        // 0x1620 v68

            // 0x162c-0x1bcc: the sun's shadow.
            P float sh = 0.0f;                                    // v76
            if (K.f3c) {
                P float tx = trunc(lmul(asfloat(0x3d000000u), wx));
                P float ty = trunc(lmul(asfloat(0x3d000000u), wy));
                float4 cd0 = float4(cbv_f(b1c0, 0xd0u), cbv_f(b1c0, 0xd4u), cbv_f(b1c0, 0xd8u), cbv_f(b1c0, 0xdcu));
                uint cdc = asuint(cd0.w);
                P float lox = float(int(cdc << 16u) >> 16);       // 0x1684
                P float loy = float(int(cdc) >> 16);              // 0x1694
                P float sx = wx - cd0.x;                          // 0x168c v79
                P float sy = wy - cd0.y;                          // v78
                sx = mad(asfloat(0xc2000000u), tx, sx);
                tx = tx - lox;
                P float sz = wz - cd0.z;                          // v77
                sy = mad(asfloat(0xc2000000u), ty, sy);
                ty = ty - loy;
                sx = mad(asfloat(0x42000000u), tx, sx);
                sy = mad(asfloat(0x42000000u), ty, sy);
                float4 m210 = float4(cbv_f(b1a0, 0x210u), cbv_f(b1a0, 0x214u), cbv_f(b1a0, 0x218u), cbv_f(b1a0, 0x21cu));
                float4 m220 = float4(cbv_f(b1a0, 0x220u), cbv_f(b1a0, 0x224u), cbv_f(b1a0, 0x228u), cbv_f(b1a0, 0x22cu));
                P float cu = lmul(m210.x, sx);
                P float cv = lmul(m220.x, sx);
                P float cw = lmul(K.a230.x, sx);
                cu = mad(m210.y, sy, cu);
                cv = mad(m220.y, sy, cv);
                cw = mad(K.a230.y, sy, cw);
                cu = mad(m210.z, sz, cu);
                cv = mad(m220.z, sz, cv);
                cw = mad(K.a230.z, sz, cw);
                cu = m210.w + cu;                                 // 0x1700 v85
                cv = m220.w + cv;                                 // v86
                cw = K.a230.w + cw;                               // v76
                P float ux = mad(cu, 2.0f, -1.0f);
                P float uy = mad(cv, 2.0f, -1.0f);
                float3 cs3 = 0.0f;                                // v82..v84
                P float cf = 1.0f;                                // v80
                if (abs(ux) <= 1.0f && abs(uy) <= 1.0f) {
                    Texture2D<float4> t680 = ResourceDescriptorHeap[sA_680];
                    cs3 = t680.SampleLevel(samp_b, float2(cu, cv), 1.0f).xyz;    // 0x1780
                    cf = fmax_c(abs(ux), abs(uy));
                    cf = cf + asfloat(0xbf666666u);
                    cf = sat(lmul(10.0f, cf));
                }
                P float cl = mad(cs3.y, cw, -cs3.x);              // 0x17b8
                cl = fmax_c(0.0f, cl);
                cl = fmin_c(cs3.z, cl);
                cl = lmul(asfloat(0xbfb8aa3bu), cl);
                cl = exp2(cl);
                float a244 = raw_kf(a180, 0x244u), a248 = raw_kf(a180, 0x248u);
                cl = sat(cl + a248);                              // 0x1808
                P float d87 = a244 - cl;
                float4 m00 = float4(cbv_f(b1a0, 0x0u), cbv_f(b1a0, 0x4u), cbv_f(b1a0, 0x8u), 0.0f);
                float4 m10 = float4(cbv_f(b1a0, 0x10u), cbv_f(b1a0, 0x14u), cbv_f(b1a0, 0x18u), 0.0f);
                P float px = lmul(m00.x, sx);
                P float py = lmul(m00.y, sx);
                P float pz = lmul(m00.z, sx);
                px = mad(m10.x, sy, px);
                py = mad(m10.y, sy, py);
                pz = mad(m10.z, sy, pz);
                px = mad(K.a20.x, sz, px);
                py = mad(K.a20.y, sz, py);
                cl = mad(d87, cf, cl);                            // 0x1858
                pz = mad(K.a20.z, sz, pz);
                bool depthc = K.fc8 && K.f1c4;                    // first lane 0x1860: made from scalars
                bool fade_on = K.fc8 ? K.f88 : true;              // first lane 0x1874
                P float cx[4], cy[4], cz[4], cr[4];
                [unroll] for (uint c = 0u; c < 4u; c++) {
                    uint o = c << 4u;
                    float3 scl = float3(cbv_f(b1a0, 0x90u + o), cbv_f(b1a0, 0x94u + o), cbv_f(b1a0, 0x98u + o));
                    float3 off = float3(cbv_f(b1a0, 0xd0u + o), cbv_f(b1a0, 0xd4u + o), cbv_f(b1a0, 0xd8u + o));
                    cx[c] = mad(scl.x, px, off.x);
                    cy[c] = mad(scl.y, py, off.y);
                    cz[c] = mad(scl.z, pz, off.z);
                    cr[c] = fmax_c(abs(cx[c]), abs(cy[c]));
                    if (depthc) {
                        P float e = -0.5f + cz[c];
                        e = abs(e) + asfloat(0xbecccccdu);
                        e = fmax_c(0.0f, e);
                        e = lmul(asfloat(0x40a00001u), e);
                        cr[c] = fmax_c(e, cr[c]);
                    }
                }
                uint bits = 8u;                                   // 0x18b8
                if (K.s83 > cr[0]) bits = raw_ku(a1e0, 0x52cu) == 0x3f800000u ? 9u : 8u;
                bits = K.s83 > cr[1] ? (bits | 2u) : bits;
                bits = K.s83 > cr[2] ? (bits | 4u) : bits;
                int ci = int(firstbitlow(bits));                  // 0x1a50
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
                P float fade = 0.0f;                              // v86
                if (fade_on) {
                    bool sel = !K.fc8 ? K.casc3 : K.f3c3;         // 0x1ae8-0x1b14
                    P float m = fmin_c(fmin_c(cr[0], cr[1]), cr[2]);   // 0x1aec v_min3
                    m = min(1.0f, m);
                    P float m3 = fmin_c(m, cr[3]);
                    m = sel ? m : m3;
                    m = sat(mad(m, asfloat(0x41855556u), asfloat(0xc0e00000u)));
                    fade = lmul(m, m);
                }
                P float shv = 1.0f;                               // v77
                if (1.0f > fade) {
                    P float f01 = lmul(asfloat(0x3dcccccdu), fc);
                    P float w71 = fmax_c(0.0f, v71);
                    P float f005 = lmul(asfloat(0x3d4ccccdu), fc);
                    P float bias = w71 < f01 ? f005 : 0.0f;
                    float bw = cbv_f(b1a0, (((uint(ci) + 9u) * 16u) + 8u) & 0xfffffffcu);   // 0x1b84 idxen, offset 8
                    zz = mad(-bias, bw, zz);
                    Texture2D<float4> t80 = ResourceDescriptorHeap[sB_80];
                    shv = t80.SampleCmpLevelZero(samp_f, float2(xx, vv), zz);        // 0x1ba8
                    P float om = 1.0f - shv;
                    shv = mad(om, fade, shv);
                }
                sh = lmul(shv, cl);                               // 0x1bc8
            }

            // 0x1bd0-0x1da4: the caustics.
            P float sz4 = max(asfloat(0x38d1b717u), K.sun_dir.z);
            P float v84c = sat(lmul(K.s41, mx3));
            P float3 cau = 1.0f;                                  // v75, v78, v79
            sz4 = rcp_c(sz4);
            P float plen = lmul(dep, sz4);                        // v77
            P float fd = tt + asfloat(0xc1c80000u);
            fd = sat(lmul(asfloat(0x3d23d70au), fd));
            fd = fmax_c(fd, v84c);                                // 0x1c10 v71
            if (1.0f > fd) {
                P float ox2 = lmul(K.sun_dir.x, plen);
                P float oy2 = lmul(K.sun_dir.y, plen);
                P float kk = lmul(K.c760.z, plen);
                if (K.f778) {
                    P float q = lmul(K.s778, plen);
                    q = max(asfloat(0x38d1b717u), q);
                    q = rcp_c(q);
                    kk = q + kk;
                }
                P float km = kk + -1.0f;
                P float c83 = lmul(K.wave_k, km);
                P float c85 = mad(K.wave_k, km, 1.0f);
                if (0.0f < c85) {
                    P float lv = lmul(K.s794, tt);
                    P float l2 = mad(asfloat(0x43fa0000u), v84c, 1.0f);
                    P float cy2 = K.s86 + wy;
                    P float cx2 = K.s86 + wx;
                    int li = int(lv);
                    l2 = lmul(l2, plen);
                    cy2 = cy2 + oy2;
                    cx2 = cx2 + ox2;
                    li = li + 1;
                    l2 = mad(l2, K.c760.w, 1.0f);
                    P float u82 = mad(K.c760.y, cy2, K.j51);
                    P float u84 = mad(K.c760.y, cx2, K.j49);
                    P float flv = float(li);
                    l2 = log2(l2);
                    P float u69 = mad(K.c760.y, cx2, K.j50);
                    P float u70 = mad(K.c760.y, cy2, K.j53);
                    flv = log2(flv);
                    flv = fmax_c(flv, l2);
                    Texture2D<float4> t8e0 = ResourceDescriptorHeap[sA_8e0];
                    float3 ca = t8e0.SampleLevel(samp_e, float2(u69, u70), flv).xyz;   // 0x1d08
                    float3 cb = t8e0.SampleLevel(samp_e, float2(u84, u82), flv).xyz;   // 0x1d14
                    P float dxa = ca.x - cb.x;
                    P float dya = ca.y - cb.y;
                    P float dza = ca.z - cb.z;
                    P float w80 = sat(mad(K.wave_k, c83, 1.0f));
                    P float qx2 = mad(dxa, K.s46, cb.x);
                    P float qy2 = mad(dya, K.s46, cb.y);
                    P float qz2 = mad(dza, K.s46, cb.z);
                    P float n82 = mad(-K.s75c, qx2, 1.0f);
                    P float m75 = lmul(K.s75c, qx2);
                    P float n69 = mad(-K.s75c, qy2, 1.0f);
                    P float m78 = lmul(K.s75c, qy2);
                    P float n70 = mad(-K.s75c, qz2, 1.0f);
                    P float m79 = lmul(K.s75c, qz2);
                    m75 = mad(n82, w80, m75);
                    n82 = mad(-n82, w80, n82);
                    m78 = mad(n69, w80, m78);
                    n69 = mad(-n69, w80, n69);
                    m79 = mad(n70, w80, m79);
                    n70 = mad(-n70, w80, n70);
                    m75 = mad(n82, fd, m75);
                    m78 = mad(n69, fd, m78);
                    m79 = mad(n70, fd, m79);
                    cau = float3(m75, m78, m79);
                }
            }

            // 0x1dac-0x1e44: the sun's in-scatter.
            ek = float3(lmul(asfloat(0xbfb8aa3bu), ext.x), lmul(asfloat(0xbfb8aa3bu), ext.y), lmul(asfloat(0xbfb8aa3bu), ext.z));
            P float pr = lmul(K.sun_r, phx);
            P float pg = lmul(K.sun_g, phy);
            P float a80 = lmul(ek.x, plen);
            P float a82 = lmul(ek.y, plen);
            P float a77 = lmul(ek.z, plen);
            P float pb = lmul(K.sun_b, phz);
            P float f83 = sat(lmul(asfloat(0x3b800000u), tt));
            pr = lmul(pr, sh);
            pg = lmul(pg, sh);
            a80 = exp2(a80);
            pb = lmul(pb, sh);
            P float s76 = sat((f83 + -0.5f) * 2.0f);              // 0x1df8 clamp mul:2
            pr = lmul(pr, cau.x);
            pg = lmul(pg, cau.y);
            a82 = exp2(a82);
            P float pb2 = lmul(pb, cau.z);
            P float s78 = mad(s76, -2.0f, 3.0f);
            P float s79 = lmul(s76, s76);
            a77 = exp2(a77);
            sun = float3(lmul(pr, a80), lmul(pg, a82), lmul(pb2, a77));
            P float sm = lmul(s79, s78);                          // 0x1e38 v75

            // 0x1e48-0x1fd8: the ambient.
            P float ar = 0.0f, ag = 0.0f, ab = 0.0f;              // v76, v78, v77
            if (1.0f > sm) {
                Raw a120 = rA_120;
                P float om = 1.0f - sm;
                float a400 = raw_kf(a180, 0x400u), a404 = raw_kf(a180, 0x404u);
                float a120_0 = raw_kf(a120, 0x0u);
                P float w = mad(a404, tt, 1.0f);
                w = log2(w);
                w = lmul(a400, w);
                w = fmax_c(0.0f, w);
                Texture3D<float4> t800 = ResourceDescriptorHeap[sA_800];
                float3 s3 = t800.SampleLevel(samp_b, float3(K.u, K.v, w), 0.0f).xyz;  // 0x1eb0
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
                P float ws = lmul(asfloat(0x3f62dfcfu), sm);
                float a7cc = raw_kf(a180, 0x7ccu), a7d0 = raw_kf(a180, 0x7d0u);
                float a120_8 = raw_kf(a120, 0x8u);
                Texture2DArray<float4> t4e0 = ResourceDescriptorHeap[sA_4e0];
                float3 s3 = t4e0.SampleLevel(samp_b, float3(a7cc, a7d0, 0.0f), 0.0f).xyz;   // 0x1f84
                P float e = lmul(asfloat(0xbfb8aa3bu), dep);
                P float eb = lmul(e, ext.z);
                P float eg = lmul(e, ext.y);
                P float er = lmul(e, ext.x);
                eb = exp2(eb);
                er = exp2(er);
                eg = exp2(eg);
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

            // 0x1fdc-0x21ec: the cluster of the sample, for samples within the clusters' range.
            Buffer<float4> tc0 = ResourceDescriptorHeap[sA_c0];
            P float ib = lmul(asfloat(0x3ea2f983u), ab);
            P float ir = lmul(asfloat(0x3ea2f983u), ar);
            P float ig = lmul(asfloat(0x3ea2f983u), ag);
            amb = float3(lmul(K.amb, ir), lmul(K.amb, ig), lmul(K.amb, ib));   // 0x203c-0x2044
            maxd = h_lo(asuint(tc0.Load(1024).x));                // 0x2018, 0x2054
            acc = 0.0f;
            inr = tt <= maxd;                                     // 0x205c
            if (inr) {
                Raw b40 = rB_40;
                P float f = rcp_c(maxd);
                f = sat(lmul(tt, f));
                f = lmul(asfloat(0x44800000u), f);
                uint k = min(uint(f), 0x3ffu);
                float2 lh = tc0.Load(int(k)).xy;                  // 0x20b4: k <= 1023 (0x20ac)
                lo = asuint(lh.x);
                hi = asuint(lh.y);
                uint d518 = raw_ku(a1e0, 0x518u), d514 = raw_ku(a1e0, 0x514u), d510 = raw_ku(a1e0, 0x510u);
                float b44 = raw_kf(b40, 0x44u), b48 = raw_kf(b40, 0x48u), b34 = raw_kf(b40, 0x34u);
                uint qy = udiv_c(uint(lmul(b48, K.v)), d518);    // 0x2100-0x2138
                uint qx = udiv_c(uint(lmul(b44, K.u)), d518);    // 0x213c-0x218c
                uint y83 = d514 * qy;                             // 0x2148
                Texture2D<float4> t5a0 = ResourceDescriptorHeap[sA_5a0];
                float zf = t5a0.Load(int3(qx, qy, 0)).y;          // 0x2194
                uint x85 = (d514 * qx) * d510;                    // 0x21a0, 0x21a8
                P float zr = med3(zf, b34, maxd);
                zr = rcp_c(zr);
                zr = sat(lmul(tt, zr));
                zr = lmul(float(d514), zr);
                uint zi = min(uint(zr), d514 - 1u);               // 0x21d8
                uint cidx = y83 + zi + x85;                       // 0x21dc
                c13 = cidx * 13u;                                 // 0x21e4, 0x21ec
            }
            amb_s = amb;
            sun_s = sun;
            sc_s = sc;
            seg_s = seg;
        }

        // 0x21f4-0x2294: the least first light and the greatest last light of the samples in range.
        uint2 mm = meet_minmax(inr, lo, hi);
        uint mn = mm.x, mx = mm.y;
        uint minw = mn >> 5u, maxw = mx >> 5u;                    // 0x22a0, 0x22a8
        uint w0 = 0u;
        bool lw = false;
        if (inr) {
            Buffer<float4> t2c0 = ResourceDescriptorHeap[sA_2c0];
            w0 = asuint(t2c0.Load(int(min(c13, MAX_ELEMENT))).x);     // 0x22c4
            lw = minw <= maxw && w0 != 0u;                        // 0x22b4-0x22dc
        }
        // The console's words and bits are the wave's: per word the OR of the lanes' words (0x2408-0x2450),
        // and each lane takes the bits of it that are in its own word, lowest first. A lane's own bits of the
        // mask, lowest first, are the same lights in the same order; so each lane walks its own.
        if (lw) {                                                 // 0x22e0
            uint s71 = (1u - mn) + mx;                            // 0x2300, 0x2314
            uint w = minw;
            for (;;) {                                            // the words, 0x23c0-0x3d2c
                uint my = 0u;
                if ((w0 & (1u << (w & 31u))) != 0u) {
                    Buffer<float4> t2c0 = ResourceDescriptorHeap[sA_2c0];
                    my = asuint(t2c0.Load(int(min(w + c13 + 1u, MAX_ELEMENT))).x);   // 0x23f8
                }
                uint s95 = w << 5u;
                int lo5 = clamp(int(mn - s95), 0, 31);            // 0x2464 v_med3_i32
                int n = min(int(s71), 32 - lo5);
                uint mask = n != 32 ? (((1u << (uint(n) & 31u)) - 1u) << (uint(lo5) & 31u)) : 0xffffffffu;   // 0x2474-0x2480
                uint bits = mask & my;
                while (bits != 0u) {                              // the bits, 0x24a0-0x3d24
                    uint b = firstbitlow(bits);
                    light_one(b + s95);
                    bits ^= 1u << b;
                }
                if (w == maxw) break;                             // 0x3d28
                w++;
            }
        }

        // 0x3dfc-0x3ea4: the step.
        P float3 Sn = 0.0f, Tn = 0.0f;
        if (alive) {
            P float k57 = lmul(asfloat(0xbfb8aa3bu), seg_s);
            P float lx_ = amb_s.x + sun_s.x;
            P float ly_ = amb_s.y + sun_s.y;
            P float lz_ = amb_s.z + sun_s.z;
            P float x64 = lmul(k57, ext.x);
            P float x68 = lmul(k57, ext.y);
            P float x57 = lmul(k57, ext.z);
            lx_ = lx_ + acc.x;
            ly_ = ly_ + acc.y;
            x64 = exp2(x64);
            P float m65 = max(asfloat(0x358637bdu), ext.z);
            P float m66 = max(asfloat(0x358637bdu), ext.x);
            P float m67 = max(asfloat(0x358637bdu), ext.y);
            lz_ = lz_ + acc.z;
            x68 = exp2(x68);
            lx_ = lmul(sc_s.x, lx_);
            ly_ = lmul(sc_s.y, ly_);
            lz_ = lmul(sc_s.z, lz_);
            x57 = exp2(x57);
            P float o61 = 1.0f - x64;
            P float o62 = 1.0f - x68;
            P float r63 = rcp_c(m66);
            lx_ = lmul(lx_, o61);
            Tn.x = lmul(x64, T.x);
            ly_ = lmul(ly_, o62);
            P float r66 = rcp_c(m67);
            P float o67 = 1.0f - x57;
            Tn.y = lmul(x68, T.y);
            P float r65 = rcp_c(m65);
            lz_ = lmul(lz_, o67);
            lx_ = lmul(lx_, r63);
            Tn.z = lmul(x57, T.z);
            ly_ = lmul(ly_, r66);
            Sn.x = mad(lx_, T.x, S.x);
            lz_ = lmul(lz_, r65);
            Sn.y = mad(ly_, T.y, S.y);
            Sn.z = mad(lz_, T.z, S.z);
        }

        // 0x3eac-0x415c: the sums over the samples that took the step; 0x4160-0x4270: the chosen lane's slices.
        Sums m = meet_sums(alive, Sn, Tn);
        if (alive && chosen) store_slices(slice_of(a0), slice_of(a1), m.S, m.T, m.n);
        if (alive) { S = Sn; T = Tn; }
    }

    // 0x42ac-0x4698: the samples that left the march: their sums, and the chosen lane's slices from its last pass.
    if (meet_any(exited)) {
        Sums m = meet_sums(exited, S, T);
        if (exited && chosen) store_slices(slice_of(a0x), slice_of(lmul(asfloat(0x3e7851ebu), e1x)), m.S, m.T, m.n);
    }

    // 0x46bc-0x4af4: what lies past the march, over all the copy's lanes, and the chosen lane's slices.
    Raw a120 = rA_120;
    float a120_0 = raw_kf(a120, 0x0u), a120_4 = raw_kf(a120, 0x4u);
    if (inc) {
        Texture2D<float4> tc0 = ResourceDescriptorHeap[sB_c0];
        float3 far = tc0.SampleLevel(samp_c, float2(K.u, K.v), 0.0f).xyz;     // 0x46e0
        S.x = mad(a120_0, far.x, S.x);
        S.y = mad(a120_0, far.y, S.y);
        S.z = mad(a120_0, far.z, S.z);
    }
    {
        Sums m = meet_sums(inc, S, T);
        if (chosen) {
            P float far = asfloat(0x437a0000u) + K.dist;          // 0x49f0
            store_slices(slice_of(K.dist), slice_of(far), m.S, m.T, m.n);
        }
    }

    // 0x4afc-0x4b6c: the outputs.
    if (inc) {
        RWTexture2D<float4> o180 = ResourceDescriptorHeap[sB_180];
        RWTexture2D<float4> o160 = ResourceDescriptorHeap[sB_160];
        P float dd = -0.5f + K.dither;
        P float m3 = fmax_c(fmax_c(K.dg, K.d0), K.d1);            // 0x4b10 v_max3
        P float ix = lmul(a120_4, S.x);
        P float iy = lmul(a120_4, S.y);
        P float iz = lmul(a120_4, S.z);
        P float tx = mad(asfloat(0x3a800000u), dd, T.x);
        P float ty = mad(asfloat(0x3a800000u), dd, T.y);
        P float tz = mad(asfloat(0x3a800000u), dd, T.z);
        bool none = 0.0f == m3;
        o180[uint2(K.px, K.py)] = float4(ix, iy, iz, 0.0f);      // 0x4b64
        o160[uint2(K.px, K.py)] = float4(none ? 0.0f : tx, none ? 0.0f : ty, none ? 0.0f : tz, 1.0f);   // 0x4b6c
    }
}

[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID, uint idx : SV_GroupIndex)
{
    uint lx = idx & 7u, ly = (idx >> 3u) & 7u;                    // console thread (v0, v1)
    views_init();
    if (idx == 0u) { g_lds0 = 0u; g_count = 0u; }                // 0x60-0x68: thread (0, 0)
    GroupMemoryBarrierWithGroupSync();
    // Each host wave's own dword of the meetings: its number in the order the waves take one.
    uint first = 0u;
    if (WaveIsFirstLane()) InterlockedAdd(g_count, 1u, first);
    wave_id = WaveReadLaneFirst(first);
    meet_set = 0u;
    wave_n = (64u + WaveGetLaneCount() - 1u) / WaveGetLaneCount();

    // 0x2c-0x1e0: the near-plane mask's bits at the pixel and its neighbours pick the copy.
    Raw b40 = rB_40;
    Raw a1e0 = rA_1e0;
    Cbv b1e0 = cB_1e0;
    uint px = (gid.x << 3u) + lx, py = (gid.y << 3u) + ly;
    P float fy = float(py) + 0.5f;
    P float fx = float(px) + 0.5f;
    fy = cbv_f(b1e0, 0x2cu) * fy;                                 // 0xb0
    fx = cbv_f(b1e0, 0x28u) * fx;                                 // 0xb4
    P float qy = raw_kf(b40, 0x48u) * fy;                          // 0xc0
    P float qx = raw_kf(b40, 0x44u) * fx;                          // 0xc4
    uint my = uint(int(qy));
    uint mx = uint(int(qx));
    uint wmax = raw_ku(a1e0, 0x384u) - 1u, hmax = raw_ku(a1e0, 0x388u) - 1u;
    Texture2D<float4> mask = ResourceDescriptorHeap[sA_720];
    uint x0 = min(mx, wmax), y0 = min(my >> 4u, hmax);
    uint x1 = min(mx + 1u, wmax), y1 = min((my + 1u) >> 4u, hmax);
    uint bit0 = 1u << (my & 15u), bit1 = 1u << ((my + 1u) & 15u);
    uint path = 0u;
    if ((asuint(mask.Load(int3(x0, y0, 0)).x) & bit0) != 0u) path = 4u;              // 0xe8
    else if ((asuint(mask.Load(int3(x1, y0, 0)).x) & bit0) != 0u) path = 3u;         // 0x110
    else if ((asuint(mask.Load(int3(x1, y1, 0)).x) & bit1) != 0u) path = 2u;         // 0x158
    else if ((asuint(mask.Load(int3(x0, y1, 0)).x) & bit1) != 0u) path = 1u;         // 0x19c
    else {
        RWTexture2D<float4> o160 = ResourceDescriptorHeap[sB_160];
        o160[uint2(px, py)] = 0.0f;                               // 0x1d4
    }

    K = setup(lx, ly, gid);
    // The four copies are the same code (the listing's instructions, register names aside), run in this order.
    [loop] for (uint c = 1u; c <= 4u; c++) run_copy(path == c, lx, ly);
}
