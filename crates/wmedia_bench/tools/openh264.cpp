// Standalone P2.6 comparison program. Never linked into the Rust workspace.
#include <wels/codec_api.h>
#include <chrono>
#include <cstdio>
#include <string>
#include <fstream>
#include <iostream>
#include <memory>
#include <vector>

int main(int argc, char **argv) {
    if (argc != 5) {
        std::cerr << "usage: ohbench INPUT.yuv HEIGHT BPS FRAMES\n";
        return 1;
    }
    const auto version = WelsGetCodecVersion();
    if (version.uMajor != 2 || version.uMinor != 7 || version.uRevision != 0) return 2;
    int h = std::stoi(argv[2]), rate = std::stoi(argv[3]), frames = std::stoi(argv[4]);
    if ((h != 720 && h != 1080) || frames <= 0 || rate <= 0) return 3;
    int w = h * 16 / 9;
    ISVCEncoder *raw = nullptr;
    if (WelsCreateSVCEncoder(&raw)) return 4;
    std::unique_ptr<ISVCEncoder, decltype(&WelsDestroySVCEncoder)> enc(raw, WelsDestroySVCEncoder);
    SEncParamExt p{};
    if (enc->GetDefaultParams(&p)) return 5;
    auto &l = p.sSpatialLayers[0];
    p.iUsageType = CAMERA_VIDEO_REAL_TIME;
    p.iComplexityMode = MEDIUM_COMPLEXITY;
    p.iPicWidth = l.iVideoWidth = w;
    p.iPicHeight = l.iVideoHeight = h;
    p.fMaxFrameRate = l.fFrameRate = 60;
    p.iTargetBitrate = l.iSpatialBitrate = rate;
    p.iRCMode = RC_BITRATE_MODE;
    p.uiIntraPeriod = 60;
    p.iTemporalLayerNum = p.iSpatialLayerNum = p.iNumRefFrame = 1;
    p.iMultipleThreadIdc = 4;
    p.iEntropyCodingModeFlag = 0;
    p.bEnableFrameSkip = p.bUseLoadBalancing = p.bEnableSceneChangeDetect = false;
    p.bEnableDenoise = p.bEnableLongTermReference = false;
    p.bEnableAdaptiveQuant = false;
    l.uiProfileIdc = PRO_BASELINE;
    l.sSliceArgument.uiSliceMode = SM_FIXEDSLCNUM_SLICE;
    l.sSliceArgument.uiSliceNum = 4;
    if (enc->InitializeExt(&p)) return 6;
    SEncParamExt e{};
    if (enc->GetOption(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, &e)) return 7;
    auto &layer = e.sSpatialLayers[0];
    std::cerr << "v2.7.0 threads=" << e.iMultipleThreadIdc << " slices=" << layer.sSliceArgument.uiSliceNum
              << " fps=" << e.fMaxFrameRate << " rate=" << e.iTargetBitrate
              << " refs=" << e.iNumRefFrame << " profile=" << layer.uiProfileIdc
              << " AQ=" << e.bEnableAdaptiveQuant << " skip=" << e.bEnableFrameSkip << '\n';
    if (e.iMultipleThreadIdc != 4 || layer.sSliceArgument.uiSliceNum != 4 ||
        layer.sSliceArgument.uiSliceMode != SM_FIXEDSLCNUM_SLICE || e.iNumRefFrame != 1 ||
        e.iTemporalLayerNum != 1 || e.iSpatialLayerNum != 1 || e.bEnableFrameSkip ||
        e.iRCMode != RC_BITRATE_MODE || e.iComplexityMode != MEDIUM_COMPLEXITY ||
        e.iEntropyCodingModeFlag || layer.uiProfileIdc != PRO_BASELINE || e.uiIntraPeriod != 60 ||
        e.iTargetBitrate != rate || e.fMaxFrameRate != 60 || e.bEnableAdaptiveQuant ||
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
    for (int i = 0; i < frames; ++i) {
        if (std::fread(buf.data(), 1, buf.size(), src.get()) != buf.size()) return 9;
        pic.uiTimeStamp = i*1000LL/60;
        SFrameBSInfo out{};
        auto start = steady_clock::now();
        if (enc->EncodeFrame(&pic, &out)) return 10;
        auto ns = duration_cast<nanoseconds>(steady_clock::now()-start).count();
        bool idr = out.eFrameType == videoFrameTypeIDR;
        if (out.eFrameType == videoFrameTypeSkip || idr != (i%60 == 0) ||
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
