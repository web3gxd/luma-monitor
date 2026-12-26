#include <windows.h>
#include <wincodec.h>
#include <wrl/client.h>
#include <jni.h>
#include <memory>

using Microsoft::WRL::ComPtr;

namespace {

// Decode the actual JPEG, never an embedded or shell-cached thumbnail.
bool scaledJpeg(const wchar_t* path, UINT width, UINT height, BYTE* bgr) {
    ComPtr<IWICImagingFactory> factory;
    ComPtr<IWICStream> input;
    ComPtr<IWICBitmapDecoder> jpeg;
    ComPtr<IWICBitmapFrameDecode> frame;
    ComPtr<IWICBitmapScaler> scaler;
    ComPtr<IWICBitmapSource> source;
    return SUCCEEDED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER,
                                      IID_PPV_ARGS(&factory))) &&
        SUCCEEDED(factory->CreateStream(&input)) &&
        SUCCEEDED(input->InitializeFromFilename(path, GENERIC_READ)) &&
        SUCCEEDED(CoCreateInstance(CLSID_WICJpegDecoder, nullptr, CLSCTX_INPROC_SERVER,
                                   IID_PPV_ARGS(&jpeg))) &&
        SUCCEEDED(jpeg->Initialize(input.Get(), WICDecodeMetadataCacheOnDemand)) &&
        SUCCEEDED(jpeg->GetFrame(0, &frame)) &&
        SUCCEEDED(factory->CreateBitmapScaler(&scaler)) &&
        SUCCEEDED(scaler->Initialize(frame.Get(), width, height, WICBitmapInterpolationModeFant)) &&
        SUCCEEDED(WICConvertBitmapSource(GUID_WICPixelFormat24bppBGR, scaler.Get(), &source)) &&
        SUCCEEDED(source->CopyPixels(nullptr, width * 3, width * height * 3, bgr));
}

}

extern "C" JNIEXPORT jboolean JNICALL Java_dev_luma_monitor_Thumbnail_scale(
        JNIEnv* env, jclass, jstring file, jint width, jint height, jbyteArray output) {
    if (!file || !output || width < 1 || height < 1 || width > 180 || height > 180) return JNI_FALSE;
    const jsize length = env->GetStringLength(file);
    const int size = width * height * 3;
    if (length <= 0 || length >= MAX_PATH || env->GetArrayLength(output) != size) return JNI_FALSE;
    wchar_t path[MAX_PATH]{};
    env->GetStringRegion(file, 0, length, reinterpret_cast<jchar*>(path));
    if (env->ExceptionCheck()) return JNI_FALSE;
    // Do not pin the Java heap while accessing the file.
    std::unique_ptr<BYTE[]> bytes(new (std::nothrow) BYTE[size]);
    if (!bytes || FAILED(CoInitializeEx(nullptr, COINIT_MULTITHREADED))) return JNI_FALSE;
    const bool ok = scaledJpeg(path, width, height, bytes.get());
    CoUninitialize();
    if (ok) env->SetByteArrayRegion(output, 0, size, reinterpret_cast<const jbyte*>(bytes.get()));
    return ok ? JNI_TRUE : JNI_FALSE;
}
