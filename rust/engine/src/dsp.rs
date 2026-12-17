//! 调音 DSP：增益分级 / 平衡 / 三段参量 EQ / 立体声联动限幅器 / 电平表累加。
//!
//! 全部是逐样本纯函数 + 少量状态，可在单元测试里离线跑，不依赖任何设备。
//! 系数按 RBJ Audio EQ Cookbook 计算，双二阶用转置直接 II 型（Transposed Direct Form II）。

use serde::{Deserialize, Serialize};

/// 频段类型
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BandKind {
    LowShelf,
    Peak,
    HighShelf,
}

impl Default for BandKind {
    fn default() -> Self {
        BandKind::Peak
    }
}

/// 单段参量 EQ 的界面参数
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandParams {
    pub enabled: bool,
    pub kind: BandKind,
    /// 中心/转折频率 Hz
    pub freq: f32,
    /// 增益 dB
    pub gain_db: f32,
    /// 品质因数（仅 Peak 使用）
    pub q: f32,
}

impl Default for BandParams {
    fn default() -> Self {
        BandParams { enabled: false, kind: BandKind::Peak, freq: 1000.0, gain_db: 0.0, q: 0.707 }
    }
}

/// 整条调音链的参数（前端 → 引擎，热更新）
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DspParams {
    /// 输入增益 dB（进入 EQ 之前）
    pub input_gain_db: f32,
    /// 输出增益 dB（EQ 之后、限幅器之前）
    pub output_gain_db: f32,
    /// 平衡：-1 全左 … 0 居中 … +1 全右
    pub balance: f32,
    /// 三段 EQ：低架 / 峰值 / 高架
    pub bands: [BandParams; 3],
    /// 是否启用立体声联动限幅器
    pub limiter: bool,
    /// 限幅阈值 dBFS（上限）
    pub limiter_threshold_db: f32,
    /// 限幅释放时间 ms
    pub limiter_release_ms: f32,
}

impl Default for DspParams {
    fn default() -> Self {
        DspParams {
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            balance: 0.0,
            bands: [
                BandParams { enabled: true, kind: BandKind::LowShelf, freq: 120.0, gain_db: 0.0, q: 0.707 },
                BandParams { enabled: true, kind: BandKind::Peak, freq: 1000.0, gain_db: 0.0, q: 1.0 },
                BandParams { enabled: true, kind: BandKind::HighShelf, freq: 8000.0, gain_db: 0.0, q: 0.707 },
            ],
            limiter: true,
            limiter_threshold_db: -0.3,
            limiter_release_ms: 120.0,
        }
    }
}

impl DspParams {
    /// 参数是否等于「直通」（无增益、无 EQ、无限幅）——用于界面上提示
    pub fn is_flat(&self) -> bool {
        self.input_gain_db.abs() < 1e-3
            && self.output_gain_db.abs() < 1e-3
            && self.balance.abs() < 1e-3
            && !self.limiter
            && self.bands.iter().all(|b| !b.enabled || b.gain_db.abs() < 1e-3)
    }
}

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[inline]
pub fn lin_to_db(x: f32) -> f32 {
    if x > 1e-6 {
        20.0 * x.log10()
    } else {
        -120.0
    }
}

#[inline]
fn clamp_freq(f: f32, rate: f32) -> f32 {
    f.clamp(10.0, (rate * 0.45).max(20.0))
}

