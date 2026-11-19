#pragma once
#include "distildrba_cuda.h"
#include <array>
#include <algorithm>

// Own no GPU memory: rotate only indices into the four fixed allocations.
struct FrameCache {
    std::array<int, 4> order{0, 1, 2, 3};
    std::array<distildrba_cuda_frame, 4> previous{};
    uint64_t sequence = UINT64_MAX;
    bool valid = false;

    static bool same(const distildrba_cuda_frame &a, const distildrba_cuda_frame &b)
    {
        return a.y == b.y && a.uv == b.uv && a.y_pitch == b.y_pitch &&
            a.uv_pitch == b.uv_pitch && a.width == b.width && a.height == b.height &&
            a.full_range == b.full_range && a.matrix == b.matrix && a.bit_depth == b.bit_depth;
    }

    // MPV skips a sequence number on reset, including seeks with recycled surfaces.
    int advance(const distildrba_cuda_request &request)
    {
        bool reuse = valid && sequence != UINT64_MAX && request.sequence == sequence + 1;
        for (int i = 0; i < 3 && reuse; ++i)
            reuse = same(previous[i + 1], request.frames[i]);
        if (reuse)
            std::rotate(order.begin(), order.begin() + 1, order.end());
        std::copy_n(request.frames, 4, previous.begin());
        sequence = request.sequence;
        valid = true;
        return reuse ? 3 : 0;
    }
};
