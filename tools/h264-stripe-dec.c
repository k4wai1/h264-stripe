/*
 * h264-stripe-dec — wrapper C mínimo sobre libavcodec (decoder H.264) con
 * protocolo persistente HSD1. Se enlaza estáticamente contra musl en CI.
 *
 * El binario Rust h264-stripe sigue teniendo #![forbid(unsafe_code)]: esta
 * herramienta C auxiliar vive aparte y solo habla por stdin/stdout con el
 * adaptador Rust (src/decoder.rs).
 *
 * Protocolo HSD1 (little-endian):
 *   dec -> app al arrancar: "HSD1"
 *   app -> dec:
 *     'C' u32 w, u32 h, u8 pix(0=yuv420p), u8 reserved(0)  -> 'A'
 *     'D' u8 flags, u32 len, len bytes Annex B              -> ('F'*) 'A'
 *         flags bit0 = END_OF_CHUNK: flush del parser al final del chunk y
 *         cierre/reinit del parser (no del AVCodecContext) para poder seguir
 *         alimentando chunks; av_parser_parse2(NULL,0) deja el parser en EOF
 *         y la API exige un parser nuevo para datos nuevos. Los paquetes que
 *         el parser entrega sin ninguna NAL VCL (solo SPS/PPS/AUD/SEI, típicos
 *         de un flush de frontera de chunk) no son imágenes y se filtran antes
 *         de avcodec_send_packet; los paquetes con VCL (incluido SPS/PPS+slice)
 *         se envían sin ignorar errores del decoder.
 *     'F'                                                    -> ('F'*) 'A'
 *         drena parser/decoder y reinicia estado conservando config
 *     'Q'                                                    -> exit(0)
 *   dec -> app:
 *     'A' ack
 *     'F' u32 w, u32 h, u8 pix, u8 reserved(0), u32 len, payload yuv420p
 *     'E' u32 len, utf8 error (y sale con código != 0)
 *
 * EOF en stdin termina limpiamente sin emitir frames pendientes: el adaptador
 * debe enviar FLUSH antes de Q/EOF. Cualquier cambio de geometría/formato en
 * el SPS que no coincida con CONFIG es error fatal (reinicio controlado desde
 * el adaptador).
 */
#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/mem.h>
#include <errno.h>
#include <signal.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include "h264_stripe_dec_framing.h"

#define PROTOCOL_MAGIC "HSD1"
#define CMD_CONFIG 'C'
#define CMD_DATA 'D'
#define CMD_FLUSH 'F'
#define CMD_QUIT 'Q'
#define RESP_ACK 'A'
#define RESP_FRAME 'F'
#define RESP_ERROR 'E'
#define DATA_FLAG_END_OF_CHUNK 0x01
#define PIX_FMT_YUV420P 0
#define MAX_DIM 16384
#define MAX_CHUNK (64u * 1024u * 1024u)
#define MAX_ERROR 4096

typedef struct Decoder {
    AVCodecContext *ctx;
    AVCodecParserContext *parser;
    AVFrame *frame;
    AVPacket *pkt;
    uint32_t width;
    uint32_t height;
    uint8_t pix_fmt;
    int configured;
} Decoder;

static Decoder g_dec = {0};

