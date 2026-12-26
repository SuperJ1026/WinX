//! 真实音频频谱分析：WASAPI 系统回环采集 + FFT。
//!
//! 独立线程捕获默认扬声器（渲染端点）正在播放的混音（WASAPI loopback），
//! 单声道化后以 2048 点 Blackman-Harris 窗做 FFT，映射为 16 段对数频段电平，
//! 通过无锁原子数组发布给 UI 线程；界面上的音频跳动条完全由这份真实频谱驱动。
//!
//! 设计要点：
//! - 只读取系统音频输出，不弹出录音提示、不占用麦克风（回环捕获渲染流）；
//! - 设备切换/默认端点变化/设备失效时自动重建捕获会话；
//! - 无音频输出（静音或暂停）时发布全 0，界面自然回落到静止基线；
//! - 频谱分析线程与媒体工作线程、UI 线程解耦，UI 只做原子读取。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{IUnknown, GUID, PWSTR};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

/// 频谱柱数量（与界面右侧可视化条数一致）。
pub const SPECTRUM_BANDS: usize = 16;

/// FFT 点数：48 kHz 下约 43 ms 窗口，频率分辨率约 23 Hz。
const FFT_SIZE: usize = 2048;
/// 频谱刷新周期（约 30 Hz）。
const ANALYSIS_INTERVAL: Duration = Duration::from_millis(33);
/// 超过该时长未收到任何音频包即视为静音，清零环形缓冲。
const SILENCE_TIMEOUT: Duration = Duration::from_millis(120);
/// 无数据时的轮询休眠。
const POLL_SLEEP: Duration = Duration::from_millis(8);
/// 捕获会话失败后的重连间隔。
const RETRY_DELAY: Duration = Duration::from_millis(800);
/// 默认输出设备检查间隔（检测用户切换扬声器/耳机）。
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// 频段频率范围：低频到高频对数分布。
const BAND_MIN_HZ: f32 = 45.0;
const BAND_MAX_HZ: f32 = 16_000.0;
/// 分贝映射范围：低于下限视为静音，高于上限视为满幅。
const LEVEL_MIN_DB: f32 = -58.0;
const LEVEL_MAX_DB: f32 = -2.0;
/// 小于该幅值的信号视为底噪（约 -66 dBFS）。
const NOISE_GATE_AMP: f32 = 0.0005;

const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

/// 黑曼窗相干增益（N 点求和 / N），用于将 FFT 幅值还原为正弦振幅。
const BLACKMAN_HARRIS_COHERENT_GAIN: f32 = 0.35875;

/// 分析线程与 UI 线程共享的频谱状态（不包含线程句柄，避免 Arc 循环引用）。
struct SpectrumShared {
    bands: [AtomicU32; SPECTRUM_BANDS],
    stop: AtomicBool,
    /// 是否需要采集（灵动岛不可见 / 暂停 / 关闭频谱时置 false，暂停 WASAPI 回环会话省电）。
    active: AtomicBool,
}

impl SpectrumShared {
    fn new() -> Self {
        Self {
            bands: std::array::from_fn(|_| AtomicU32::new(0)),
            stop: AtomicBool::new(false),
            active: AtomicBool::new(false),
        }
    }

    /// 读取当前 16 段频谱电平（0..=1）。
    fn snapshot(&self) -> [f32; SPECTRUM_BANDS] {
        std::array::from_fn(|index| {
            f32::from_bits(self.bands[index].load(Ordering::Relaxed)).clamp(0.0, 1.0)
        })
    }

