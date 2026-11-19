#ifndef DISTILDRBA_TIMING_H
#define DISTILDRBA_TIMING_H

static inline int distildrba_valid_factor(int factor)
{
    return factor >= 2;
}

static inline int distildrba_window_offset(float fraction)
{
    return fraction < 0.5f ? 0 : 1;
}

static inline float distildrba_window_time(float fraction)
{
    return fraction < 0.5f ? 1 + fraction : fraction;
}

#endif