/// 双二阶滤波器（转置直接 II 型）
#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[inline]
    fn set(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv = 1.0 / a0;
        self.b0 = b0 * inv;
        self.b1 = b1 * inv;
        self.b2 = b2 * inv;
        self.a1 = a1 * inv;
        self.a2 = a2 * inv;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    /// 按 RBJ Cookbook 写入系数
    pub fn design(&mut self, kind: BandKind, freq: f32, gain_db: f32, q: f32, rate: f32) {
        let f = clamp_freq(freq, rate);
        let w0 = 2.0 * std::f32::consts::PI * f / rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let a = 10f32.powf(gain_db / 40.0);
        let q = q.clamp(0.1, 18.0);
        match kind {
            BandKind::Peak => {
                let alpha = sin_w0 / (2.0 * q);
                let b0 = 1.0 + alpha * a;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0 - alpha * a;
                let a0 = 1.0 + alpha / a;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha / a;
                self.set(b0, b1, b2, a0, a1, a2);
            }
            BandKind::LowShelf => {
                // 搁架斜率 S = 1
                let alpha = sin_w0 / 2.0 * (2.0f32).sqrt();
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
                let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
                let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
                let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
                let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
                let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
                self.set(b0, b1, b2, a0, a1, a2);
            }
            BandKind::HighShelf => {
                let alpha = sin_w0 / 2.0 * (2.0f32).sqrt();
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
                let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
                let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
                let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
                let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
                let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
                self.set(b0, b1, b2, a0, a1, a2);
            }
        }
        self.reset();
    }
}

/// 单段 EQ 的运行时状态（左右各一只滤波器 + 已生效参数缓存）
#[derive(Clone, Copy, Debug)]
struct BandRt {
    l: Biquad,
    r: Biquad,
    active: bool,
    cached: Option<BandParams>,
}

impl Default for BandRt {
    fn default() -> Self {
        BandRt { l: Biquad::default(), r: Biquad::default(), active: false, cached: None }
    }
}

/// 电平表一次刷新的结果（dBFS，-120 表示底噪/静音）
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct MeterFrame {
    pub peak_db: [f32; 2],
    pub hold_db: [f32; 2],
    pub rms_db: [f32; 2],
    /// 限幅器在当前窗口内的最大增益衰减（正数 dB，0 表示未动作）
    pub limiter_gr_db: f32,
    /// 自上次 flush 以来新增的削波样本数
    pub clip: u64,
}

/// 调音链运行时
#[derive(Clone)]
pub struct Dsp {
    rate: f32,
    params: DspParams,
    in_gain: f32,
    out_gain: f32,
    bal_l: f32,
    bal_r: f32,
    bands: [BandRt; 3],
    lim_env: f32,
    lim_min: f32,
    lim_thresh: f32,
    lim_release_coef: f32,
    // 电平表
    win_peak: [f32; 2],
    hold: [f32; 2],
    ms: [f32; 2],
    rms_coef: f32,
    clip_total: u64,
    clip_win: u64,
}

impl Dsp {
    pub fn new(rate: f32, params: DspParams) -> Self {
        let mut d = Dsp {
            rate,
            params: DspParams::default(),
            in_gain: 1.0,
            out_gain: 1.0,
            bal_l: 1.0,
            bal_r: 1.0,
            bands: [BandRt::default(); 3],
            lim_env: 1.0,
            lim_min: 1.0,
            lim_thresh: 0.966,
            lim_release_coef: 0.0,
            win_peak: [0.0; 2],
            hold: [0.0; 2],
            ms: [0.0; 2],
            rms_coef: 0.0,
            clip_total: 0,
            clip_win: 0,
        };
        // RMS 表：300 ms 时间常数的一阶低通（对均方值）
        d.rms_coef = 1.0 - (-1.0 / (0.3 * rate)).exp();
        d.set_params(params);
        d
    }

