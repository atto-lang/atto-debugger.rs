/* Synthetic native diagnostic gate; not an Atto compiler or runtime. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#ifndef STRIPPED
#define STRIPPED 0
#endif
#ifndef MUTANT
#define MUTANT 0
#endif
#define STEPS 257u
#define CAPACITY 8u
#define REQUIRE(x) do { if (!(x)) { fprintf(stderr, "check failed: %s\n", #x); return 1; } } while (0)

struct outcome { uint64_t sum; unsigned turns, cleanup; };
#if !STRIPPED
struct probe_state { unsigned enabled, retained, dropped, sampled; uint64_t events[CAPACITY]; };
static struct probe_state diagnostic_state;
static void diagnostic_probe(unsigned i) {
    if (!diagnostic_state.enabled && MUTANT != 1) return;
    ++diagnostic_state.sampled;
    if (diagnostic_state.retained == CAPACITY) {
        if (MUTANT != 2) ++diagnostic_state.dropped;
        return;
    }
    diagnostic_state.events[diagnostic_state.retained++] = i;
}
#endif
static struct outcome workload(void) {
    struct outcome out = {0,0,0};
    for (unsigned i=0; i<STEPS; ++i) {
        out.sum += i;
        ++out.turns;
        if (i % 17u == 0) ++out.cleanup;
#if !STRIPPED
        diagnostic_probe(i);
        if (MUTANT == 3 && diagnostic_state.enabled) ++out.sum;
#endif
    }
    return out;
}
static int same(struct outcome a, struct outcome b) {
    return a.sum == b.sum && a.turns == b.turns && a.cleanup == b.cleanup;
}
int main(void) {
    const struct outcome expected = {32896u, 257u, 16u};
    struct outcome before = workload();
    REQUIRE(same(before, expected));
#if !STRIPPED
    REQUIRE(diagnostic_state.sampled == 0 && diagnostic_state.retained == 0 && diagnostic_state.dropped == 0);
    diagnostic_state.enabled = 1;
    struct outcome active = workload();
    REQUIRE(same(active, expected));
    REQUIRE(diagnostic_state.sampled == STEPS && diagnostic_state.retained == CAPACITY && diagnostic_state.dropped == STEPS-CAPACITY);
    for (unsigned i=0; i<CAPACITY; ++i) REQUIRE(diagnostic_state.events[i] == i);
    diagnostic_state.enabled = 0;
    struct outcome after = workload();
    REQUIRE(same(after, expected));
    REQUIRE(diagnostic_state.sampled == STEPS && diagnostic_state.retained == CAPACITY && diagnostic_state.dropped == STEPS-CAPACITY);
    printf("scope=synthetic-native phases=3 sum=%llu turns=%u cleanup_receipts=%u retained=%u dropped=%u\n", (unsigned long long)after.sum, after.turns, after.cleanup, diagnostic_state.retained, diagnostic_state.dropped);
#else
    printf("scope=synthetic-native-stripped phases=1 sum=%llu turns=%u cleanup_receipts=%u\n", (unsigned long long)before.sum, before.turns, before.cleanup);
#endif
    return 0;
}
