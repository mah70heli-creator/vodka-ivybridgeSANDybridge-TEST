// 6f225b641c5b0708, CS_TransmissionVolumetrics_Tiled_LocalLights.
// Same march, light masks and slice writes as the full grid, with one group per
// local entry from 1aa247ed3653b616. Keep all 64 lanes at the group meetings
// even if only one 32-lane half has work.
#define TV_TILED_LOCAL_LIGHTS
#include "water_transmission.hlsli"
