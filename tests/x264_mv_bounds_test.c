#include <assert.h>
#include <stdint.h>
#include <stdio.h>

/* The helper only needs these two fields from x264_t. */
typedef struct {
    struct {
        int i_mb_y;
        int i_mb_height;
    } mb;
} x264_t;

#include "../.vendor/x264/encoder/strict_mv.h"

static void set_h(x264_t *h, int mb_y, int coded_h) {
    h->mb.i_mb_y = mb_y;
    h->mb.i_mb_height = coded_h / 16;
}

int main(void) {
    x264_t h;

    /* 16-pixel stripe: only vertical integer zero is legal. */
    set_h(&h, 0, 16);
    assert(x264_mv_y_strict_legal(&h, 0, 16, 0));
    for (int mvy = -16; mvy <= 16; mvy++)
        if (mvy != 0)
            assert(!x264_mv_y_strict_legal(&h, 0, 16, mvy));
    /* The helper is vertical-only: horizontal freedom is represented by
       checking the same vertical component regardless of the x component. */
    assert(x264_mv_y_strict_legal(&h, 0, 16, 0));

    /* Top edge of a larger frame: mv_y=0 and positive integer steps legal. */
    set_h(&h, 0, 720);
    assert(x264_mv_y_strict_legal(&h, 0, 16, 0));
    assert(x264_mv_y_strict_legal(&h, 0, 16, 4));
    assert(x264_mv_y_strict_legal(&h, 0, 16, 8));
    assert(x264_mv_y_strict_legal(&h, 0, 16, 9));   /* dy=2, yfrac=1 */
    assert(!x264_mv_y_strict_legal(&h, 0, 16, 1));
    assert(!x264_mv_y_strict_legal(&h, 0, 16, 3));
    assert(!x264_mv_y_strict_legal(&h, 0, 16, 5));  /* dy=1 < 2 */
    assert(!x264_mv_y_strict_legal(&h, 0, 16, 7));
    assert(!x264_mv_y_strict_legal(&h, 0, 16, -1));
    assert(!x264_mv_y_strict_legal(&h, 0, 16, -4));

    /* Interior MB: positive and negative fractional MVs with legal support. */
    set_h(&h, 10, 720); /* y0=160 */
    assert(x264_mv_y_strict_legal(&h, 160, 16, 1));
    assert(x264_mv_y_strict_legal(&h, 160, 16, -1));
    assert(x264_mv_y_strict_legal(&h, 160, 16, -7));
    assert(x264_mv_y_strict_legal(&h, 160, 16, 7));
    assert(x264_mv_y_strict_legal(&h, 160, 16, 0));

    /* Bottom edge: fullpel -1 px is legal, fractional +1 qpel crosses +3. */
    set_h(&h, 44, 720); /* y0=704, H=720 */
    assert(x264_mv_y_strict_legal(&h, 704, 16, 0));
    assert(x264_mv_y_strict_legal(&h, 704, 16, -4));
    assert(!x264_mv_y_strict_legal(&h, 704, 16, -1));
    assert(!x264_mv_y_strict_legal(&h, 704, 16, 1));
    assert(!x264_mv_y_strict_legal(&h, 704, 16, -5));

    /* 1080p coded height 1088 (padding). */
    set_h(&h, 0, 1088);
    assert(x264_mv_y_strict_legal(&h, 0, 16, 0));
    assert(x264_mv_y_strict_legal(&h, 0, 16, 4 * 1072)); /* last fullpel row */
    assert(!x264_mv_y_strict_legal(&h, 0, 16, 4 * 1072 + 1));
    set_h(&h, 67, 1088); /* y0=1072 */
    assert(x264_mv_y_strict_legal(&h, 1072, 16, 0));
    assert(x264_mv_y_strict_legal(&h, 1072, 16, -4 * 1072));
    assert(!x264_mv_y_strict_legal(&h, 1072, 16, -4 * 1072 - 1));
    assert(!x264_mv_y_strict_legal(&h, 1072, 16, 1));
    assert(!x264_mv_y_strict_legal(&h, 1072, 16, -1));
    assert(!x264_mv_y_strict_legal(&h, 1072, 16, 4));

    puts("x264 strict vertical bounds helper tests: OK");
    return 0;
}