    /// 热更新参数。仅当参数真的变化时才重算系数/重置滤波器，避免无谓的咔哒声。
    pub fn set_params(&mut self, p: DspParams) {
        let prev = &self.params;
        let changed = |a: f32, b: f32| (a - b).abs() > 1e-4;
        if changed(prev.input_gain_db, p.input_gain_db) {
            self.in_gain = db_to_lin(p.input_gain_db.clamp(-60.0, 24.0));
        }
        if changed(prev.output_gain_db, p.output_gain_db) {
            self.out_gain = db_to_lin(p.output_gain_db.clamp(-60.0, 24.0));
        }
        if changed(prev.balance, p.balance) {
            let b = p.balance.clamp(-1.0, 1.0);
            // 平衡：向一侧衰减，另一侧保持
            self.bal_l = if b > 0.0 { 1.0 - b } else { 1.0 };
            self.bal_r = if b < 0.0 { 1.0 + b } else { 1.0 };
        }
        for i in 0..3 {
            let want = p.bands[i];
            let dirty = match &self.bands[i].cached {
                None => true,
                Some(c) => {
                    c.enabled != want.enabled
                        || c.kind != want.kind
                        || changed(c.freq, want.freq)
                        || changed(c.gain_db, want.gain_db)
                        || changed(c.q, want.q)
                }
            };
            if dirty {
                let active = want.enabled && want.gain_db.abs() > 0.01;
                self.bands[i].active = active;
                if active {
                    self.bands[i].l.design(want.kind, want.freq, want.gain_db, want.q, self.rate);
                    self.bands[i].r.design(want.kind, want.freq, want.gain_db, want.q, self.rate);
                } else {
                    self.bands[i].l.reset();
                    self.bands[i].r.reset();
                }
                self.bands[i].cached = Some(want);
            }
        }
        if prev.limiter != p.limiter || changed(prev.limiter_threshold_db, p.limiter_threshold_db) {
            self.lim_thresh = db_to_lin(p.limiter_threshold_db.clamp(-24.0, 0.0)).min(0.9999);
        }
        if changed(prev.limiter_release_ms, p.limiter_release_ms) {
            let ms = p.limiter_release_ms.clamp(5.0, 2000.0);
            self.lim_release_coef = (-1.0 / (ms * 0.001 * self.rate)).exp();
        }
        self.params = p;
    }

    pub fn params(&self) -> &DspParams {
        &self.params
    }

    pub fn reset(&mut self) {
        for b in self.bands.iter_mut() {
            b.l.reset();
            b.r.reset();
        }
        self.lim_env = 1.0;
        self.lim_min = 1.0;
        self.ms = [0.0; 2];
        self.win_peak = [0.0; 2];
        self.hold = [0.0; 2];
    }

    /// 逐样本处理：输入增益 → 平衡 → 三段 EQ → 输出增益 → 限幅 → 安全削顶
    #[inline]
    pub fn process(&mut self, l_in: f32, r_in: f32) -> (f32, f32) {
        let mut l = l_in * self.in_gain * self.bal_l;
        let mut r = r_in * self.in_gain * self.bal_r;

        for b in self.bands.iter_mut() {
            if b.active {
                l = b.l.process(l);
                r = b.r.process(r);
            }
        }

        l *= self.out_gain;
        r *= self.out_gain;

        if self.params.limiter {
            let peak = l.abs().max(r.abs());
            let target = if peak > self.lim_thresh { self.lim_thresh / peak } else { 1.0 };
            if target < self.lim_env {
                self.lim_env = target; // 瞬时启动
            } else {
                self.lim_env = target + (self.lim_env - target) * self.lim_release_coef; // 指数释放
            }
            if self.lim_env < self.lim_min {
                self.lim_min = self.lim_env;
            }
            l *= self.lim_env;
            r *= self.lim_env;
        }

        // 削波统计：在安全削顶之前判定
        if l.abs() >= 1.0 || r.abs() >= 1.0 {
            self.clip_win += 1;
            self.clip_total += 1;
        }
        const CEIL: f32 = 0.999_97;
        l = l.clamp(-CEIL, CEIL);
        r = r.clamp(-CEIL, CEIL);

        // 电平表累加
        let al = l.abs();
        let ar = r.abs();
        if al > self.win_peak[0] {
            self.win_peak[0] = al;
        }
        if ar > self.win_peak[1] {
            self.win_peak[1] = ar;
        }
        self.ms[0] += (l * l - self.ms[0]) * self.rms_coef;
        self.ms[1] += (r * r - self.ms[1]) * self.rms_coef;

        (l, r)
    }