static int write_all_fd(int fd, const void *buf, size_t len) {
    const uint8_t *p = (const uint8_t *)buf;
    while (len > 0) {
        ssize_t w = write(fd, p, len);
        if (w < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (w == 0) return -1;
        p += (size_t)w;
        len -= (size_t)w;
    }
    return 0;
}

/* 1 = ok, 0 = EOF limpio, -1 = error de E/S */
static int read_exact_fd(int fd, void *buf, size_t len) {
    uint8_t *p = (uint8_t *)buf;
    while (len > 0) {
        ssize_t r = read(fd, p, len);
        if (r < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (r == 0) return 0;
        p += (size_t)r;
        len -= (size_t)r;
    }
    return 1;
}

static uint32_t get_le32(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static void put_le32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void decoder_free(Decoder *d) {
    if (d->parser) {
        av_parser_close(d->parser);
        d->parser = NULL;
    }
    if (d->ctx) {
        avcodec_free_context(&d->ctx);
        d->ctx = NULL;
    }
    if (d->frame) {
        av_frame_free(&d->frame);
        d->frame = NULL;
    }
    if (d->pkt) {
        av_packet_free(&d->pkt);
        d->pkt = NULL;
    }
    d->configured = 0;
}

static void send_error_record(const char *msg) {
    size_t n = strlen(msg);
    if (n > MAX_ERROR) n = MAX_ERROR;
    uint8_t hdr[5];
    hdr[0] = RESP_ERROR;
    put_le32(hdr + 1, (uint32_t)n);
    if (write_all_fd(STDOUT_FILENO, hdr, sizeof(hdr)) == 0 && n > 0) {
        (void)write_all_fd(STDOUT_FILENO, msg, n);
    }
}

static void die_msg(const char *fmt, ...) __attribute__((noreturn));
static void die_msg(const char *fmt, ...) {
    char buf[MAX_ERROR + 1];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    buf[MAX_ERROR] = '\0';
    send_error_record(buf);
    decoder_free(&g_dec);
    exit(3);
}

static void die_av(const char *what, int err) {
    char errbuf[AV_ERROR_MAX_STRING_SIZE];
    av_strerror(err, errbuf, sizeof(errbuf));
    die_msg("%s: %s (%d)", what, errbuf, err);
}

static void ack(void) {
    uint8_t a = RESP_ACK;
    if (write_all_fd(STDOUT_FILENO, &a, 1) != 0) {
        decoder_free(&g_dec);
        exit(1);
    }
}

static void open_codec_locked(Decoder *d) {
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
    if (!codec) die_msg("libavcodec sin decoder H.264");
    AVCodecContext *ctx = avcodec_alloc_context3(codec);
    if (!ctx) die_msg("avcodec_alloc_context3 falló");
    ctx->thread_count = 1;
    int ret = avcodec_open2(ctx, codec, NULL);
    if (ret < 0) {
        avcodec_free_context(&ctx);
        die_av("avcodec_open2(H.264)", ret);
    }
    AVCodecParserContext *parser = av_parser_init(AV_CODEC_ID_H264);
    if (!parser) {
        avcodec_free_context(&ctx);
        die_msg("av_parser_init(H.264) falló (¿falta --enable-parser=h264?)");
    }
    if (!d->frame) {
        d->frame = av_frame_alloc();
        if (!d->frame) die_msg("av_frame_alloc falló");
    }
    if (!d->pkt) {
        d->pkt = av_packet_alloc();
        if (!d->pkt) die_msg("av_packet_alloc falló");
    }
    d->ctx = ctx;
    d->parser = parser;
}

static void configure_decoder(uint32_t w, uint32_t h, uint8_t pix, uint8_t reserved) {
    if (reserved != 0) die_msg("CONFIG: reserved=%u != 0", (unsigned)reserved);
    if (pix != PIX_FMT_YUV420P) die_msg("CONFIG: pix_fmt %u no soportado", (unsigned)pix);
    if (w == 0 || h == 0 || (w & 1u) || (h & 1u) || w > MAX_DIM || h > MAX_DIM) {
        die_msg("CONFIG: geometría inválida %ux%u", w, h);
    }
    decoder_free(&g_dec);
    g_dec.width = w;
    g_dec.height = h;
    g_dec.pix_fmt = pix;
    open_codec_locked(&g_dec);
    g_dec.configured = 1;
}

static int write_plane(int fd, const uint8_t *data, ptrdiff_t linesize,
                       int rows, int row_bytes) {
    if (!data) return -1;
    if (linesize == (ptrdiff_t)row_bytes) {
        return write_all_fd(fd, data, (size_t)rows * (size_t)row_bytes);
    }
    for (int y = 0; y < rows; y++) {
        if (write_all_fd(fd, data + (ptrdiff_t)y * linesize, (size_t)row_bytes) != 0) {
            return -1;
        }
    }
    return 0;
}

static void emit_frame(Decoder *d, AVFrame *frame) {
    if (frame->format != AV_PIX_FMT_YUV420P) {
        die_msg("frame con pix_fmt %d no soportado (esperado yuv420p)", frame->format);
    }
    if (frame->width != (int)d->width || frame->height != (int)d->height) {
        die_msg("geometría decodificada %dx%d != configurada %ux%u (requiere reinicio)",
                frame->width, frame->height, d->width, d->height);
    }
    uint32_t w = d->width;
    uint32_t h = d->height;
    uint32_t y_size = w * h;
    uint32_t cw = w / 2;
    uint32_t ch = h / 2;
    uint32_t c_size = cw * ch;
    uint32_t payload_len = y_size + 2u * c_size;
    uint8_t hdr[15];
    hdr[0] = RESP_FRAME;
    put_le32(hdr + 1, w);
    put_le32(hdr + 5, h);
    hdr[9] = d->pix_fmt;
    hdr[10] = 0;
    put_le32(hdr + 11, payload_len);
    if (write_all_fd(STDOUT_FILENO, hdr, sizeof(hdr)) != 0) {
        decoder_free(d);
        exit(1);
    }
    if (write_plane(STDOUT_FILENO, frame->data[0], frame->linesize[0],
                    (int)h, (int)w) != 0 ||
        write_plane(STDOUT_FILENO, frame->data[1], frame->linesize[1],
                    (int)ch, (int)cw) != 0 ||
        write_plane(STDOUT_FILENO, frame->data[2], frame->linesize[2],
                    (int)ch, (int)cw) != 0) {
        decoder_free(d);
        exit(1);
    }
}

static void drain_receive(Decoder *d) {
    for (;;) {
        int ret = avcodec_receive_frame(d->ctx, d->frame);
        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) {
            av_frame_unref(d->frame);
            return;
        }
        if (ret < 0) die_av("avcodec_receive_frame", ret);
        emit_frame(d, d->frame);
        av_frame_unref(d->frame);
    }
}

static void feed_packet(Decoder *d, const uint8_t *buf, int size) {
    if (size <= 0) return;
    if (!packet_has_vcl(buf, size)) {
        return;
    }
    av_packet_unref(d->pkt);
    if (av_new_packet(d->pkt, size) < 0) die_msg("av_new_packet(%d) falló", size);
    memcpy(d->pkt->data, buf, (size_t)size);
    for (;;) {
        int ret = avcodec_send_packet(d->ctx, d->pkt);
        if (ret == AVERROR(EAGAIN)) {
            drain_receive(d);
            continue;
        }
        if (ret < 0) die_av("avcodec_send_packet", ret);
        break;
    }
    av_packet_unref(d->pkt);
    drain_receive(d);
}

static void decode_bytes(Decoder *d, const uint8_t *data, size_t len) {
    size_t off = 0;
    while (off < len) {
        size_t left = len - off;
        int chunk = left > (size_t)INT32_MAX ? INT32_MAX : (int)left;
        const uint8_t *buf = data + off;
        int remaining = chunk;
        int stalls = 0;
        while (remaining > 0) {
            uint8_t *out = NULL;
            int out_size = 0;
            int used = av_parser_parse2(d->parser, d->ctx, &out, &out_size,
                                        buf, remaining,
                                        AV_NOPTS_VALUE, AV_NOPTS_VALUE, 0);
            if (used < 0) die_av("av_parser_parse2", used);
            if (used == 0) {
                if (out_size <= 0) {
                    die_msg("av_parser_parse2 no consumió entrada (%d bytes restantes; parser en EOF sin reset?)", remaining);
                }
                if (++stalls > 16) {
                    die_msg("av_parser_parse2 sin progreso (%d bytes restantes)", remaining);
                }
            } else {
                stalls = 0;
            }
            if (out_size > 0) feed_packet(d, out, out_size);
            buf += used;
            remaining -= used;
        }
        off += (size_t)chunk;
    }
}

static void reset_parser(Decoder *d) {
    if (d->parser) {
        av_parser_close(d->parser);
        d->parser = NULL;
    }
    d->parser = av_parser_init(AV_CODEC_ID_H264);
    if (!d->parser) die_msg("av_parser_init(H.264) falló al reiniciar parser");
}

static void flush_parser(Decoder *d) {
    for (int guard = 0; guard < 16; guard++) {
        uint8_t *out = NULL;
        int out_size = 0;
        int used = av_parser_parse2(d->parser, d->ctx, &out, &out_size,
                                    NULL, 0, AV_NOPTS_VALUE, AV_NOPTS_VALUE, 0);
        if (used < 0) die_av("av_parser_parse2(flush)", used);
        if (out_size <= 0) break;
        feed_packet(d, out, out_size);
    }
    /* av_parser_parse2(NULL, 0) señaliza EOF al parser: según la API de
     * FFmpeg, tras EOF solo se permiten más llamadas con buf_size=0. Para
     * volver a alimentar el siguiente chunk hay que cerrar y crear un parser
     * nuevo (el AVCodecContext/estado de referencias del decoder se conserva).
     * Sin este reset el parser devuelve used=0/out_size=0 al siguiente DATA. */
    reset_parser(d);
}

static void flush_track(Decoder *d) {
    flush_parser(d);
    for (;;) {
        int ret = avcodec_send_packet(d->ctx, NULL);
        if (ret == AVERROR(EAGAIN)) {
            drain_receive(d);
            continue;
        }
        if (ret < 0 && ret != AVERROR_EOF) die_av("avcodec_send_packet(NULL)", ret);
        break;
    }
    drain_receive(d);
    /* Reinicio limpio de códec/parser conservando la configuración. */
    if (d->parser) {
        av_parser_close(d->parser);
        d->parser = NULL;
    }
    if (d->ctx) {
        avcodec_free_context(&d->ctx);
        d->ctx = NULL;
    }
    open_codec_locked(d);
}

static void handle_data(void) {
    uint8_t hdr[5];
    int rr = read_exact_fd(STDIN_FILENO, hdr, sizeof(hdr));
    if (rr <= 0) die_msg("EOF/error leyendo cabecera DATA");
    uint8_t flags = hdr[0];
    if (flags & ~DATA_FLAG_END_OF_CHUNK) {
        die_msg("DATA: flags inválidos 0x%02x", (unsigned)flags);
    }
    uint32_t len = get_le32(hdr + 1);
    if (len > MAX_CHUNK) die_msg("DATA: chunk demasiado grande (%u bytes)", len);
    if (!g_dec.configured) die_msg("DATA sin CONFIG previo");
    uint8_t *buf = NULL;
    if (len > 0) {
        buf = (uint8_t *)malloc(len);
        if (!buf) die_msg("DATA: malloc(%u) falló", len);
        rr = read_exact_fd(STDIN_FILENO, buf, len);
        if (rr <= 0) {
            free(buf);
            die_msg("EOF/error leyendo payload DATA (%u bytes)", len);
        }
    }
    decode_bytes(&g_dec, buf, len);
    free(buf);
    if (flags & DATA_FLAG_END_OF_CHUNK) {
        flush_parser(&g_dec);
    }
    ack();
}

static void handle_flush(void) {
    if (!g_dec.configured) die_msg("FLUSH sin CONFIG previo");
    flush_track(&g_dec);
    ack();
}

int main(void) {
    signal(SIGPIPE, SIG_IGN);
    if (write_all_fd(STDOUT_FILENO, PROTOCOL_MAGIC, 4) != 0) {
        return 1;
    }
    for (;;) {
        uint8_t tag = 0;
        int rr = read_exact_fd(STDIN_FILENO, &tag, 1);
        if (rr == 0) {
            decoder_free(&g_dec);
            return 0;
        }
        if (rr < 0) die_msg("error leyendo comando de stdin");
        switch (tag) {
        case CMD_CONFIG: {
            uint8_t payload[10];
            if (read_exact_fd(STDIN_FILENO, payload, sizeof(payload)) != 1) {
                die_msg("EOF/error leyendo CONFIG");
            }
            configure_decoder(get_le32(payload), get_le32(payload + 4),
                              payload[8], payload[9]);
            ack();
            break;
        }
        case CMD_DATA:
            handle_data();
            break;
        case CMD_FLUSH:
            handle_flush();
            break;
        case CMD_QUIT:
            decoder_free(&g_dec);
            return 0;
        default:
            die_msg("comando desconocido 0x%02x", (unsigned)tag);
        }
    }
}