    fn publish(&self, bands: [f32; SPECTRUM_BANDS]) {
        for (slot, value) in self.bands.iter().zip(bands) {
            slot.store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }
}

/// 共享频谱控制器：持有分析线程句柄，Drop 时通知线程退出并回收。
pub struct AudioVisualizer {
    shared: Arc<SpectrumShared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl AudioVisualizer {
    /// 启动回环采集与频谱分析线程；即使当前无音频设备也会持续重试。
    pub fn start() -> Arc<Self> {
        let shared = Arc::new(SpectrumShared::new());
        let worker = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("winx-audio-spectrum".to_string())
            .spawn(move || capture_thread(&worker))
            .ok();
        Arc::new(Self {
            shared,
            thread: Mutex::new(thread),
        })
    }

    /// 读取当前 16 段频谱电平（0..=1）。
    pub fn snapshot(&self) -> [f32; SPECTRUM_BANDS] {
        self.shared.snapshot()
    }

    /// 开启/暂停采集线程：关闭时释放 WASAPI 回环会话并发布全 0，重新开启后自动恢复。
    pub fn set_active(&self, active: bool) {
        self.shared.active.store(active, Ordering::Relaxed);
        if !active {
            self.shared.publish([0.0; SPECTRUM_BANDS]);
        }
    }
}

impl Drop for AudioVisualizer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        let thread = self.thread.lock().ok().and_then(|mut slot| slot.take());
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleFormat {
    F32,
    I16,
    I24,
    I32,
}

#[derive(Clone, Copy, Debug)]
struct MixFormat {
    channels: usize,
    sample_rate: u32,
    block_align: usize,
    bytes_per_sample: usize,
    format: SampleFormat,
}

impl MixFormat {
    fn bytes_per_frame(&self) -> usize {
        self.block_align.max(self.channels * self.bytes_per_sample)
    }
}

fn capture_thread(shared: &SpectrumShared) {
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().is_ok() };
    let mut logged_failure = false;
    while !shared.stop.load(Ordering::Relaxed) {
        if !shared.active.load(Ordering::Relaxed) {
            shared.publish([0.0; SPECTRUM_BANDS]);
            sleep_interruptible(ANALYSIS_INTERVAL, &shared.stop);
            continue;
        }
        match capture_session(shared) {
            Ok(()) => {
                // 设备切换：短暂等待后重建会话；若因暂停/隐藏而退出，直接进入空闲循环。
                if shared.active.load(Ordering::Relaxed) {
                    sleep_interruptible(RETRY_DELAY, &shared.stop);
                }
            }
            Err(error) => {
                if !logged_failure {
                    logged_failure = true;
                    eprintln!("[winx] 音频频谱采集暂不可用（将自动重试）：{error}");
                }
                shared.publish([0.0; SPECTRUM_BANDS]);
                sleep_interruptible(RETRY_DELAY, &shared.stop);
            }
        }
    }
    if com_initialized {
        unsafe {
            CoUninitialize();
        }
    }
}

fn sleep_interruptible(duration: Duration, stop: &AtomicBool) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        thread::sleep(POLL_SLEEP);
    }
}

fn capture_session(shared: &SpectrumShared) -> Result<(), String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)
                .map_err(|error| format!("创建音频设备枚举器失败：{error}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|error| format!("获取默认输出设备失败：{error}"))?;
        let device_id = device_id_string(&device);
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|error| format!("激活音频客户端失败：{error}"))?;

        let format_ptr = client
            .GetMixFormat()
            .map_err(|error| format!("读取混音格式失败：{error}"))?;
        if format_ptr.is_null() {
            return Err("读取混音格式失败：返回空指针".to_string());
        }
        let mix_format = parse_mix_format(format_ptr);
        let init_result = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            1_000_000, // 100ms 环形缓冲
            0,
            format_ptr,
            None,
        );
        CoTaskMemFree(Some(format_ptr as *const c_void));
        let mix_format = mix_format?;
        init_result.map_err(|error| format!("初始化回环捕获失败：{error}"))?;

        let capture: IAudioCaptureClient = client
            .GetService()
            .map_err(|error| format!("获取音频捕获服务失败：{error}"))?;
        client
            .Start()
            .map_err(|error| format!("启动回环捕获失败：{error}"))?;

        let result = capture_loop(
            shared,
            &enumerator,
            &capture,
            &mix_format,
            device_id.as_deref(),
        );
        let _ = client.Stop();
        result
    }
}

pub(super) unsafe fn device_id_string(device: &IMMDevice) -> Option<String> {
    let id: PWSTR = device.GetId().ok()?;
    if id.0.is_null() {
        return None;
    }
    let mut length = 0usize;
    while unsafe { *id.0.add(length) } != 0 {
        length += 1;
    }
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(id.0, length) });
    CoTaskMemFree(Some(id.0 as *const c_void));
    Some(text)
}

unsafe fn default_device_id(enumerator: &IMMDeviceEnumerator) -> Option<String> {
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
    unsafe { device_id_string(&device) }
}

