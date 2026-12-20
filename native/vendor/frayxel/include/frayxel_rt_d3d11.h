#pragma once
#include <stdint.h>
#include <d3d11.h>
#include "frayxel_rt.h"

#ifdef __cplusplus
extern "C" {
#endif

// Windows x64. Zero-initialize every structure and set structSize to sizeof it.
// One stream per source. Serialize calls on the immediate-context owner thread.
typedef struct FxRtStream11 FxRtStream11;

typedef struct FxRtInput11 {
    uint32_t structSize, flags, multiplier, outputMask;
    uint64_t frameId, timestampNs; // timestamp 0 disables continuity check
    ID3D11ShaderResourceView* current;
    // Bit i selects (i+1)/multiplier. Unused slots MUST be NULL.
    // Zero mask still snapshots current for the next pair.
    ID3D11UnorderedAccessView* outputs[3];
} FxRtInput11;

typedef struct FxRtApi11 {
    uint32_t structSize, abiVersion;
    int32_t (*getCaps)(ID3D11Device*, FxRtCaps11*);
    int32_t (*create)(ID3D11Device*, const FxRtConfig11*, FxRtStream11**);
    int32_t (*queryFormat)(FxRtStream11*, uint32_t format, uint32_t* flags);
    int32_t (*submit)(FxRtStream11*, const FxRtInput11*, FxRtResult11*);
    void (*reset)(FxRtStream11*);
    void (*destroy)(FxRtStream11*);
    const char* (*lastError)(void);
    // Optional GPU measurements, oldest first. Never waits or flushes.
    int32_t (*pollTiming)(FxRtStream11*, FxRtTiming11*);
} FxRtApi11;

typedef int32_t (*FxRtGetApi11Fn)(uint32_t requestedAbi, FxRtApi11* api);
FX_API int32_t fxGetRealtimeApiD3D11(uint32_t requestedAbi, FxRtApi11* api);

#ifdef __cplusplus
}
#endif
