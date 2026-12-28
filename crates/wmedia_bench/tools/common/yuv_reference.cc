// Private libyuv driver. The Rust producer supplies both input and poisoned
// destination planes. No pipe traffic, setup or warm-up inside the timer.
#include <libyuv.h>
#include <libyuv/row.h>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <string>
#include <vector>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

using namespace libyuv;
constexpr int w = 1920, h = 1080, stride = 2048, pixels = w * h;
constexpr int y_size = stride * (h - 1) + w;
constexpr int nv_size = y_size + stride * (h / 2 - 1) + w;

int main(int argc, char** argv) {
  if (argc == 2 && std::string(argv[1]) == "features") {
#if defined(HAS_ARGBTOYMATRIXROW_AVX2)
    if (TestCpuFlag(kCpuHasAVX2)) puts("#define HAVE_AVX2 1");
#elif defined(HAS_ARGBTOYMATRIXROW_NEON)
    if (TestCpuFlag(kCpuHasNEON)) puts("#define HAVE_NEON 1");
#endif
    return 0;
  }
  if (argc != 3) return 2;
#ifdef _WIN32
  _setmode(_fileno(stdin), _O_BINARY);
  _setmode(_fileno(stdout), _O_BINARY);
#endif
  const std::string name(argv[1]);
  const auto frames = std::stoul(argv[2]);
  const bool encode = name == "rgba-i420", preview = name == "nv12-rgba";
  const bool pack = name == "i420-nv12", split = name == "nv12-i420";
  const bool half = name == "i420-half";
  if (!frames || !(encode || preview || pack || split || half)) return 2;
  std::vector<uint8_t> src(encode ? pixels * 4 : (pack || half) ? pixels * 3 / 2 : nv_size);
  std::vector<uint8_t> dst(pack ? nv_size : preview ? 640 * 360 * 4 :
                           half ? pixels * 3 / 8 : pixels * 3 / 2);
  std::vector<uint8_t> temp(preview ? 640 * 360 * 3 / 2 : 0);
  for (auto* plane : {&src, &dst}) {
    if (fread(plane->data(), 1, plane->size(), stdin) != plane->size()) return 3;
  }
  auto convert = [&]() {
    auto s = src.data(), d = dst.data();
    // Packed names in libyuv use register order, RGBA bytes are ABGR.
    if (encode)
      return ARGBToI420Matrix(s, 4*w, d, w, d+pixels, w/2, d+pixels*5/4, w/2,
                              &kAbgrH709Constants, w, h);
    if (pack)
      return I420ToNV12(s, w, s+pixels, w/2, s+pixels*5/4, w/2,
                        d, stride, d+y_size, stride, w, h);
    if (split)
      return NV12ToI420(s, stride, s+y_size, stride, d, w, d+pixels, w/2,
                        d+pixels*5/4, w/2, w, h);
    if (half)
      return I420Scale(s, w, s+pixels, w/2, s+pixels*5/4, w/2, w, h,
                       d, w/2, d+pixels/4, w/4, d+pixels*5/16, w/4,
                       w/2, h/2, kFilterBilinear);
    auto y = temp.data(), uv = y + 640 * 360;
    if (NV12Scale(s, stride, s+y_size, stride, w, h, y, 640, uv, 640,
                  640, 360, kFilterBilinear)) return -1;
    return NV21ToARGBMatrix(y, 640, uv, 640, d, 640*4, &kYvuH709Constants, 640, 360);
  };
  for (int i = 0; i < 4; ++i) if (convert()) return 4;
  using Clock = std::chrono::steady_clock;
  auto start = Clock::now();
  for (unsigned long i = 0; i < frames; ++i) if (convert()) return 4;
  uint64_t ns = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - start).count();
  // references.py only supports little-endian targets.
  if (fwrite(&ns, sizeof(ns), 1, stdout) != 1 ||
      fwrite(dst.data(), 1, dst.size(), stdout) != dst.size()) return 5;
  return fflush(stdout) != 0;
}