unsafe fn parse_mix_format(ptr: *mut WAVEFORMATEX) -> Result<MixFormat, String> {
    let base = unsafe { std::ptr::read_unaligned(ptr) };
    let channels = base.nChannels.max(1) as usize;
    let sample_rate = base.nSamplesPerSec.max(1);
    let block_align = base.nBlockAlign.max(1) as usize;
    let bits = base.wBitsPerSample as usize;
    let tag = base.wFormatTag;
    let mut is_float = tag == WAVE_FORMAT_IEEE_FLOAT_TAG;
    let mut is_pcm = tag == WAVE_FORMAT_PCM_TAG;
    if tag == WAVE_FORMAT_EXTENSIBLE_TAG && base.cbSize >= 22 {
        let ext = unsafe { std::ptr::read_unaligned(ptr as *const WAVEFORMATEXTENSIBLE) };
        let sub_format = unsafe { std::ptr::read_unaligned(std::ptr::addr_of!(ext.SubFormat)) };
        is_float = sub_format == SUBTYPE_IEEE_FLOAT;
        is_pcm = sub_format == SUBTYPE_PCM;
    }
    let bytes_per_sample = (bits / 8).max(1);
    let format = if is_float && bits == 32 {
        SampleFormat::F32
    } else if is_pcm && bits == 16 {
        SampleFormat::I16
    } else if is_pcm && bits == 24 {
        SampleFormat::I24
    } else if is_pcm && bits == 32 {
        SampleFormat::I32
    } else {
        return Err(format!(
            "不支持的音频混音格式：tag=0x{tag:04X}, bits={bits}"
        ));
    };
    Ok(MixFormat {
        channels,
        sample_rate,
        block_align,
        bytes_per_sample,
        format,
    })
}

unsafe fn capture_loop(
    shared: &SpectrumShared,
    enumerator: &IMMDeviceEnumerator,
    capture: &IAudioCaptureClient,
    format: &MixFormat,
    initial_device_id: Option<&str>,
) -> Result<(), String> {
    let mut ring = [0f32; FFT_SIZE];
    let mut write_pos = 0usize;
    let mut analyzer = SpectrumAnalyzer::new();
    let mut ordered = [0f32; FFT_SIZE];
    let mut next_analysis = Instant::now() + ANALYSIS_INTERVAL;
    let mut last_audio = Instant::now();
    let mut last_device_check = Instant::now();

    while !shared.stop.load(Ordering::Relaxed) && shared.active.load(Ordering::Relaxed) {
        let mut packet_size = unsafe { capture.GetNextPacketSize() }
            .map_err(|error| format!("读取回环数据包失败：{error}"))?;
        let mut got_packet = false;
        while packet_size > 0 {
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            unsafe {
                capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .map_err(|error| format!("获取回环缓冲失败：{error}"))?
            };
            let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            if frames > 0 {
                if silent || data.is_null() {
                    push_silence(&mut ring, &mut write_pos, frames as usize);
                } else {
                    unsafe {
                        push_frames(&mut ring, &mut write_pos, data, frames as usize, format)
                    };
                    last_audio = Instant::now();
                }
                got_packet = true;
            }
            unsafe {
                capture
                    .ReleaseBuffer(frames)
                    .map_err(|error| format!("释放回环缓冲失败：{error}"))?;
            }
            packet_size = unsafe { capture.GetNextPacketSize() }
                .map_err(|error| format!("读取回环数据包失败：{error}"))?;
        }

        let now = Instant::now();
        if now >= next_analysis {
            if now.saturating_duration_since(last_audio) > SILENCE_TIMEOUT {
                ring.fill(0.0);
            }
            for (index, sample) in ordered.iter_mut().enumerate() {
                *sample = ring[(write_pos + index) % FFT_SIZE];
            }
            shared.publish(analyzer.analyze(&ordered, format.sample_rate));
            next_analysis = now + ANALYSIS_INTERVAL;
        }

        if now.saturating_duration_since(last_device_check) >= DEVICE_CHECK_INTERVAL {
            last_device_check = now;
            let current = unsafe { default_device_id(enumerator) };
            if current.as_deref() != initial_device_id {
                // 用户切换了默认扬声器/耳机：重建回环捕获会话。
                return Ok(());
            }
        }

        if !got_packet {
            thread::sleep(POLL_SLEEP);
        }
    }
    Ok(())
}

fn push_silence(ring: &mut [f32; FFT_SIZE], write_pos: &mut usize, frames: usize) {
    if frames >= FFT_SIZE {
        ring.fill(0.0);
        *write_pos = 0;
        return;
    }
    for _ in 0..frames {
        ring[*write_pos] = 0.0;
        *write_pos = (*write_pos + 1) % FFT_SIZE;
    }
}

