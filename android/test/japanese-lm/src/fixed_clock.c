// Freezes wall-clock time (CLOCK_REALTIME / gettimeofday / time) to 2025-01-01T00:00:00Z
// (1735689600, matching android/test/chinese-lm/bench.sh) while forwarding CLOCK_MONOTONIC
// untouched so std::chrono::steady_clock latency measurements stay real (#565).
// Apache-2.0, SebType.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <sys/time.h>
#include <time.h>

static const time_t kFixedEpoch = 1735689600;  // 2025-01-01T00:00:00Z

int clock_gettime(clockid_t clk_id, struct timespec *tp) {
    if (clk_id == CLOCK_REALTIME
#ifdef CLOCK_REALTIME_COARSE
        || clk_id == CLOCK_REALTIME_COARSE
#endif
    ) {
        if (tp) {
            tp->tv_sec = kFixedEpoch;
            tp->tv_nsec = 0;
        }
        return 0;
    }
    static int (*real_clock_gettime)(clockid_t, struct timespec *) = NULL;
    if (!real_clock_gettime) {
        real_clock_gettime = (int (*)(clockid_t, struct timespec *))dlsym(RTLD_NEXT, "clock_gettime");
    }
    return real_clock_gettime(clk_id, tp);
}

int gettimeofday(struct timeval *tv, void *tz) {
    (void)tz;
    if (tv) {
        tv->tv_sec = kFixedEpoch;
        tv->tv_usec = 0;
    }
    return 0;
}

time_t time(time_t *tloc) {
    if (tloc) *tloc = kFixedEpoch;
    return kFixedEpoch;
}
