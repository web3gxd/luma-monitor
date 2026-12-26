#include <windows.h>
#include <wia.h>
#include <wrl/client.h>
#include <jni.h>
#include <cstdio>

using Microsoft::WRL::ComPtr;

namespace {

bool matchesCamera(const PROPVARIANT& id) {
    // The ZV-E10 in MTP mode (PID 0DE3) cannot service PC Remote commands.
    return id.vt == VT_BSTR && id.bstrVal &&
        FindStringOrdinal(FIND_FROMSTART, id.bstrVal, -1, L"VID_054C&PID_0D97", -1, TRUE) >= 0;
}

HRESULT findCamera(IWiaItemExtras** camera) {
    ComPtr<IWiaDevMgr> manager;
    HRESULT hr = CoCreateInstance(__uuidof(WiaDevMgr), nullptr, CLSCTX_LOCAL_SERVER, IID_PPV_ARGS(&manager));
    if (FAILED(hr)) return hr;
    ComPtr<IEnumWIA_DEV_INFO> devices;
    hr = manager->EnumDeviceInfo(WIA_DEVINFO_ENUM_LOCAL, &devices);
    if (FAILED(hr)) return hr;

    PROPSPEC keys[2]{};
    keys[0].ulKind = keys[1].ulKind = PRSPEC_PROPID;
    keys[0].propid = WIA_DIP_DEV_ID;
    keys[1].propid = WIA_DIP_PNP_ID;
    for (;;) {
        ComPtr<IWiaPropertyStorage> properties;
        ULONG count = 0;
        hr = devices->Next(1, &properties, &count);
        if (FAILED(hr)) return hr;
        if (!count) return S_FALSE;
        PROPVARIANT values[2]{};
        hr = properties->ReadMultiple(2, keys, values);
        const bool selected = SUCCEEDED(hr) && values[0].vt == VT_BSTR && values[0].bstrVal &&
            (matchesCamera(values[1]) || matchesCamera(values[0]));
        ComPtr<IWiaItem> root;
        if (selected) hr = manager->CreateDevice(values[0].bstrVal, &root);
        for (auto& value : values) PropVariantClear(&value);
        if (selected) return FAILED(hr) ? hr : root->QueryInterface(IID_PPV_ARGS(camera));
    }
}

void ioError(JNIEnv* env, const char* operation, HRESULT hr) {
    char message[100];
    std::snprintf(message, sizeof(message), "Windows WIA %s (0x%08lX)", operation, static_cast<DWORD>(hr));
    if (jclass type = env->FindClass("java/io/IOException")) env->ThrowNew(type, message);
}

}

extern "C" JNIEXPORT jlong JNICALL Java_dev_luma_monitor_WinUsb_openDevice(JNIEnv* env, jclass) {
    HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    if (FAILED(hr)) {
        ioError(env, "CoInitializeEx", hr);
        return 0;
    }
    IWiaItemExtras* camera = nullptr;
    hr = findCamera(&camera);
    if (!camera) CoUninitialize();
    if (FAILED(hr)) ioError(env, "open", hr);
    return reinterpret_cast<jlong>(camera);
}

extern "C" JNIEXPORT jint JNICALL Java_dev_luma_monitor_WinUsb_escape(
        JNIEnv* env, jclass, jlong device, jobject in, jint size, jobject out) {
    auto* camera = reinterpret_cast<IWiaItemExtras*>(device);
    auto* input = static_cast<BYTE*>(env->GetDirectBufferAddress(in));
    auto* output = static_cast<BYTE*>(env->GetDirectBufferAddress(out));
    const jlong capacity = env->GetDirectBufferCapacity(out);
    if (!camera || !input || !output || size < 38 || size > env->GetDirectBufferCapacity(in) ||
            capacity < 30 || capacity > INT_MAX) {
        ioError(env, "buffer", E_INVALIDARG);
        return 0;
    }
    // https://learn.microsoft.com/windows-hardware/drivers/image/vendor-extended-commands
    constexpr DWORD vendorCommand = 0x0100;
    DWORD received = 0;
    HRESULT hr = camera->Escape(vendorCommand, input, size, output, static_cast<DWORD>(capacity), &received);
    if (FAILED(hr)) ioError(env, "Escape", hr);
    return static_cast<jint>(received);
}

extern "C" JNIEXPORT void JNICALL Java_dev_luma_monitor_WinUsb_release(JNIEnv*, jclass, jlong device) {
    reinterpret_cast<IWiaItemExtras*>(device)->Release();
    CoUninitialize();
}
