__device__ float clamp_rgb(float value)
{
    return fminf(1.0f, fmaxf(0.0f, value));
}

// Lanczos-2 window from FFmpeg libavfilter/vf_scale_cuda.cu (LGPL-2.1+).
// Widen support for reduction to suppress aliasing; normalize at image edges.
__device__ float lanczos2(float x)
{
    x = fabsf(x);
    if (x < 0.00001f) return 1.0f;
    if (x >= 2.0f) return 0.0f;
    float p = 3.141592654f * x;
    return __sinf(p) * __sinf(p * 0.5f) / (p * p * 0.5f);
}

__device__ float scaled_sample(const distildrba_cuda_frame &frame, int plane,
                               int column, int row, int target_width, int target_height)
{
    bool uv = plane != 0;
    int sw = frame.width / (uv ? 2 : 1), sh = frame.height / (uv ? 2 : 1);
    int dw = target_width / (uv ? 2 : 1), dh = target_height / (uv ? 2 : 1);
    float sx = (float)sw / dw, sy = (float)sh / dh;
    float x = (column + 0.5f) * sx - 0.5f, y = (row + 0.5f) * sy - 0.5f;
    int left = (int)ceilf(x - 2.0f * sx), top = (int)ceilf(y - 2.0f * sy);
    int nx = (int)ceilf(4.0f * sx), ny = (int)ceilf(4.0f * sy);
    float weights[64], xsum = 0.0f;
    for (int a = 0; a < nx; ++a) {
        weights[a] = lanczos2((left + a - x) / sx);
        xsum += weights[a];
    }
    auto data = reinterpret_cast<const unsigned char *>(uv ? frame.uv : frame.y);
    int pitch = uv ? frame.uv_pitch : frame.y_pitch;
    float sum = 0.0f, ysum = 0.0f;
    for (int b = 0; b < ny; ++b) {
        float wy = lanczos2((top + b - y) / sy), line = 0.0f;
        int iy = min(sh - 1, max(0, top + b));
        auto bytes = data + iy * pitch;
        for (int a = 0; a < nx; ++a) {
            int ix = min(sw - 1, max(0, left + a));
            int offset = uv ? ix * 2 + plane - 1 : ix;
            float sample = frame.bit_depth == 10 ?
                (reinterpret_cast<const unsigned short *>(bytes)[offset] >> 6) : bytes[offset];
            line += sample * weights[a];
        }
        sum += line * wy;
        ysum += wy;
    }
    return sum / (xsum * ysum);
}

extern "C" __global__ void pack_nv12(distildrba_cuda_frame frame, float *rgb, int width, int height, int target_width, int target_height)
{
    int column = blockIdx.x * blockDim.x + threadIdx.x;
    int row = blockIdx.y * blockDim.y + threadIdx.y;
    if (column >= width || row >= height)
        return;
    int source_column = min(column, target_width - 1);
    int source_row = min(row, target_height - 1);
    auto luma = reinterpret_cast<const unsigned char *>(frame.y);
    auto chroma = reinterpret_cast<const unsigned char *>(frame.uv);
    int chroma_column = (source_column / 2) * 2;
    float scale = frame.bit_depth == 10 ? 4.0f : 1.0f;
    float maximum = frame.bit_depth == 10 ? 1023.0f : 255.0f;
    float y_value, u_value, v_value;
    if (target_width != frame.width || target_height != frame.height) {
        y_value = scaled_sample(frame, 0, source_column, source_row, target_width, target_height);
        u_value = scaled_sample(frame, 1, source_column / 2, source_row / 2, target_width, target_height) - 128.0f * scale;
        v_value = scaled_sample(frame, 2, source_column / 2, source_row / 2, target_width, target_height) - 128.0f * scale;
    } else if (frame.bit_depth == 10) {
        auto luma_row = reinterpret_cast<const unsigned short *>(luma + source_row * frame.y_pitch);
        auto chroma_row = reinterpret_cast<const unsigned short *>(chroma + (source_row / 2) * frame.uv_pitch);
        y_value = luma_row[source_column] >> 6;
        u_value = (chroma_row[chroma_column] >> 6) - 512.0f;
        v_value = (chroma_row[chroma_column + 1] >> 6) - 512.0f;
    } else {
        int chroma_offset = (source_row / 2) * frame.uv_pitch + chroma_column;
        y_value = luma[source_row * frame.y_pitch + source_column];
        u_value = chroma[chroma_offset] - 128.0f;
        v_value = chroma[chroma_offset + 1] - 128.0f;
    }
    y_value = frame.full_range ? y_value / maximum : (y_value - 16.0f * scale) / (219.0f * scale);
    float chroma_scale = frame.full_range ? maximum : 224.0f * scale;
    u_value /= chroma_scale;
    v_value /= chroma_scale;
    float red_weight = frame.matrix == 601 ? 0.299f : 0.2126f;
    float blue_weight = frame.matrix == 601 ? 0.114f : 0.0722f;
    float green_weight = 1.0f - red_weight - blue_weight;
    float red = y_value + 2 * (1 - red_weight) * v_value;
    float blue = y_value + 2 * (1 - blue_weight) * u_value;
    float green = (y_value - red_weight * red - blue_weight * blue) / green_weight;
    int index = row * width + column;
    int pixels = width * height;
    rgb[index] = clamp_rgb(red);
    rgb[pixels + index] = clamp_rgb(green);
    rgb[2 * pixels + index] = clamp_rgb(blue);
}

