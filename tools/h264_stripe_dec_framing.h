#ifndef H264_STRIPE_DEC_FRAMING_H
#define H264_STRIPE_DEC_FRAMING_H

#include <stdint.h>

/*
 * Detecta si un paquete Annex B contiene al menos una NAL VCL (tipos 1..5).
 *
 * Un flush del parser H.264 en una frontera de chunk puede devolver solo
 * SPS/PPS/AUD/SEI (sin imagen). avcodec_send_packet con un access unit sin VCL
 * devuelve AVERROR_INVALIDDATA ("missing picture in access unit"), por lo que
 * el wrapper filtra esos paquetes antes de llegar al decoder. Las NALs con VCL
 * siguen yendo a avcodec sin ignorar errores.
 */
static inline int packet_has_vcl(const uint8_t *buf, int size) {
    int i = 0;
    while (i + 3 <= size) {
        int sc_len = 0;
        if (i + 4 <= size && buf[i] == 0 && buf[i + 1] == 0 &&
            buf[i + 2] == 0 && buf[i + 3] == 1) {
            sc_len = 4;
        } else if (buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1) {
            sc_len = 3;
        }
        if (sc_len > 0) {
            int nal_pos = i + sc_len;
            if (nal_pos < size) {
                int nal_type = buf[nal_pos] & 0x1f;
                if (nal_type >= 1 && nal_type <= 5) return 1;
            }
            i = nal_pos;
        } else {
            i++;
        }
    }
    return 0;
}

#endif /* H264_STRIPE_DEC_FRAMING_H */
