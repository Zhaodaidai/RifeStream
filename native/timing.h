#pragma once
static inline int rife_valid_ratio(int n, int d) {
    return (d == 1 && (n == 1 || n == 2 || n == 3 || n == 4)) || ((n == 5 || n == 7) && d == 2);
}