unsafe fn push_frames(
    ring: &mut [f32; FFT_SIZE],
    write_pos: &mut usize,
    data: *const u8,
    frames: usize,
    format: &MixFormat,
) {
    let stride = format.bytes_per_frame();
    let channels = format.channels;
    let bytes_per_sample = format.bytes_per_sample;
    for frame in 0..frames {
        let base = unsafe { data.add(frame * stride) };
        let mut sum = 0.0f32;
        for channel in 0..channels {
            let sample_ptr = unsafe { base.add(channel * bytes_per_sample) };
            let value = unsafe {
                match format.format {
                    SampleFormat::F32 => (sample_ptr as *const f32).read_unaligned(),
                    SampleFormat::I16 => {
                        (sample_ptr as *const i16).read_unaligned() as f32 / 32_768.0
                    }
                    SampleFormat::I24 => {
                        let b0 = *sample_ptr as i32;
                        let b1 = *sample_ptr.add(1) as i32;
                        let b2 = *sample_ptr.add(2) as i32;
                        let raw = b0 | (b1 << 8) | (b2 << 16);
                        let signed = (raw << 8) >> 8;
                        signed as f32 / 8_388_608.0
                    }
                    SampleFormat::I32 => {
                        (sample_ptr as *const i32).read_unaligned() as f32 / 2_147_483_648.0
                    }
                }
            };
            sum += value;
        }
        ring[*write_pos] = sum / channels as f32;
        *write_pos = (*write_pos + 1) % FFT_SIZE;
    }
}

/// 频谱分析器：复用的 FFT 缓冲与 Blackman-Harris 窗，避免分析热路径分配。
struct SpectrumAnalyzer {
    window: [f32; FFT_SIZE],
    re: [f32; FFT_SIZE],
    im: [f32; FFT_SIZE],
}

impl SpectrumAnalyzer {
    fn new() -> Self {
        let mut window = [0f32; FFT_SIZE];
        let denominator = (FFT_SIZE - 1) as f32;
        for (index, value) in window.iter_mut().enumerate() {
            let phase = 2.0 * std::f32::consts::PI * index as f32 / denominator;
            *value = 0.35875 - 0.48829 * phase.cos() + 0.14128 * (2.0 * phase).cos()
                - 0.01168 * (3.0 * phase).cos();
        }
        Self {
            window,
            re: [0f32; FFT_SIZE],
            im: [0f32; FFT_SIZE],
        }
    }

    /// 输入按时间顺序排列的 FFT_SIZE 个单声道采样，返回 16 段对数频段电平（0..=1）。
    fn analyze(&mut self, samples: &[f32; FFT_SIZE], sample_rate: u32) -> [f32; SPECTRUM_BANDS] {
        for index in 0..FFT_SIZE {
            self.re[index] = samples[index] * self.window[index];
            self.im[index] = 0.0;
        }
        fft_in_place(&mut self.re, &mut self.im);

        let half = FFT_SIZE / 2;
        let amplitude_scale = 2.0 / (FFT_SIZE as f32 * BLACKMAN_HARRIS_COHERENT_GAIN);
        let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
        let max_freq = (sample_rate as f32 * 0.45).clamp(BAND_MIN_HZ * 2.0, BAND_MAX_HZ);
        let log_ratio = (max_freq / BAND_MIN_HZ).ln();
        let mut levels = [0f32; SPECTRUM_BANDS];
        for (band, level) in levels.iter_mut().enumerate() {
            let start_hz = BAND_MIN_HZ * (log_ratio * band as f32 / SPECTRUM_BANDS as f32).exp();
            let end_hz =
                BAND_MIN_HZ * (log_ratio * (band + 1) as f32 / SPECTRUM_BANDS as f32).exp();
            let start_bin = (start_hz / bin_hz).floor() as usize;
            let end_bin = (end_hz / bin_hz).ceil() as usize;
            let first = start_bin.clamp(1, half);
            let last = end_bin.max(first + 1).min(half + 1);
            let mut peak = 0f32;
            for bin in first..last {
                let amplitude = (self.re[bin] * self.re[bin] + self.im[bin] * self.im[bin]).sqrt()
                    * amplitude_scale;
                peak = peak.max(amplitude);
            }
            if peak < NOISE_GATE_AMP {
                *level = 0.0;
                continue;
            }
            let db = 20.0 * peak.log10();
            let normalized = ((db - LEVEL_MIN_DB) / (LEVEL_MAX_DB - LEVEL_MIN_DB)).clamp(0.0, 1.0);
            *level = normalized.powf(0.78);
        }
        levels
    }
}

