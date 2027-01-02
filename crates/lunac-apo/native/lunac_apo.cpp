// Lunac Native Windows System Effects APO (sAPO) — Thin C++ COM Shell (`lunac-apo.dll`)
//
// 实现 Windows 官方 IAudioProcessingObject / IAudioProcessingObjectRT /
// IAudioProcessingObjectConfiguration / IAudioSystemEffects 接口，加载同目录下的
// Rust DSP 核心 `lunac_apo_dsp.dll`（零 CRT 冲突、缺失时安全直通）。
//
// CLSID: {7A9E4B2C-6D1F-4E8A-9C3B-1F5E8A2D4C90}

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <unknwn.h>
#include <mmreg.h>
#include <ks.h>
#include <ksmedia.h>
#include <audiomediatype.h>
#include <audioenginebaseapo.h>
#include <atomic>
#include <cstring>

// {7A9E4B2C-6D1F-4E8A-9C3B-1F5E8A2D4C90}
static const GUID CLSID_LunacTuningApo =
    { 0x7a9e4b2c, 0x6d1f, 0x4e8a, { 0x9c, 0x3b, 0x1f, 0x5e, 0x8a, 0x2d, 0x4c, 0x90 } };

static HMODULE g_module = nullptr;
static std::atomic<long> g_dll_refs{0};

// Rust `lunac_apo_dsp.dll` C-FFI 函数指针
using FnApoCreate  = void* (*)(UINT32 sample_rate, UINT32 channels);
using FnApoDestroy = void  (*)(void* handle);
using FnApoProcess = void  (*)(void* handle, float* data, UINT32 frames, UINT32 channels);

struct RustDspModule {
    HMODULE dll = nullptr;
    FnApoCreate create = nullptr;
    FnApoDestroy destroy = nullptr;
    FnApoProcess process = nullptr;

    void ensure_loaded() {
        if (dll) return;
        wchar_t path[MAX_PATH] = {};
        if (GetModuleFileNameW(g_module, path, MAX_PATH) == 0) return;
        wchar_t* slash = wcsrchr(path, L'\\');
        if (!slash) return;
        wcscpy_s(slash + 1, MAX_PATH - static_cast<size_t>((slash + 1) - path), L"lunac_apo_dsp.dll");
        HMODULE mod = LoadLibraryW(path);
        if (!mod) return;
        auto fn_create  = reinterpret_cast<FnApoCreate>(GetProcAddress(mod, "lunac_apo_create"));
        auto fn_destroy = reinterpret_cast<FnApoDestroy>(GetProcAddress(mod, "lunac_apo_destroy"));
        auto fn_process = reinterpret_cast<FnApoProcess>(GetProcAddress(mod, "lunac_apo_process_f32"));
        if (!fn_create || !fn_destroy || !fn_process) {
            FreeLibrary(mod);
            return;
        }
        create = fn_create;
        destroy = fn_destroy;
        process = fn_process;
        dll = mod;
    }
};

static RustDspModule g_rust_dsp;

