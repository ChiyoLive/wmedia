/* Standalone speed control. Built only by "bench.py references sync".
 * Use the public headers of the locked libvpx, never a guessed ABI. */
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#include <windows.h>
#endif
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>

static void fail(const char *reason) {
    fprintf(stderr, "vpx_reference: %s\n", reason);
    exit(1);
}

static double now(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, frequency;
    if (!QueryPerformanceCounter(&ticks) || !QueryPerformanceFrequency(&frequency))
        fail("cannot read the clock");
    return (double)ticks.QuadPart / frequency.QuadPart;
#else
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) fail("cannot read the clock");
    return (double)t.tv_sec + 1e-9 * t.tv_nsec;
#endif
}

/* Hash the displayed Y, U and V samples, without the backing store's margins.
 * This path is used only for the untimed check, on little-endian hosts. */
static void picture(const vpx_image_t *img) {
    if (img->fmt != VPX_IMG_FMT_I420 && img->fmt != VPX_IMG_FMT_I42016)
        fail("expected planar 4:2:0 output");
    for (int plane = 0; plane < 3; ++plane) {
        unsigned w = plane ? (img->d_w + 1) / 2 : img->d_w;
        unsigned h = plane ? (img->d_h + 1) / 2 : img->d_h;
        size_t bytes = w * (img->fmt == VPX_IMG_FMT_I42016 ? 2u : 1u);
        const uint8_t *p = img->planes[plane];
        if (!p || !bytes || img->stride[plane] < 0 || (size_t)img->stride[plane] < bytes)
            fail("invalid plane");
        for (unsigned y = 0; y < h; ++y, p += img->stride[plane])
            if (fwrite(p, 1, bytes, stdout) != bytes) fail("cannot write picture");
    }
}

static size_t decode(vpx_codec_ctx_t *codec, const uint8_t *data, unsigned size, int output) {
    if (vpx_codec_decode(codec, data, size, NULL, 0) != VPX_CODEC_OK)
        fail(vpx_codec_error(codec));
    vpx_codec_iter_t iter = NULL;
    const vpx_image_t *img;
    size_t count = 0;
    while ((img = vpx_codec_get_frame(codec, &iter)) != NULL) {
        if (output) picture(img);
        ++count;
    }
    return count;
}

static uint32_t le32(const uint8_t *p) {
    return p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "version")) {
        printf("libvpx %s\n", vpx_codec_version_str());
        return 0;
    }
    if (argc != 5 || (strcmp(argv[1], "check") && strcmp(argv[1], "run")))
        fail("expected check|run vp8|vp9 PATH THREADS");
    const int output = !strcmp(argv[1], "check");
    const int vp9 = !strcmp(argv[2], "vp9");
    if (!vp9 && strcmp(argv[2], "vp8")) fail("unknown codec");
    char *rest;
    long threads = strtol(argv[4], &rest, 10);
    if (*rest || threads < 1 || threads > 1024) fail("invalid thread count");
#ifdef _WIN32
    if (output) _setmode(_fileno(stdout), _O_BINARY);
#endif
    /* Include file access in the timer just as the wmedia IVF reader does.
     * Bound allocations by the remaining bytes, even with a damaged length. */
    double start = now();
    FILE *file = fopen(argv[3], "rb");
    if (!file || fseek(file, 0, SEEK_END)) fail("cannot open input");
    long length = ftell(file);
    if (length < 32 || fseek(file, 0, SEEK_SET)) fail("invalid IVF length");
    uint8_t header[32];
    if (fread(header, 1, sizeof(header), file) != sizeof(header) ||
        memcmp(header, "DKIF", 4) || le32(header + 4) != (32u << 16) ||
        memcmp(header + 8, vp9 ? "VP90" : "VP80", 4))
        fail("invalid IVF header or wrong codec");

    vpx_codec_ctx_t codec;
    vpx_codec_dec_cfg_t config = { (unsigned)threads, 0, 0 };
    size_t frames = 0, capacity = 0, remaining = (size_t)length - sizeof(header);
    uint8_t *data = NULL;
    if (vpx_codec_dec_init(&codec, vp9 ? vpx_codec_vp9_dx() : vpx_codec_vp8_dx(), &config, 0))
        fail("cannot initialize decoder");
    if (vp9 && vpx_codec_control(&codec, VP9D_SET_ROW_MT, threads > 1))
        fail("cannot set VP9 row multithreading");
    while (remaining) {
        if (remaining < 12 || fread(header, 1, 12, file) != 12) fail("truncated IVF packet header");
        uint32_t size = le32(header);
        remaining -= 12;
        if (!size || size > remaining) fail("invalid IVF packet size");
        if (size > capacity) {
            uint8_t *larger = realloc(data, size);
            if (!larger) fail("cannot allocate packet");
            data = larger;
            capacity = size;
        }
        if (fread(data, 1, size, file) != size) fail("truncated IVF packet");
        frames += decode(&codec, data, size, output);
        remaining -= size;
    }
    frames += decode(&codec, NULL, 0, output);
    double seconds = now() - start;
    fclose(file);
    if (vpx_codec_destroy(&codec) || !frames || seconds <= 0) fail("invalid decode");
    free(data);
    fprintf(stderr, "frames=%zu\nseconds=%.9f\n", frames, seconds);
    return fflush(stdout) == 0 ? 0 : 1;
}