    /// 取走本窗口的电平读数（每个音频回调调用一次）。
    /// `decay` 为峰值保持的每回调衰减系数（按缓冲时长折算）。
    pub fn flush_meter(&mut self, hold_decay: f32) -> MeterFrame {
        let mut out = MeterFrame::default();
        for c in 0..2 {
            let p = self.win_peak[c];
            self.hold[c] = (self.hold[c] * hold_decay).max(p);
            out.peak_db[c] = lin_to_db(p);
            out.hold_db[c] = lin_to_db(self.hold[c]);
            out.rms_db[c] = lin_to_db(self.ms[c].max(0.0).sqrt());
            self.win_peak[c] = 0.0;
        }
        out.limiter_gr_db = if self.lim_min < 1.0 { -lin_to_db(self.lim_min) } else { 0.0 };
        self.lim_min = 1.0;
        out.clip = self.clip_win;
        self.clip_win = 0;
        out
    }

    pub fn clip_total(&self) -> u64 {
        self.clip_total
    }
}

/// 测试音类型
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToneKind {
    /// 正弦波
    Sine,
    /// 粉红噪声（-3 dB/oct）
    Pink,
    /// 白噪声
    White,
}

/// 测试音发生器：用于校准 MD 机 REC LEVEL 或检查左右声道
pub struct ToneGen {
    rate: f32,
    phase: f64,
    rng: u32,
    pink: [f32; 7],
}

impl ToneGen {
    pub fn new(rate: f32) -> Self {
        ToneGen { rate, phase: 0.0, rng: 0x1234_5678, pink: [0.0; 7] }
    }

    #[inline]
    fn white(&mut self) -> f32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Paul Kellet 经济型粉噪滤波
    #[inline]
    fn pink(&mut self) -> f32 {
        let w = self.white();
        let b = &mut self.pink;
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.1538520;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let out = (b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362) * 0.11;
        b[6] = w * 0.115926;
        out
    }

    /// 生成下一对样本（同相位的双声道，用于对齐左右声道电平）
    #[inline]
    pub fn next(&mut self, kind: ToneKind, freq: f32, level_lin: f32) -> (f32, f32) {
        let s = match kind {
            ToneKind::Sine => {
                self.phase += (freq as f64) / (self.rate as f64);
                if self.phase >= 1.0 {
                    self.phase -= 1.0;
                }
                (self.phase * std::f64::consts::TAU).sin() as f32
            }
            ToneKind::Pink => self.pink(),
            ToneKind::White => self.white(),
        };
        let v = s * level_lin;
        (v, v)
    }

