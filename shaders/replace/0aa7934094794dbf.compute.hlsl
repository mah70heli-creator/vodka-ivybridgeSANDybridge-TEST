// Adapted from iws322112, LarpCity #183 via lucasreis1, vodka-rdna #51.
// CS_FormulaOperation evaluates the binary16 expressions in an animation graph.
// Under VKD3D-Proton's descriptor heap path, RADV can read stale values from the
// typed UAV between rounds. Keep the first 4096 workspace words in group
// memory so each round sees the values written by the preceding round.
#include "view_heap_layout.hlsli"

cbuffer UserData : register(b0) { uint4 user[2]; }
ByteAddressBuffer tables : register(t252, space1);

uint descriptor(uint entry) {
    return min(tables.Load((user[1].x >> 5) * 4 + entry * 4), NULL_SLOT);
}

float roundHalf(float x) { return f16tof32(f32tof16(x)); }

float evaluate(uint opcode, float x, float y) {
    switch (opcode) {
    case 3: return x + y;
    case 4: return x - y;
    case 5: return x * y;
    case 6: return x * roundHalf(1.0 / y);
    case 7: return abs(x);
    case 8: return -x;
    case 9: return min(x, y);
    case 10: return max(x, y);
    case 14: return sqrt(x);
    }

    // The guest reduces the angle to one cycle using half operations.
    float invTau = roundHalf(0.15915494);
    float cycle = roundHalf(mad(x, invTau, -trunc(roundHalf(x * invTau))));
    float radians = 6.28318530718 * cycle;
    if (opcode == 11) return sin(radians);
    if (opcode == 12) return cos(radians);
    return roundHalf(sin(radians)) * roundHalf(1.0 / roundHalf(cos(radians)));
}

static const uint GroupSize = 1024;
static const uint SharedWords = 4 * GroupSize;
static const uint ValidWord = 1u << 16;
groupshared uint sharedWork[SharedWords];

uint readWork(globallycoherent RWBuffer<uint> workspace, uint base, uint index) {
    if (index < SharedWords) {
        uint cached = sharedWork[index];
        if ((cached & ValidWord) != 0) return cached & 0xffffu;
    }
    // Values outside the cache or untouched by this group keep their guest backing.
    return workspace[base + index];
}

[numthreads(GroupSize, 1, 1)]
void main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex) {
    // Match the translated dispatch index when the host splits a dispatch.
    uint groupBase = (group.x + user[1].y) * GroupSize;
    uint id = groupBase + thread;
    // The constant view can be stored in the shared constant-buffer heap.
    uint cbWord = tables.Load((user[1].x >> 5) * 4 + 7 * 4);
    bool inHeap = (cbWord >> 31) != 0;
    ByteAddressBuffer cb = ResourceDescriptorHeap[inHeap ? HEAP_VIEW_SLOT : min(cbWord, NULL_SLOT)];
    uint base = inHeap ? cbWord << 4 : 0;
    uint4 offsets = cb.Load4(base);
    uint4 entry = cb.Load4(base + 16);

    RWBuffer<uint4> packedWorkspace = ResourceDescriptorHeap[descriptor(0)];
    RWBuffer<uint4> headers = ResourceDescriptorHeap[descriptor(1)];
    RWBuffer<uint4> constants4 = ResourceDescriptorHeap[descriptor(2)];
    globallycoherent RWBuffer<uint> workspace = ResourceDescriptorHeap[descriptor(3)];
    RWBuffer<uint4> controls4 = ResourceDescriptorHeap[descriptor(4)];
    RWBuffer<uint> output = ResourceDescriptorHeap[descriptor(5)];
    RWBuffer<uint> program = ResourceDescriptorHeap[descriptor(6)];

    uint4 header = headers[entry.x * 2];
    uint controls = (header.x + 3) / 4;
    uint constants = (header.y + 3) / 4;
    uint initialGroups = controls + constants;
    // Each group initializes its private cache from the inputs. The backing
    // stores use the original dispatch index and packed view.
    for (uint i = thread; i < max(SharedWords / 4, initialGroups); i += GroupSize) {
        uint4 value = 0;
        if (i < initialGroups) {
            if (i < controls) value = controls4[offsets.z * 2 + i];
            else value = constants4[offsets.w * 2 + i - controls];
            if (i >= groupBase) packedWorkspace[entry.y * 2 + i] = value;
            value |= ValidWord;
        }
        if (i < SharedWords / 4) {
            uint word = i * 4;
            sharedWork[word + 0] = value.x;
            sharedWork[word + 1] = value.y;
            sharedWork[word + 2] = value.z;
            sharedWork[word + 3] = value.w;
        }
    }

    uint width = header.z;
    if (header.w == 0 || width == 0) return;
    uint lane = id % width;
    uint table = entry.x * 8;
    uint start = program[table + 8 + id / width];
    uint streamRounds = program[table + start];
    uint pc = start + 1;
    uint workBase = entry.y * 8;
    for (uint round = 0; round < header.w; ++round) {
        AllMemoryBarrierWithGroupSync();
        if (round >= streamRounds) continue;
        uint operations = program[table + pc++];
        for (uint i = 0; i < operations; ++i) {
            pc = (pc + 7) & ~7u;
            // Each expression begins with an 8-bit opcode, a 16-bit
            // destination and a 16-bit length, followed by operand indices.
            uint a = program[table + pc];
            uint b = program[table + pc + 1];
            uint c = program[table + pc + 2];
            uint opcode = a & 255;
            uint dest = (a >> 8) | ((b & 255) << 8);
            uint count = (b >> 8) | ((c & 255) << 8);
            uint arity = (opcode >= 2 && opcode <= 6) || opcode == 9 || opcode == 10 ? 2 :
                         opcode >= 7 && opcode <= 14 ? 1 : 0;
            if (lane < count && arity != 0) {
                uint cursor = table + pc + 2 + arity * lane;
                uint low = program[cursor];
                uint high = program[cursor + 1];
                uint first = (low >> 8) | ((high & 255) << 8);
                uint second = 0;
                if (arity == 2) second = (high >> 8) | ((program[cursor + 2] & 255) << 8);
                if (opcode == 2) {
                    output[offsets.x * 8 + first] = readWork(workspace, workBase, second);
                } else {
                    float x = f16tof32(readWork(workspace, workBase, first));
                    float y = 0;
                    if (arity == 2) y = f16tof32(readWork(workspace, workBase, second));
                    uint index = dest + 4 * lane;
                    uint value = f32tof16(evaluate(opcode, x, y));
                    workspace[workBase + index] = value;
                    if (index < SharedWords) sharedWork[index] = value | ValidWord;
                }
            }
            pc = (pc | 3u) + arity * count;
        }
    }
}
