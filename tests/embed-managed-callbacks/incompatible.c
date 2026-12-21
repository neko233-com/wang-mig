/* Windows x64 test-only ABI mismatch. Never creates or inspects an engine. */
#include "wang_embed.h"

static uint32_t init_count;

uint32_t wang_embed_abi_version(void) {
    return 2u;
}

int32_t wang_embed_init_checked(uint32_t expected_abi, size_t, size_t, size_t,
    const WangConfig* cfg, WangEngine** out) {
    (void)expected_abi;
    (void)cfg;
    ++init_count;
    if (out) *out = NULL;
    return 10; /* WANG_ERR_ABI_MISMATCH */
}

uint32_t wang_test_init_count(void) {
    return init_count;
}
