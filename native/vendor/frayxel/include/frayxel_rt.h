#pragma once
#include "frayxel.h"

// Windows x64. Preserve the original D3D11 V1 struct tags and layout.
#define FXRT_ABI_V1 0x00010000u
enum {
    FXRT_OK = 0, FXRT_WARMUP = 1, FXRT_HISTORY_ONLY = 2, FXRT_NOT_READY = 3,
    FXRT_INVALID = -1, FXRT_UNSUPPORTED = -2, FXRT_DEVICE_LOST = -3,
    FXRT_FAILED = -4, FXRT_ABI_MISMATCH = -5
};
enum { FXRT_FLOW = 0, FXRT_MODEL_2X = 1 };
enum { FXRT_STANDARD = 0, FXRT_PERFORMANCE = 1 };
enum { FXRT_RESET_BEFORE = 1u };
enum { FXRT_CAP_FLOW = 1u, FXRT_CAP_MODEL_2X = 2u, FXRT_CAP_SELECT = 4u, FXRT_CAP_TIMING = 8u };
// WIDE_MOTION explicitly requests the long-range search even in performance
// mode. Standard full-resolution flow selects it automatically at six levels.
enum { FXRT_HALF_FLOW = 1u, FXRT_WIDE_MOTION = 2u, FXRT_PIXEL_ART = 4u, FXRT_TIMING = 8u };

typedef struct FxRtConfig11 {
    uint32_t structSize, algorithm, shaderVariant, weightCount;
    const float* weights; // copied at create, 121 for MODEL_2X, otherwise NULL
    uint32_t options, lumaMode; // FXRT_* option bits and FX_LUMA_* from frayxel.h
} FxRtConfig11;

typedef struct FxRtCaps11 {
    uint32_t structSize, flags, maxFlowMultiplier, maxModelMultiplier;
} FxRtCaps11;

typedef struct FxRtResult11 {
    uint32_t structSize, validMask; // submitted slots, not a completion fence
    uint64_t previousId, currentId;
} FxRtResult11;

typedef struct FxRtTiming11 {
    uint32_t structSize, validMask;
    uint64_t previousId, currentId;
    double flowMs, fusionMs;
} FxRtTiming11;

typedef FxRtConfig11 FxRtConfig;
typedef FxRtCaps11 FxRtCaps;
typedef FxRtResult11 FxRtResult;
typedef FxRtTiming11 FxRtTiming;
enum { FXRT_SLOT_COUNT = 3 };
