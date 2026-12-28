//! Slice S4b：Win32 原生动态加载 `sherpa-onnx-c-api.dll` 的 ZipVoice 克隆合成（纯 UTF-8）。
//!
//! 设计要点：
//!   · **零新增 Cargo 依赖** —— 只用 `kernel32` 的 `SetDllDirectoryW` / `LoadLibraryW` /
//!     `GetProcAddress` 三件套走动态加载，不链接任何 sherpa-onnx 的 C++ 静态库；
//!   · 全部 C ABI 结构体逐字对照 `sherpa-onnx v1.13.8` 的 `c-api.h`（`#[repr(C)]`）；
//!   · 引擎句柄按 `(dll, encoder, decoder, vocoder, tokens, data_dir, lexicon, num_threads)`
//!     缓存，切换模型时先 `SherpaOnnxDestroyOfflineTts` 再重建，避免反复加载 ONNX 会话；
//!   · 对外只暴露 [`synthesize_wav`]：纯 UTF-8 文本 + 参考音频 → 44 字节头 + PCM16 单声道 WAV。

use std::path::Path;

/// 用 `sherpa-onnx-c-api.dll` 直调 ZipVoice 零样本克隆，返回完整 WAV 字节流。
///
/// * `dll`：`sherpa-onnx-c-api.dll` 路径（其同目录的 `onnxruntime.dll` 等依赖会被自动解析）；
/// * `encoder` / `decoder` / `vocoder` / `tokens`：ZipVoice 模型文件；
/// * `data_dir` / `lexicon`：可选资源目录与词表（没有就传 `None`，对应 C 侧为 null）；
/// * `ref_samples` / `ref_sr` / `ref_text`：参考音频（单声道 f32）与参考文本；
/// * `text`：待合成的 UTF-8 文本；`speed` / `num_steps` / `num_threads`：推理参数。
///
/// 非 Windows 平台直接返回错误字符串（FFI 只为 Win32 实现）。
#[allow(clippy::too_many_arguments)]
pub fn synthesize_wav(
    dll: &Path,
    encoder: &Path,
    decoder: &Path,
    vocoder: &Path,
    tokens: &Path,
    data_dir: Option<&Path>,
    lexicon: Option<&Path>,
    ref_samples: &[f32],
    ref_sr: i32,
    ref_text: &str,
    text: &str,
    speed: f32,
    num_steps: i32,
    num_threads: i32,
) -> Result<Vec<u8>, String> {
    imp::synthesize_wav(
        dll,
        encoder,
        decoder,
        vocoder,
        tokens,
        data_dir,
        lexicon,
        ref_samples,
        ref_sr,
        ref_text,
        text,
        speed,
        num_steps,
        num_threads,
    )
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
mod imp {
    use std::path::Path;

    pub fn synthesize_wav(
        dll: &Path,
        encoder: &Path,
        decoder: &Path,
        vocoder: &Path,
        tokens: &Path,
        data_dir: Option<&Path>,
        lexicon: Option<&Path>,
        ref_samples: &[f32],
        ref_sr: i32,
        ref_text: &str,
        text: &str,
        speed: f32,
        num_steps: i32,
        num_threads: i32,
    ) -> Result<Vec<u8>, String> {
        let _ = (
            dll,
            encoder,
            decoder,
            vocoder,
            tokens,
            data_dir,
            lexicon,
            ref_samples,
            ref_sr,
            ref_text,
            text,
            speed,
            num_steps,
            num_threads,
        );
        Err("仅 Windows 支持 DLL 直调".to_string())
    }
}

#[cfg(windows)]
#[allow(dead_code)]
mod imp {
    use std::ffi::{c_char, c_void, CString};
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::{Mutex, OnceLock};

    // kernel32 的动态加载件：`kernel32` 由 std 已隐式链接，这里只声明符号。
    #[allow(non_snake_case)]
    #[link(name = "kernel32")]
    extern "system" {
        fn SetDllDirectoryW(lpPathName: *const u16) -> i32;
        fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
        fn GetProcAddress(hModule: *mut c_void, lpProcName: *const u8) -> *mut c_void;
        fn FreeLibrary(hModule: *mut c_void) -> i32;
    }

    // ---------------------------------------------------------------- C ABI 结构体
    // 以下顺序 / 字段类型逐字对照 `sherpa-onnx v1.13.8` 的 `c-api.h`，不可增删改序。

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsVitsModelConfig {
        model: *const c_char,
        lexicon: *const c_char,
        tokens: *const c_char,
        data_dir: *const c_char,
        noise_scale: f32,
        noise_scale_w: f32,
        length_scale: f32,
        dict_dir: *const c_char,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsMatchaModelConfig {
        acoustic_model: *const c_char,
        vocoder: *const c_char,
        lexicon: *const c_char,
        tokens: *const c_char,
        data_dir: *const c_char,
        noise_scale: f32,
        length_scale: f32,
        dict_dir: *const c_char,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsKokoroModelConfig {
        model: *const c_char,
        voices: *const c_char,
        tokens: *const c_char,
        data_dir: *const c_char,
        length_scale: f32,
        dict_dir: *const c_char,
        lexicon: *const c_char,
        lang: *const c_char,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsKittenModelConfig {
        model: *const c_char,
        voices: *const c_char,
        tokens: *const c_char,
        data_dir: *const c_char,
        length_scale: f32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsZipvoiceModelConfig {
        tokens: *const c_char,
        encoder: *const c_char,
        decoder: *const c_char,
        vocoder: *const c_char,
        data_dir: *const c_char,
        lexicon: *const c_char,
        feat_scale: f32,
        t_shift: f32,
        target_rms: f32,
        guidance_scale: f32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsPocketModelConfig {
        lm_flow: *const c_char,
        lm_main: *const c_char,
        encoder: *const c_char,
        decoder: *const c_char,
        text_conditioner: *const c_char,
        vocab_json: *const c_char,
        token_scores_json: *const c_char,
        voice_embedding_cache_capacity: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsSupertonicModelConfig {
        duration_predictor: *const c_char,
        text_encoder: *const c_char,
        vector_estimator: *const c_char,
        vocoder: *const c_char,
        tts_json: *const c_char,
        unicode_indexer: *const c_char,
        voice_style: *const c_char,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsModelConfig {
        vits: SherpaOnnxOfflineTtsVitsModelConfig,
        num_threads: i32,
        debug: i32,
        provider: *const c_char,
        matcha: SherpaOnnxOfflineTtsMatchaModelConfig,
        kokoro: SherpaOnnxOfflineTtsKokoroModelConfig,
        kitten: SherpaOnnxOfflineTtsKittenModelConfig,
        zipvoice: SherpaOnnxOfflineTtsZipvoiceModelConfig,
        pocket: SherpaOnnxOfflineTtsPocketModelConfig,
        supertonic: SherpaOnnxOfflineTtsSupertonicModelConfig,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxOfflineTtsConfig {
        model: SherpaOnnxOfflineTtsModelConfig,
        rule_fsts: *const c_char,
        max_num_sentences: i32,
        rule_fars: *const c_char,
        silence_scale: f32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxGenerationConfig {
        silence_scale: f32,
        speed: f32,
        sid: i32,
        reference_audio: *const f32,
        reference_audio_len: i32,
        reference_sample_rate: i32,
        reference_text: *const c_char,
        num_steps: i32,
        extra: *const c_char,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SherpaOnnxGeneratedAudio {
        samples: *const f32,
        n: i32,
        sample_rate: i32,
    }

    // ---------------------------------------------------------------- 导出函数指针

    type CreateOfflineTts =
        unsafe extern "system" fn(*const SherpaOnnxOfflineTtsConfig) -> *const c_void;
    type DestroyOfflineTts = unsafe extern "system" fn(*const c_void);
    type GenerateWithConfig = unsafe extern "system" fn(
        *const c_void,
        *const c_char,
        *const SherpaOnnxGenerationConfig,
        *const c_char,
        *mut c_void,
    ) -> *const SherpaOnnxGeneratedAudio;
    type DestroyGeneratedAudio = unsafe extern "system" fn(*const SherpaOnnxGeneratedAudio);

    type TtsEntrypoints = (
        CreateOfflineTts,
        DestroyOfflineTts,
        GenerateWithConfig,
        DestroyGeneratedAudio,
    );

    // ---------------------------------------------------------------- 引擎缓存

    /// 引擎缓存键：任一模型资产或线程数变化都要重建引擎。
    #[derive(Clone, PartialEq, Eq)]
    struct EngineKey {
        dll: PathBuf,
        encoder: PathBuf,
        decoder: PathBuf,
        vocoder: PathBuf,
        tokens: PathBuf,
        data_dir: Option<PathBuf>,
        lexicon: Option<PathBuf>,
        num_threads: i32,
    }

    struct CachedEngine {
        key: EngineKey,
        module: *mut c_void,
        tts: *const c_void,
        destroy_tts: DestroyOfflineTts,
        generate: GenerateWithConfig,
        destroy_audio: DestroyGeneratedAudio,
        /// 传给 C API 的字符串（模型路径 / provider）。C 侧在配置与合成期间可能持有这些
        /// 指针，因此和引擎同寿，直到 `Drop` 才释放。
        _keepalive: Vec<CString>,
    }

    // SAFETY：句柄本体不可并发调用，全部访问都被下方 `ENGINE` 互斥量串行化。
    unsafe impl Send for CachedEngine {}

    impl Drop for CachedEngine {
        fn drop(&mut self) {
            // SAFETY：先销毁 TTS（连同其 C++ 线程池），再卸载 DLL，顺序不能反。
            unsafe {
                (self.destroy_tts)(self.tts);
                let _ = FreeLibrary(self.module);
            }
        }
    }

    static ENGINE: OnceLock<Mutex<Option<CachedEngine>>> = OnceLock::new();

    #[allow(clippy::too_many_arguments)]
    pub fn synthesize_wav(
        dll: &Path,
        encoder: &Path,
        decoder: &Path,
        vocoder: &Path,
        tokens: &Path,
        data_dir: Option<&Path>,
        lexicon: Option<&Path>,
        ref_samples: &[f32],
        ref_sr: i32,
        ref_text: &str,
        text: &str,
        speed: f32,
        num_steps: i32,
        num_threads: i32,
    ) -> Result<Vec<u8>, String> {
        let key = EngineKey {
            dll: dll.to_path_buf(),
            encoder: encoder.to_path_buf(),
            decoder: decoder.to_path_buf(),
            vocoder: vocoder.to_path_buf(),
            tokens: tokens.to_path_buf(),
            data_dir: data_dir.map(Path::to_path_buf),
            lexicon: lexicon.map(Path::to_path_buf),
            num_threads: num_threads.max(1),
        };

        let cell = ENGINE.get_or_init(|| Mutex::new(None));
        let mut slot = cell
            .lock()
            .map_err(|_| "ZipVoice 引擎缓存锁已中毒".to_string())?;

        let hit = slot
            .as_ref()
            .is_some_and(|engine| engine.key == key);
        if !hit {
            // 切换模型：先 drop 旧引擎（内部会调 DestroyOfflineTts + FreeLibrary）。
            *slot = None;
            *slot = Some(CachedEngine::create(&key)?);
        }

        let engine = slot
            .as_ref()
            .ok_or_else(|| "ZipVoice 引擎未就绪".to_string())?;
        engine.synthesize(ref_samples, ref_sr, ref_text, text, speed, num_steps)
    }

    impl CachedEngine {
        fn create(key: &EngineKey) -> Result<Self, String> {
            let (config, keepalive) = build_config(key)?;
            let module = load_module(&key.dll)?;

            let (create_tts, destroy_tts, generate, destroy_audio) = match resolve_symbols(module)
            {
                Ok(found) => found,
                Err(err) => {
                    // SAFETY：模块刚加载，还没有引擎持有它的代码。
                    unsafe {
                        let _ = FreeLibrary(module);
                    }
                    return Err(err);
                }
            };

            // SAFETY：`config` 里的指针都指向 `keepalive` 拥有的堆缓冲区，
            // 直到函数末尾（并随引擎一起存活）都不会释放。
            let tts = unsafe { create_tts(&config) };
            if tts.is_null() {
                // SAFETY：同上，模块尚未被任何引擎引用。
                unsafe {
                    let _ = FreeLibrary(module);
                }
                return Err(format!(
                    "创建 sherpa-onnx ZipVoice 引擎失败（模型文件不完整或不可读）：{}",
                    key.tokens.display()
                ));
            }

            Ok(Self {
                key: key.clone(),
                module,
                tts,
                destroy_tts,
                generate,
                destroy_audio,
                _keepalive: keepalive,
            })
        }

        fn synthesize(
            &self,
            ref_samples: &[f32],
            ref_sr: i32,
            ref_text: &str,
            text: &str,
            speed: f32,
            num_steps: i32,
        ) -> Result<Vec<u8>, String> {
            let text_c = CString::new(text).map_err(|_| "合成文本含 NUL 字节".to_string())?;
            let ref_text_c =
                CString::new(ref_text).map_err(|_| "参考文本含 NUL 字节".to_string())?;

            let gen_config = SherpaOnnxGenerationConfig {
                silence_scale: 0.2,
                speed,
                sid: 0,
                reference_audio: if ref_samples.is_empty() {
                    ptr::null()
                } else {
                    ref_samples.as_ptr()
                },
                reference_audio_len: ref_samples.len() as i32,
                reference_sample_rate: ref_sr,
                reference_text: ref_text_c.as_ptr(),
                num_steps,
                extra: ptr::null(),
            };

            // SAFETY：引擎句柄在缓存锁内独占；`text_c` / `ref_text_c` / `gen_config`
            // 在调用期间存活；回调传 null 即同步返回。
            let audio = unsafe {
                (self.generate)(
                    self.tts,
                    text_c.as_ptr(),
                    &gen_config,
                    ptr::null(),
                    ptr::null_mut(),
                )
            };
            if audio.is_null() {
                return Err("ZipVoice 合成返回空结果（参考音频或文本异常）".to_string());
            }

            // SAFETY：`audio` 由 C API 分配，读完 `samples[..n]` 后立刻销毁。
            unsafe {
                let raw = &*audio;
                let count = raw.n.max(0) as usize;
                let samples: &[f32] = if raw.samples.is_null() || count == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(raw.samples, count)
                };
                let wav = if samples.is_empty() {
                    Err("ZipVoice 合成结果为空".to_string())
                } else {
                    Ok(encode_wav(samples, raw.sample_rate))
                };
                (self.destroy_audio)(audio);
                wav
            }
        }
    }

    // ---------------------------------------------------------------- 配置 / 加载

    /// 组装 `SherpaOnnxOfflineTtsConfig`，并把所有 `CString` 交给调用方保活。
    fn build_config(key: &EngineKey) -> Result<(SherpaOnnxOfflineTtsConfig, Vec<CString>), String> {
        let tokens_c = path_cstring(&key.tokens)?;
        let encoder_c = path_cstring(&key.encoder)?;
        let decoder_c = path_cstring(&key.decoder)?;
        let vocoder_c = path_cstring(&key.vocoder)?;
        let data_dir_c = match key.data_dir.as_deref() {
            Some(path) => Some(path_cstring(path)?),
            None => None,
        };
        let lexicon_c = match key.lexicon.as_deref() {
            Some(path) => Some(path_cstring(path)?),
            None => None,
        };
        let provider_c = CString::new("cpu").map_err(|_| "provider 字符串非法".to_string())?;

        let data_dir_ptr = data_dir_c
            .as_ref()
            .map_or(ptr::null(), |text| text.as_ptr());
        let lexicon_ptr = lexicon_c.as_ref().map_or(ptr::null(), |text| text.as_ptr());

        let zipvoice = SherpaOnnxOfflineTtsZipvoiceModelConfig {
            tokens: tokens_c.as_ptr(),
            encoder: encoder_c.as_ptr(),
            decoder: decoder_c.as_ptr(),
            vocoder: vocoder_c.as_ptr(),
            data_dir: data_dir_ptr,
            lexicon: lexicon_ptr,
            feat_scale: 0.1,
            t_shift: 0.5,
            target_rms: 0.1,
            guidance_scale: 1.0,
        };

        let config = SherpaOnnxOfflineTtsConfig {
            model: SherpaOnnxOfflineTtsModelConfig {
                num_threads: key.num_threads.max(1),
                debug: 0,
                provider: provider_c.as_ptr(),
                zipvoice,
                ..Default::default()
            },
            rule_fsts: ptr::null(),
            max_num_sentences: 1,
            rule_fars: ptr::null(),
            silence_scale: 0.2,
        };

        // 指针已取好；`CString` 的堆缓冲区不随结构体移动而变，搬进 keepalive 即可。
        let mut keepalive = vec![tokens_c, encoder_c, decoder_c, vocoder_c, provider_c];
        if let Some(text) = data_dir_c {
            keepalive.push(text);
        }
        if let Some(text) = lexicon_c {
            keepalive.push(text);
        }
        Ok((config, keepalive))
    }

    /// 动态加载 DLL；先把它所在目录顶到搜索序最前（同目录的 `onnxruntime.dll` 等依赖），
    /// 加载完立刻恢复系统默认搜索目录。
    fn load_module(dll: &Path) -> Result<*mut c_void, String> {
        let dir_wide = dll
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(wide);

        // SAFETY：两个宽字符串都以 NUL 结尾且在调用的语句内保持存活。
        let module = unsafe {
            if let Some(dir) = dir_wide.as_ref() {
                SetDllDirectoryW(dir.as_ptr());
            }
            let path_wide = wide(dll);
            let handle = LoadLibraryW(path_wide.as_ptr());
            if dir_wide.is_some() {
                SetDllDirectoryW(ptr::null());
            }
            handle
        };

        if module.is_null() {
            return Err(format!(
                "无法加载 sherpa-onnx C API 动态库：{}",
                dll.display()
            ));
        }
        Ok(module)
    }

    fn resolve_symbols(module: *mut c_void) -> Result<TtsEntrypoints, String> {
        macro_rules! need {
            ($name:expr, $ty:ty) => {{
                let raw = symbol(module, $name)
                    .ok_or_else(|| format!("动态库缺少导出符号：{}", $name))?;
                // SAFETY：`GetProcAddress` 返回的就是该名字的函数地址，
                // 实际签名已逐个对照 `c-api.h`（见上方类型别名）。
                unsafe { std::mem::transmute::<*const c_void, $ty>(raw) }
            }};
        }

        Ok((
            need!("SherpaOnnxCreateOfflineTts", CreateOfflineTts),
            need!("SherpaOnnxDestroyOfflineTts", DestroyOfflineTts),
            need!(
                "SherpaOnnxOfflineTtsGenerateWithConfig",
                GenerateWithConfig
            ),
            need!(
                "SherpaOnnxDestroyOfflineTtsGeneratedAudio",
                DestroyGeneratedAudio
            ),
        ))
    }

    fn symbol(module: *mut c_void, name: &str) -> Option<*const c_void> {
        let c_name = CString::new(name).ok()?;
        // SAFETY：`module` 是 `LoadLibraryW` 返回的有效句柄，`c_name` 以 NUL 结尾。
        let proc = unsafe { GetProcAddress(module, c_name.as_ptr() as *const u8) };
        if proc.is_null() {
            None
        } else {
            Some(proc as *const c_void)
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        let mut out: Vec<u16> = path.as_os_str().encode_wide().collect();
        out.push(0);
        out
    }

    fn path_cstring(path: &Path) -> Result<CString, String> {
        // 宁可明确报错，也不把非 UTF-8 路径悄悄替换成 U+FFFD 再交给 C 侧。
        let text = path
            .to_str()
            .ok_or_else(|| format!("路径不是有效 UTF-8：{}", path.display()))?;
        CString::new(text.as_bytes())
            .map_err(|_| format!("路径含 NUL 字节：{}", path.display()))
    }

    // ---------------------------------------------------------------- WAV 编码

    /// 标准 44 字节 RIFF 头 + PCM 16-bit 单声道数据。
    fn encode_wav(samples: &[f32], sample_rate: i32) -> Vec<u8> {
        let rate = if sample_rate > 0 {
            sample_rate as u32
        } else {
            24_000
        };
        let data_len = (samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);

        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36u32.wrapping_add(data_len)).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes()); // fmt 块长度
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // 单声道
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate.wrapping_mul(2)).to_le_bytes()); // 字节率
        out.extend_from_slice(&2u16.to_le_bytes()); // 块对齐
        out.extend_from_slice(&16u16.to_le_bytes()); // 位深
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());

        for sample in samples {
            let clamped = sample.clamp(-1.0, 1.0);
            let pcm = (clamped * 32767.0).round() as i16;
            out.extend_from_slice(&pcm.to_le_bytes());
        }
        out
    }
}
