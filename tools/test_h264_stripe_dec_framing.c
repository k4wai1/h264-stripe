#include <stdio.h>
#include <stdint.h>
#include "h264_stripe_dec_framing.h"

static int expect(const char *name, const uint8_t *buf, int len, int want) {
    int got = packet_has_vcl(buf, len);
    if (got != want) {
        fprintf(stderr, "FAIL %s: got=%d want=%d\n", name, got, want);
        return 1;
    }
    return 0;
}

int main(void) {
    int fails = 0;
    /* SPS + PPS sin VCL: paquete que el parser puede emitir en un flush de
     * frontera de chunk (caso real: 35 bytes = SPS 26 + PPS 9). */
    const uint8_t sps_pps[] = {
        0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f,
        0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80
    };
    fails += expect("sps_pps_only", sps_pps, (int)sizeof(sps_pps), 0);

    /* SPS + PPS + IDR: access unit con imagen. */
    const uint8_t sps_pps_idr[] = {
        0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f,
        0, 0, 1, 0x68, 0xce, 0x3c, 0x80,
        0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21
    };
    fails += expect("sps_pps_idr", sps_pps_idr, (int)sizeof(sps_pps_idr), 1);

    /* AUD + SEI sin VCL. */
    const uint8_t aud_sei[] = {
        0, 0, 0, 1, 0x09, 0x10,
        0, 0, 0, 1, 0x06, 0x05, 0x01, 0xaa
    };
    fails += expect("aud_sei_only", aud_sei, (int)sizeof(aud_sei), 0);

    /* Start code de 3 bytes con slice no-IDR (tipo 1). */
    const uint8_t slice3[] = { 0, 0, 1, 0x41, 0x9a, 0x00 };
    fails += expect("slice3", slice3, (int)sizeof(slice3), 1);

    /* Prefijo no-VCL seguido de slice VCL. */
    const uint8_t prefix_slice[] = {
        0, 0, 0, 1, 0x06, 0x05,
        0, 0, 1, 0x41, 0x9a, 0x00
    };
    fails += expect("prefix_slice", prefix_slice, (int)sizeof(prefix_slice), 1);

    /* Vacío y basura sin start codes. */
    fails += expect("empty", sps_pps, 0, 0);
    const uint8_t garbage[] = { 0x11, 0x22, 0x33, 0x44 };
    fails += expect("garbage", garbage, (int)sizeof(garbage), 0);

    if (fails == 0) {
        puts("test_h264_stripe_dec_framing: OK");
    }
    return fails ? 1 : 0;
}