class LunacTuningApo final
    : public IAudioProcessingObject
    , public IAudioProcessingObjectRT
    , public IAudioProcessingObjectConfiguration
    , public IAudioSystemEffects
{
    std::atomic<long> m_ref{1};
    bool m_locked = false;
    UINT32 m_sample_rate = 48000;
    UINT32 m_channels = 2;
    void* m_handle = nullptr;

public:
    LunacTuningApo() {
        g_dll_refs.fetch_add(1);
        g_rust_dsp.ensure_loaded();
    }

    ~LunacTuningApo() {
        if (m_handle && g_rust_dsp.destroy) {
            g_rust_dsp.destroy(m_handle);
            m_handle = nullptr;
        }
        g_dll_refs.fetch_sub(1);
    }

    // ── IUnknown ──────────────────────────────────────────────
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == __uuidof(IUnknown) || riid == __uuidof(IAudioProcessingObject)) {
            *ppv = static_cast<IAudioProcessingObject*>(this);
        } else if (riid == __uuidof(IAudioProcessingObjectRT)) {
            *ppv = static_cast<IAudioProcessingObjectRT*>(this);
        } else if (riid == __uuidof(IAudioProcessingObjectConfiguration)) {
            *ppv = static_cast<IAudioProcessingObjectConfiguration*>(this);
        } else if (riid == __uuidof(IAudioSystemEffects)) {
            *ppv = static_cast<IAudioSystemEffects*>(this);
        } else {
            *ppv = nullptr;
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
        return static_cast<ULONG>(m_ref.fetch_add(1) + 1);
    }

    ULONG STDMETHODCALLTYPE Release() override {
        long r = m_ref.fetch_sub(1) - 1;
        if (r == 0) {
            delete this;
            return 0;
        }
        return static_cast<ULONG>(r);
    }

    // ── IAudioProcessingObject ────────────────────────────────
    HRESULT STDMETHODCALLTYPE Reset() override {
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE GetLatency(HNSTIME* pTime) override {
        if (!pTime) return E_POINTER;
        *pTime = 0; // 纯时域 IIR 双二阶滤波：零额外算法延迟
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE GetRegistrationProperties(APO_REG_PROPERTIES** ppRegProps) override {
        if (!ppRegProps) return E_POINTER;
        auto* props = static_cast<APO_REG_PROPERTIES*>(CoTaskMemAlloc(sizeof(APO_REG_PROPERTIES)));
        if (!props) return E_OUTOFMEMORY;
        std::memset(props, 0, sizeof(APO_REG_PROPERTIES));
        props->clsid = CLSID_LunacTuningApo;
        props->Flags = static_cast<APO_FLAG>(APO_FLAG_INPLACE | APO_FLAG_SAMPLESPERFRAME_MUST_MATCH | APO_FLAG_FRAMESPERSECOND_MUST_MATCH | APO_FLAG_BITSPERSAMPLE_MUST_MATCH);
        wcscpy_s(props->szFriendlyName, L"Lunac Tuning Engine APO");
        wcscpy_s(props->szCopyrightInfo, L"Lunac Audio");
        props->u32MajorVersion = 1;
        props->u32MinorVersion = 0;
        props->u32MinInputConnections = 1;
        props->u32MaxInputConnections = 1;
        props->u32MinOutputConnections = 1;
        props->u32MaxOutputConnections = 1;
        props->u32MaxInstances = 0xFFFFFFFF;
        props->u32NumAPOInterfaces = 1;
        props->iidAPOInterfaceList[0] = __uuidof(IAudioSystemEffects);
        *ppRegProps = props;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE Initialize(UINT32 /*cbDataSize*/, BYTE* /*pbyData*/) override {
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE IsInputFormatSupported(
        IAudioMediaType* /*pOppositeFormat*/,
        IAudioMediaType* pRequestedInputFormat,
        IAudioMediaType** ppSupportedInputFormat) override
    {
        if (!pRequestedInputFormat || !ppSupportedInputFormat) return E_POINTER;
        const WAVEFORMATEX* wf = pRequestedInputFormat->GetAudioFormat();
        if (!wf || wf->nChannels < 1 || wf->nChannels > 16) {
            return APOERR_FORMAT_NOT_SUPPORTED;
        }
        bool is_float = (wf->wFormatTag == WAVE_FORMAT_IEEE_FLOAT);
        if (!is_float && wf->wFormatTag == WAVE_FORMAT_EXTENSIBLE &&
            wf->cbSize >= (sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX))) {
            const auto* wfe = reinterpret_cast<const WAVEFORMATEXTENSIBLE*>(wf);
            is_float = (wfe->SubFormat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
        }
        if (!is_float) {
            return APOERR_FORMAT_NOT_SUPPORTED;
        }
        pRequestedInputFormat->AddRef();
        *ppSupportedInputFormat = pRequestedInputFormat;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE IsOutputFormatSupported(
        IAudioMediaType* pOppositeFormat,
        IAudioMediaType* pRequestedOutputFormat,
        IAudioMediaType** ppSupportedOutputFormat) override
    {
        return IsInputFormatSupported(pOppositeFormat, pRequestedOutputFormat, ppSupportedOutputFormat);
    }

    HRESULT STDMETHODCALLTYPE GetInputChannelCount(UINT32* pu32ChannelCount) override {
        if (!pu32ChannelCount) return E_POINTER;
        *pu32ChannelCount = m_channels;
        return S_OK;
    }

    // ── IAudioProcessingObjectConfiguration ───────────────────
    HRESULT STDMETHODCALLTYPE LockForProcess(
        UINT32 u32NumInputConnections,
        APO_CONNECTION_DESCRIPTOR** ppInputConnections,
        UINT32 u32NumOutputConnections,
        APO_CONNECTION_DESCRIPTOR** ppOutputConnections) override
    {
        if (u32NumInputConnections != 1 || u32NumOutputConnections != 1 ||
            !ppInputConnections || !ppOutputConnections ||
            !ppInputConnections[0] || !ppOutputConnections[0]) {
            return E_INVALIDARG;
        }
        const WAVEFORMATEX* wf = ppInputConnections[0]->pFormat
            ? ppInputConnections[0]->pFormat->GetAudioFormat()
            : nullptr;
        if (wf && wf->nSamplesPerSec > 0 && wf->nChannels > 0) {
            m_sample_rate = wf->nSamplesPerSec;
            m_channels = wf->nChannels;
        }
        if (m_handle && g_rust_dsp.destroy) {
            g_rust_dsp.destroy(m_handle);
            m_handle = nullptr;
        }
        if (g_rust_dsp.create) {
            m_handle = g_rust_dsp.create(m_sample_rate, m_channels);
        }
        m_locked = true;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE UnlockForProcess() override {
        m_locked = false;
        if (m_handle && g_rust_dsp.destroy) {
            g_rust_dsp.destroy(m_handle);
            m_handle = nullptr;
        }
        return S_OK;
    }

    // ── IAudioProcessingObjectRT（实时热路径：零堆分配、零锁）──
    void STDMETHODCALLTYPE APOProcess(
        UINT32 u32NumInputConnections,
        APO_CONNECTION_PROPERTY** ppInputConnections,
        UINT32 u32NumOutputConnections,
        APO_CONNECTION_PROPERTY** ppOutputConnections) override
    {
        if (!m_locked || u32NumInputConnections < 1 || u32NumOutputConnections < 1) return;
        APO_CONNECTION_PROPERTY* in_prop = ppInputConnections[0];
        APO_CONNECTION_PROPERTY* out_prop = ppOutputConnections[0];
        if (!in_prop || !out_prop) return;

        out_prop->u32ValidFrameCount = in_prop->u32ValidFrameCount;
        out_prop->u32BufferFlags = in_prop->u32BufferFlags;

        if (in_prop->u32BufferFlags != BUFFER_VALID || in_prop->u32ValidFrameCount == 0) {
            return;
        }

        float* in_buf = reinterpret_cast<float*>(in_prop->pBuffer);
        float* out_buf = reinterpret_cast<float*>(out_prop->pBuffer);
        if (!in_buf || !out_buf) return;

        const size_t total_samples = static_cast<size_t>(in_prop->u32ValidFrameCount) * m_channels;
        if (out_buf != in_buf) {
            std::memcpy(out_buf, in_buf, total_samples * sizeof(float));
        }
        if (m_handle && g_rust_dsp.process) {
            g_rust_dsp.process(m_handle, out_buf, in_prop->u32ValidFrameCount, m_channels);
        }
    }

    UINT32 STDMETHODCALLTYPE CalcInputFrames(UINT32 u32OutputFrameCount) override {
        return u32OutputFrameCount;
    }

    UINT32 STDMETHODCALLTYPE CalcOutputFrames(UINT32 u32InputFrameCount) override {
        return u32InputFrameCount;
    }
};

class LunacApoFactory final : public IClassFactory {
    std::atomic<long> m_ref{1};
public:
    LunacApoFactory() { g_dll_refs.fetch_add(1); }
    ~LunacApoFactory() { g_dll_refs.fetch_sub(1); }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == __uuidof(IUnknown) || riid == __uuidof(IClassFactory)) {
            *ppv = static_cast<IClassFactory*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(m_ref.fetch_add(1) + 1); }
    ULONG STDMETHODCALLTYPE Release() override {
        long r = m_ref.fetch_sub(1) - 1;
        if (r == 0) { delete this; return 0; }
        return static_cast<ULONG>(r);
    }
    HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown* pOuter, REFIID riid, void** ppv) override {
        if (pOuter) return CLASS_E_NOAGGREGATION;
        auto* obj = new (std::nothrow) LunacTuningApo();
        if (!obj) return E_OUTOFMEMORY;
        HRESULT hr = obj->QueryInterface(riid, ppv);
        obj->Release();
        return hr;
    }
    HRESULT STDMETHODCALLTYPE LockServer(BOOL fLock) override {
        if (fLock) g_dll_refs.fetch_add(1);
        else g_dll_refs.fetch_sub(1);
        return S_OK;
    }
};

extern "C" BOOL WINAPI DllMain(HINSTANCE hinst, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        g_module = hinst;
        DisableThreadLibraryCalls(hinst);
    }
    return TRUE;
}

extern "C" HRESULT __stdcall DllCanUnloadNow() {
    return g_dll_refs.load() == 0 ? S_OK : S_FALSE;
}

extern "C" HRESULT __stdcall DllGetClassObject(REFCLSID rclsid, REFIID riid, LPVOID* ppv) {
    if (rclsid != CLSID_LunacTuningApo) return CLASS_E_CLASSNOTAVAILABLE;
    auto* factory = new (std::nothrow) LunacApoFactory();
    if (!factory) return E_OUTOFMEMORY;
    HRESULT hr = factory->QueryInterface(riid, ppv);
    factory->Release();
    return hr;
}