    pub fn reset_phase(&mut self) {
        self.phase = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 44100.0;

    fn rms_of(dsp: &mut Dsp, freq: f32, frames: usize) -> f32 {
        let mut acc = 0.0f64;
        for i in 0..frames {
            let x = (2.0 * std::f32::consts::PI * freq * i as f32 / RATE).sin() * 0.25;
            let (l, _) = dsp.process(x, x);
            acc += (l * l) as f64;
        }
        (acc / frames as f64).sqrt() as f32
    }

    #[test]
    fn flat_chain_is_transparent() {
        let mut p = DspParams::default();
        p.limiter = false;
        for b in p.bands.iter_mut() {
            b.enabled = false;
        }
        let mut d = Dsp::new(RATE, p);
        let (l, r) = d.process(0.5, -0.25);
        assert!((l - 0.5).abs() < 1e-6 && (r + 0.25).abs() < 1e-6);
    }

    #[test]
    fn gain_stages_multiply() {
        let mut p = DspParams::default();
        p.limiter = false;
        for b in p.bands.iter_mut() {
            b.enabled = false;
        }
        p.input_gain_db = 6.0;
        p.output_gain_db = -6.0;
        let mut d = Dsp::new(RATE, p);
        let (l, _) = d.process(0.5, 0.5);
        assert!((l - 0.5).abs() < 1e-5, "l={l}");
    }

    #[test]
    fn low_shelf_boosts_dc_and_leaves_highs() {
        let mut p = DspParams::default();
        p.limiter = false;
        p.bands[0] = BandParams { enabled: true, kind: BandKind::LowShelf, freq: 120.0, gain_db: 6.0, q: 0.707 };
        p.bands[1].enabled = false;
        p.bands[2].enabled = false;
        // 低频 40 Hz 应接近 +6 dB，高频 8 kHz 应接近 0 dB
        let low = rms_of(&mut Dsp::new(RATE, p.clone()), 40.0, 44100);
        let high = rms_of(&mut Dsp::new(RATE, p), 8000.0, 44100);
        let ref_rms = 0.25 / 2f32.sqrt();
        let low_db = lin_to_db(low / ref_rms);
        let high_db = lin_to_db(high / ref_rms);
        assert!((low_db - 6.0).abs() < 0.6, "low_db={low_db}");
        assert!(high_db.abs() < 0.5, "high_db={high_db}");
    }

    #[test]
    fn high_shelf_boosts_highs() {
        let mut p = DspParams::default();
        p.limiter = false;
        p.bands[0].enabled = false;
        p.bands[1].enabled = false;
        p.bands[2] = BandParams { enabled: true, kind: BandKind::HighShelf, freq: 4000.0, gain_db: -6.0, q: 0.707 };
        let high = rms_of(&mut Dsp::new(RATE, p.clone()), 12000.0, 44100);
        let low = rms_of(&mut Dsp::new(RATE, p), 100.0, 44100);
        let ref_rms = 0.25 / 2f32.sqrt();
        assert!((lin_to_db(high / ref_rms) + 6.0).abs() < 0.7, "high={}", lin_to_db(high / ref_rms));
        assert!(lin_to_db(low / ref_rms).abs() < 0.5, "low={}", lin_to_db(low / ref_rms));
    }

    #[test]
    fn peak_band_boosts_at_center_only() {
        let mut p = DspParams::default();
        p.limiter = false;
        p.bands[0].enabled = false;
        p.bands[1] = BandParams { enabled: true, kind: BandKind::Peak, freq: 1000.0, gain_db: 6.0, q: 2.0 };
        p.bands[2].enabled = false;
        let ref_rms = 0.25 / 2f32.sqrt();
        let at_center = rms_of(&mut Dsp::new(RATE, p.clone()), 1000.0, 44100);
        let far = rms_of(&mut Dsp::new(RATE, p), 8000.0, 44100);
        assert!((lin_to_db(at_center / ref_rms) - 6.0).abs() < 0.4);
        assert!(lin_to_db(far / ref_rms).abs() < 0.3);
    }

    #[test]
    fn limiter_caps_output_and_reports_reduction() {
        let mut p = DspParams::default();
        for b in p.bands.iter_mut() {
            b.enabled = false;
        }
        p.limiter = true;
        p.limiter_threshold_db = -6.0;
        p.limiter_release_ms = 50.0;
        let mut d = Dsp::new(RATE, p);
        let thresh = db_to_lin(-6.0);
        let mut max_out = 0.0f32;
        for i in 0..4410 {
            let x = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / RATE).sin() * 0.9;
            let (l, r) = d.process(x, x);
            max_out = max_out.max(l.abs()).max(r.abs());
        }
        assert!(max_out <= thresh + 1e-3, "max_out={max_out}");
        let m = d.flush_meter(0.9);
        // 0.9 → 0.5 的衰减约 5.1 dB
        assert!(m.limiter_gr_db > 4.5 && m.limiter_gr_db < 6.0, "gr={}", m.limiter_gr_db);
        assert_eq!(m.clip, 0);
    }