extern "C" __global__ void fill_value(float *data, int count, float value)
{
    int index = blockIdx.x * blockDim.x + threadIdx.x;
    if (index < count)
        data[index] = value;
}

extern "C" __global__ void difference(const float *first, const float *second, float *sum, int count)
{
    __shared__ float values[256];
    int index = blockIdx.x * blockDim.x + threadIdx.x;
    values[threadIdx.x] = index < count ? fabsf(first[index] - second[index]) / count : 0;
    __syncthreads();
    for (int stride = 128; stride; stride /= 2) {
        if (threadIdx.x < stride)
            values[threadIdx.x] += values[threadIdx.x + stride];
        __syncthreads();
    }
    if (!threadIdx.x)
        atomicAdd(sum, values[0]);
}

// One thread owns a 2x2 luma block and its single interleaved chroma pair.
// Each RGB pixel is loaded once and shared by luma/chroma conversion.
extern "C" __global__ void unpack_nv12(const float *result, const float *original, const float *cut,
                            distildrba_cuda_frame frame, int width, int height, bool scene)
{
    int column = 2 * (blockIdx.x * blockDim.x + threadIdx.x);
    int row = 2 * (blockIdx.y * blockDim.y + threadIdx.y);
    if (column >= frame.width || row >= frame.height)
        return;
    const float *rgb = scene && *cut > 0.15f ? original : result;
    int pixels = width * height;
    float red_weight = frame.matrix == 601 ? 0.299f : 0.2126f;
    float blue_weight = frame.matrix == 601 ? 0.114f : 0.0722f;
    float green_weight = 1.0f - red_weight - blue_weight;
    auto luma = reinterpret_cast<unsigned char *>(frame.y);
    auto chroma = reinterpret_cast<unsigned char *>(frame.uv);
    float value_scale = frame.bit_depth == 10 ? 4.0f : 1.0f;
    int maximum = frame.bit_depth == 10 ? 1023 : 255;
    float u_value = 0, v_value = 0;
    #pragma unroll
    for (int sample = 0; sample < 4; ++sample) {
        int y = row + sample / 2, x = column + sample % 2;
        int index = y * width + x;
        float red = clamp_rgb(rgb[index]);
        float green = clamp_rgb(rgb[pixels + index]);
        float blue = clamp_rgb(rgb[2 * pixels + index]);
        float luma_value = red_weight * red + green_weight * green + blue_weight * blue;
        int quantized_y = __float2int_rn(frame.full_range ? luma_value * maximum : (16 + luma_value * 219) * value_scale);
        if (frame.bit_depth == 10)
            reinterpret_cast<unsigned short *>(luma + y * frame.y_pitch)[x] = quantized_y << 6;
        else
            luma[y * frame.y_pitch + x] = quantized_y;
        u_value += (blue - luma_value) / (2 * (1 - blue_weight));
        v_value += (red - luma_value) / (2 * (1 - red_weight));
    }
    float scale = (frame.full_range ? maximum : 224.0f * value_scale) / 4;
    int quantized_u = min(maximum, max(0, __float2int_rn(128 * value_scale + u_value * scale)));
    int quantized_v = min(maximum, max(0, __float2int_rn(128 * value_scale + v_value * scale)));
    if (frame.bit_depth == 10) {
        auto chroma_row = reinterpret_cast<unsigned short *>(chroma + (row / 2) * frame.uv_pitch);
        chroma_row[column] = quantized_u << 6;
        chroma_row[column + 1] = quantized_v << 6;
        return;
    }
    int offset = (row / 2) * frame.uv_pitch + column;
    chroma[offset] = quantized_u;
    chroma[offset + 1] = quantized_v;
}