/// 原地基 2 Cooley-Tukey FFT（长度必须为 2 的幂）。
fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    debug_assert!(n.is_power_of_two());
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let angle = -2.0 * std::f32::consts::PI / len as f32;
        let (sin, cos) = angle.sin_cos();
        let half = len / 2;
        for start in (0..n).step_by(len) {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for offset in 0..half {
                let left = start + offset;
                let right = left + half;
                let v_re = re[right] * w_re - im[right] * w_im;
                let v_im = re[right] * w_im + im[right] * w_re;
                let u_re = re[left];
                let u_im = im[left];
                re[left] = u_re + v_re;
                im[left] = u_im + v_im;
                re[right] = u_re - v_re;
                im[right] = u_im - v_im;
                let next_re = w_re * cos - w_im * sin;
                let next_im = w_re * sin + w_im * cos;
                w_re = next_re;
                w_im = next_im;
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_samples(frequency: f32, amplitude: f32, sample_rate: u32) -> [f32; FFT_SIZE] {
        std::array::from_fn(|index| {
            let t = index as f32 / sample_rate as f32;
            amplitude * (2.0 * std::f32::consts::PI * frequency * t).sin()
        })
    }

    #[test]
    fn silence_maps_to_zero_spectrum() {
        let mut analyzer = SpectrumAnalyzer::new();
        let levels = analyzer.analyze(&[0.0; FFT_SIZE], 48_000);
        assert!(levels.iter().all(|&level| level == 0.0));
    }

    #[test]
    fn sine_peaks_in_matching_log_band() {
        let mut analyzer = SpectrumAnalyzer::new();
        let levels = analyzer.analyze(&sine_samples(1_000.0, 0.5, 48_000), 48_000);
        let loudest = levels
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(index, _)| index)
            .unwrap();
        // 1 kHz 落在约第 8 段（45Hz 起每段约 1.44 倍频程步进）。
        assert!(
            (7..=9).contains(&loudest),
            "loudest band = {loudest}, {levels:?}"
        );
        assert!(
            levels[loudest] > 0.85,
            "expected strong 1 kHz band, got {levels:?}"
        );
        let far_bass = levels[0];
        let far_treble = levels[SPECTRUM_BANDS - 1];
        assert!(
            far_bass < 0.1 && far_treble < 0.1,
            "leakage too high: {levels:?}"
        );
    }

    #[test]
    fn spectrum_tracks_real_amplitude_changes() {
        let mut analyzer = SpectrumAnalyzer::new();
        let loud = analyzer.analyze(&sine_samples(440.0, 0.5, 48_000), 48_000);
        let quiet = analyzer.analyze(&sine_samples(440.0, 0.02, 48_000), 48_000);
        let loud_peak = loud.iter().cloned().fold(0.0f32, f32::max);
        let quiet_peak = quiet.iter().cloned().fold(0.0f32, f32::max);
        assert!(loud_peak > 0.8, "loud = {loud:?}");
        assert!(
            quiet_peak > 0.1 && quiet_peak < loud_peak - 0.25,
            "quiet = {quiet:?}"
        );
    }

    #[test]
    fn fft_matches_single_bin_tone() {
        let sample_rate = 48_000u32;
        let bin = 64usize;
        let frequency = bin as f32 * sample_rate as f32 / FFT_SIZE as f32;
        let mut re = sine_samples(frequency, 1.0, sample_rate);
        let mut im = [0.0f32; FFT_SIZE];
        // 正弦并非整周期采样时会有旁瓣；选择整周期频率后能量应集中在目标频点附近。
        fft_in_place(&mut re, &mut im);
        let magnitude = |index: usize| (re[index] * re[index] + im[index] * im[index]).sqrt();
        assert!(magnitude(bin) > magnitude(bin - 4) * 5.0);
        assert!(magnitude(bin) > magnitude(bin + 4) * 5.0);
    }

    #[test]
    fn visualizer_drop_stops_worker_without_leaking() {
        let started = Instant::now();
        let visualizer = AudioVisualizer::start();
        std::thread::sleep(Duration::from_millis(60));
        drop(visualizer);
        // 线程在轮询/重连休眠时按 8ms 片检查停止标志，应能迅速回收。
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn deactivating_visualizer_publishes_zeros() {
        let visualizer = AudioVisualizer::start();
        visualizer.shared.publish([0.5; SPECTRUM_BANDS]);
        visualizer.set_active(false);
        assert!(visualizer.snapshot().iter().all(|&level| level == 0.0));
        assert!(!visualizer.shared.active.load(Ordering::Relaxed));
        visualizer.set_active(true);
        assert!(visualizer.shared.active.load(Ordering::Relaxed));
    }
}