    #[test]
    fn clipping_is_counted_without_limiter() {
        let mut p = DspParams::default();
        p.limiter = false;
        for b in p.bands.iter_mut() {
            b.enabled = false;
        }
        p.input_gain_db = 6.0;
        let mut d = Dsp::new(RATE, p);
        for _ in 0..100 {
            d.process(0.9, 0.0);
        }
        let m = d.flush_meter(0.9);
        assert_eq!(m.clip, 100);
        assert!(m.peak_db[0] <= 0.0 + 1e-3);
        assert!(m.hold_db[0] > -1.0);
    }

    #[test]
    fn balance_attenuates_one_side() {
        let mut p = DspParams::default();
        p.limiter = false;
        for b in p.bands.iter_mut() {
            b.enabled = false;
        }
        // +1 = 全右：左声道衰减到 0，右声道保持
        p.balance = 1.0;
        let mut d = Dsp::new(RATE, p.clone());
        let (l, r) = d.process(0.5, 0.5);
        assert!(l.abs() < 1e-6, "l={l}");
        assert!((r - 0.5).abs() < 1e-6, "r={r}");
        // -1 = 全左：右声道衰减到 0
        p.balance = -1.0;
        let mut d = Dsp::new(RATE, p);
        let (l, r) = d.process(0.5, 0.5);
        assert!((l - 0.5).abs() < 1e-6, "l={l}");
        assert!(r.abs() < 1e-6, "r={r}");
    }

    #[test]
    fn meter_reports_levels_in_db() {
        let mut p = DspParams::default();
        p.limiter = false;
        for b in p.bands.iter_mut() {
            b.enabled = false;
        }
        let mut d = Dsp::new(RATE, p);
        // -6.02 dBFS 恒定信号 → peak 约 -6.02 dB
        for _ in 0..RATE as usize {
            d.process(0.5, 0.25);
        }
        let m = d.flush_meter(0.9);
        assert!((m.peak_db[0] + 6.02).abs() < 0.05, "peak_l={}", m.peak_db[0]);
        assert!((m.peak_db[1] + 12.04).abs() < 0.05, "peak_r={}", m.peak_db[1]);
        assert!((m.rms_db[0] + 6.02).abs() < 0.2, "rms_l={}", m.rms_db[0]);
    }

    #[test]
    fn sine_tone_has_expected_amplitude_and_frequency() {
        let mut g = ToneGen::new(RATE);
        let level = db_to_lin(-20.0);
        let mut max = 0.0f32;
        let mut zc = 0;
        let mut prev = 0.0f32;
        for _ in 0..RATE as usize {
            let (l, r) = g.next(ToneKind::Sine, 1000.0, level);
            assert_eq!(l, r);
            max = max.max(l.abs());
            if prev < 0.0 && l >= 0.0 {
                zc += 1;
            }
            prev = l;
        }
        assert!((max - level).abs() < 1e-3, "max={max}");
        assert!((zc as i32 - 1000).abs() <= 1, "zc={zc}");
    }

    #[test]
    fn pink_noise_is_bounded() {
        let mut g = ToneGen::new(RATE);
        let mut peak = 0.0f32;
        for _ in 0..RATE as usize {
            let (l, _) = g.next(ToneKind::Pink, 0.0, 0.5);
            peak = peak.max(l.abs());
        }
        assert!(peak > 0.05 && peak < 2.0, "peak={peak}");
    }

    #[test]
    fn params_hot_update_does_not_click() {
        let mut d = Dsp::new(RATE, DspParams::default());
        let (a, _) = d.process(0.3, 0.3);
        let mut p = DspParams::default();
        p.input_gain_db = 3.0;
        d.set_params(p);
        let (b, _) = d.process(0.3, 0.3);
        assert!(a > 0.0 && b > 0.0 && (b / a - db_to_lin(3.0)).abs() < 0.05);
    }
}
