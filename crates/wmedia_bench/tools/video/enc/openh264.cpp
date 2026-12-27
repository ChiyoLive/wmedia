// Standalone P2.6 comparison program. Never linked into the Rust workspace.
#include <wels/codec_api.h>
#include <charconv>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <cstdint>
#include <fstream>
#include <iostream>
#include <memory>
#include <string_view>
#include <vector>

static int positive(std::string_view text) {
    int value = 0;
    auto end = text.data() + text.size();
    auto parsed = std::from_chars(text.data(), end, value);
    return parsed.ec == std::errc{} && parsed.ptr == end && value > 0 ? value : 0;
}

int main(int argc, char **argv) {
    const bool study = argc == 14 && std::string_view(argv[8]) == "study";
    if (argc != 5 && argc != 8 && argc != 9 && !study) {
        std::cerr << "usage: ohbench INPUT.yuv HEIGHT BPS_OR_QP FRAMES [WIDTH FPS_NUM FPS_DEN "
                     "[auto|WORKERS|ip-abr|ip-qp|study PROFILE RC COMPLEXITY SLICES KEYINT]]\n";
        return 1;
    }
    const auto version = WelsGetCodecVersion();
    if (version.uMajor != 2 || version.uMinor != 7 || version.uRevision != 0) return 2;
    int h = positive(argv[2]), rate = positive(argv[3]), frames = positive(argv[4]);
    if (h < 64 || h > 2160 || h % 2 || !frames || !rate) return 3;
    if (argc == 5 && h != 720 && h != 1080) return 3;
    int w = argc >= 8 ? positive(argv[5]) : h * 16 / 9;
    int num = argc >= 8 ? positive(argv[6]) : 60;
    int den = argc >= 8 ? positive(argv[7]) : 1;
    const auto option = argc == 9 ? std::string_view(argv[8]) : std::string_view();
    // Keep the acceptance control fixed. Only the public comparison requests
    // other profiles, slice counts and complexity levels.
    const auto profile = study ? std::string_view(argv[9]) : "baseline";
    const auto rc_name = study ? std::string_view(argv[10]) : "abr";
    const auto complexity = study ? std::string_view(argv[11]) : "medium";
    if ((profile != "baseline" && profile != "high") ||
        (rc_name != "abr" && rc_name != "qp") ||
        (complexity != "low" && complexity != "medium" && complexity != "high")) return 3;
    const auto level = complexity == "low" ? LOW_COMPLEXITY :
                       complexity == "high" ? HIGH_COMPLEXITY : MEDIUM_COMPLEXITY;
    const auto profile_id = profile == "high" ? PRO_HIGH : PRO_BASELINE;
    const bool cqp = option == "ip-qp" || rc_name == "qp";
    const bool ip = cqp || option == "ip-abr";
    const bool automatic = option == "auto" || (study && positive(argv[12]) > 1);
    if (cqp && rate > 51) return 3;
    const int count = study ? positive(argv[12]) : ip ? 1 : (automatic || argc != 9 ? 4 : positive(option));
    if (count < 1 || count > 16 || count > (h + 15) / 16) return 3;
    const auto rc = cqp ? RC_OFF_MODE : RC_BITRATE_MODE;
    const auto slices = count == 1 ? SM_SINGLE_SLICE : SM_FIXEDSLCNUM_SLICE;
    if (!w || w > 4096 || w % 2 || !den || num < den || num > 60LL * den) return 3;
    // Keep the fixed-thread archive and matched I/P diagnostics reproducible.
    const unsigned keyint = study ? positive(argv[13]) : automatic ? static_cast<unsigned>(2LL * num / den) : 60;
    if (!keyint) return 3;
    float fps = static_cast<float>(static_cast<double>(num) / den);
    ISVCEncoder *raw = nullptr;
    if (WelsCreateSVCEncoder(&raw)) return 4;
    std::unique_ptr<ISVCEncoder, decltype(&WelsDestroySVCEncoder)> enc(raw, WelsDestroySVCEncoder);
    SEncParamExt p{};
    if (enc->GetDefaultParams(&p)) return 5;
    auto &l = p.sSpatialLayers[0];
    p.iUsageType = CAMERA_VIDEO_REAL_TIME;
    p.iComplexityMode = level;
    p.iPicWidth = l.iVideoWidth = w;
    p.iPicHeight = l.iVideoHeight = h;
    p.fMaxFrameRate = l.fFrameRate = fps;
    if (cqp) l.iDLayerQp = rate;
    else p.iTargetBitrate = l.iSpatialBitrate = rate;
    p.iRCMode = rc;
    p.uiIntraPeriod = keyint;
    p.iTemporalLayerNum = p.iSpatialLayerNum = p.iNumRefFrame = 1;
    p.iMultipleThreadIdc = automatic ? 0 : count;
    p.iEntropyCodingModeFlag = profile_id == PRO_HIGH;
    p.bEnableFrameSkip = p.bUseLoadBalancing = p.bEnableSceneChangeDetect = false;
    p.bEnableDenoise = p.bEnableLongTermReference = false;
    p.bEnableAdaptiveQuant = false;
    l.uiProfileIdc = profile_id;
    l.sSliceArgument.uiSliceMode = slices;
    l.sSliceArgument.uiSliceNum = count;
    if (enc->InitializeExt(&p)) return 6;
    SEncParamExt e{};
    if (enc->GetOption(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, &e)) return 7;
    auto &layer = e.sSpatialLayers[0];
    std::cerr << "v2.7.0 threads=" << e.iMultipleThreadIdc << " slices=" << layer.sSliceArgument.uiSliceNum
              << " keyint=" << e.uiIntraPeriod << " fps=" << e.fMaxFrameRate << " rate=" << e.iTargetBitrate
              << " refs=" << e.iNumRefFrame << " profile=" << layer.uiProfileIdc
              << " AQ=" << e.bEnableAdaptiveQuant << " skip=" << e.bEnableFrameSkip << '\n';
    if ((automatic ? e.iMultipleThreadIdc < 1 || e.iMultipleThreadIdc > count : e.iMultipleThreadIdc != count) ||
        layer.sSliceArgument.uiSliceNum != static_cast<unsigned>(count) ||
        layer.sSliceArgument.uiSliceMode != slices || e.iNumRefFrame != 1 ||
        e.iTemporalLayerNum != 1 || e.iSpatialLayerNum != 1 || e.bEnableFrameSkip ||
        e.iRCMode != rc || e.iComplexityMode != level ||
        e.iEntropyCodingModeFlag != (profile_id == PRO_HIGH) ||
        layer.uiProfileIdc != profile_id || e.uiIntraPeriod != keyint ||
        (cqp ? layer.iDLayerQp != rate : e.iTargetBitrate != rate) ||
        e.fMaxFrameRate != fps || layer.fFrameRate != fps ||
        e.iPicWidth != w || e.iPicHeight != h || e.bEnableAdaptiveQuant ||
        e.bUseLoadBalancing || e.bEnableSceneChangeDetect || e.iUsageType != CAMERA_VIDEO_REAL_TIME)
        return 8;
    // Use one bulk read per frame on MSVC as well as on POSIX.
    std::unique_ptr<std::FILE, decltype(&std::fclose)> src(std::fopen(argv[1], "rb"), std::fclose);
    if (!src) return 9;
    std::ofstream dst("stream.264", std::ios::binary), csv("latency.csv");
    csv << "frame,encode_ns,packet_bytes,pts,dts,idr\n";
    std::vector<unsigned char> buf(w*h*3/2);
    SSourcePicture pic{};
    pic.iPicWidth = pic.iStride[0] = w;
    pic.iPicHeight = h;
    pic.iStride[1] = pic.iStride[2] = w/2;
    pic.iColorFormat = videoFormatI420;
    pic.pData[0] = buf.data();
    pic.pData[1] = buf.data() + w*h;
    pic.pData[2] = pic.pData[1] + w*h/4;
    using namespace std::chrono;
    const bool events = std::getenv("WMEDIA_PACKET_EVENTS") != nullptr;
    for (int i = 0; i < frames; ++i) {
        if (std::fread(buf.data(), 1, buf.size(), src.get()) != buf.size()) return 9;
        // Compute milliseconds from the original frame index. Rounding an
        // interval first would accumulate drift at fractional frame rates.
        auto ticks = static_cast<std::int64_t>(i) * den;
        pic.uiTimeStamp = (ticks / num) * 1000 + (ticks % num) * 1000 / num;
        SFrameBSInfo out{};
        auto start = steady_clock::now();
        if (enc->EncodeFrame(&pic, &out)) return 10;
        auto ns = duration_cast<nanoseconds>(steady_clock::now()-start).count();
        if (events) std::fprintf(stderr, "packet %d\n", i);
        bool idr = out.eFrameType == videoFrameTypeIDR;
        if (out.eFrameType == videoFrameTypeSkip || idr != (i % keyint == 0) ||
            out.uiTimeStamp != pic.uiTimeStamp || out.iFrameSizeInBytes <= 0) return 11;
        int total = 0;
        for (int j = 0; j < out.iLayerNum; ++j) {
            auto &part = out.sLayerInfo[j];
            int size = 0;
            for (int k = 0; k < part.iNalCount; ++k) size += part.pNalLengthInByte[k];
            dst.write(reinterpret_cast<char *>(part.pBsBuf), size);
            total += size;
        }
        if (total != out.iFrameSizeInBytes) return 12;
        csv << i << ',' << ns << ',' << total << ',' << i << ',' << i << ',' << idr << '\n';
    }
    dst.close();
    csv.close();
    return !dst || !csv || enc->Uninitialize();
}
