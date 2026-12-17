// 自测脚本：MD_SELFTEST=1 启动时由 Rust 侧注入 WebView 执行。
// 走真实界面路径：打开对录台 → 引擎状态 → 测试音 → 调音/限幅 → 采样率切换 → 真实对录会话（含暂停/继续）。
// 每一步通过 selftest_log 打印到标准输出，结束调用 selftest_exit 退出。
(async () => {
  const invoke = window.__TAURI__.core.invoke;
  const log = (m) => invoke('selftest_log', { msg: String(m) });
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const q = (s) => document.querySelector(s);
  const done = (code) => invoke('selftest_exit', { code });
  let fails = 0;
  const check = (name, cond, extra) => {
    if (!cond) fails++;
    return log((cond ? 'PASS ' : 'FAIL ') + name + (extra !== undefined ? ' :: ' + extra : ''));
  };
  try {
    await log('start');
    await check('bridge available', !!(window.mdNative && window.mdNative.engine));

    // 1. 打开对录台（引擎模式）
    q('#btnDub').click();
    await sleep(2000);
    const stat = q('#dubEngStat').textContent;
    await log('engStat=' + stat);
    await check('engine ready', stat.includes('Rust 引擎：'), stat);
    await check('dsp section visible', !q('#dubDspSec').hidden);
    await check('rate select = 44100', q('#dubRate').value === '44100', q('#dubRate').value);
    await check('devices listed', q('#dubOut').options.length >= 1, q('#dubOut').options.length + ' options');
    await check('volume slider hidden in engine mode', q('#dubVol').closest('.dub-volrow').hidden);

    // 2. 测试音 + 电平表
    q('#toneKind').value = 'sine'; q('#toneKind').dispatchEvent(new Event('change'));
    q('#toneBtn').click();
    await sleep(1000);
    const p1 = parseFloat(q('#dubPeakL').textContent);
    const r1 = parseFloat(q('#dubRmsL').textContent);
    await log(`tone peak=${q('#dubPeakL').textContent} rms=${q('#dubRmsL').textContent}`);
    await check('test tone peak ≈ -20 dBFS', Math.abs(p1 + 20) < 1.2, p1);
    await check('test tone rms ≈ -23 dBFS', Math.abs(r1 + 23) < 1.5, r1);

    // 3. 调音：输入增益 +6 dB → 峰值 +6 dB
    const el = q('#dspIn'); el.value = 6; el.dispatchEvent(new Event('input', { bubbles: true }));
    await sleep(800);
    const p2 = parseFloat(q('#dubPeakL').textContent);
    await log(`after input +6dB peak=${q('#dubPeakL').textContent}`);
    await check('input gain +6 dB applied', Math.abs(p2 - (p1 + 6)) < 1.2, p2);

    // 4. EQ 低架：100 Hz 正弦，低架转折 400 Hz +9 dB → 100 Hz（0.25×转折）应抬升约 7～9 dB
    q('#toneKind').value = 'sine100'; q('#toneKind').dispatchEvent(new Event('change'));
    el.value = 0; el.dispatchEvent(new Event('input', { bubbles: true }));
    await sleep(900);
    const pLow0 = parseFloat(q('#dubPeakL').textContent);
    const band0 = q('.dsp-band[data-band="0"]');
    band0.querySelector('.eq-freq').value = 400; band0.querySelector('.eq-freq').dispatchEvent(new Event('change', { bubbles: true }));
    band0.querySelector('.eq-gain').value = 9; band0.querySelector('.eq-gain').dispatchEvent(new Event('input', { bubbles: true }));
    await sleep(900);
    const pLow1 = parseFloat(q('#dubPeakL').textContent);
    await log(`low-shelf 400Hz +9dB @100Hz: ${pLow0} -> ${pLow1}`);
    await check('low shelf +9 dB lifts 100 Hz by 6.5–9.5 dB', (pLow1 - pLow0) > 6.5 && (pLow1 - pLow0) < 9.5, `${pLow0} -> ${pLow1}`);

    // 5. 限幅器：1 kHz、-20 dBFS 测试音 + 输入增益上限 +12 dB = -8 dBFS，阈值 -12 dB → 峰值应被压在 -12 dB 附近
    q('#toneKind').value = 'sine'; q('#toneKind').dispatchEvent(new Event('change'));
    band0.querySelector('.eq-gain').value = 0; band0.querySelector('.eq-gain').dispatchEvent(new Event('input', { bubbles: true }));
    q('#dspThr').value = -12; q('#dspThr').dispatchEvent(new Event('change', { bubbles: true }));
    el.value = 12; el.dispatchEvent(new Event('input', { bubbles: true }));
    await sleep(900);
    const p3 = parseFloat(q('#dubPeakL').textContent);
    const gr = parseFloat(q('#engGr').textContent);
    await log(`limiter peak=${q('#dubPeakL').textContent} gr=${q('#engGr').textContent} clip=${q('#engClip').textContent}`);
    await check('limiter holds -12 dB ceiling', p3 <= -11.0 && p3 >= -13.0, p3);
    await check('limiter reports gain reduction', gr > 2.5, gr);
    await check('no clips counted', q('#engClip').textContent === '0', q('#engClip').textContent);
    q('#dspReset').click();
    await sleep(300);
    q('#toneBtn').click();
    await sleep(500);
    await check('tone stopped', q('#toneBtn').textContent.includes('播放测试音'), q('#toneBtn').textContent);

    // 6. 采样率切换 48 kHz → 回 44.1 kHz
    if ([...q('#dubRate').options].some(o => o.value === '48000')) {
      q('#dubRate').value = '48000'; q('#dubRate').dispatchEvent(new Event('change'));
      await sleep(1800);
      const s48 = q('#dubEngStat').textContent;
      await log('48k: ' + s48);
      await check('48 kHz reopened', s48.includes('48 kHz'), s48);
      q('#dubRate').value = '44100'; q('#dubRate').dispatchEvent(new Event('change'));
      await sleep(1800);
      const s44 = q('#dubEngStat').textContent;
      await log('44k: ' + s44);
      await check('back to 44.1 kHz', s44.includes('44.1 kHz') && s44.includes('Rust 引擎'), s44);
    } else {
      await log('SKIP 48 kHz not offered by this device');
    }

    // 7. 真实对录会话：导入 4 秒 440 Hz 自测 WAV → 加入专辑 → 引导 3 s → 曲目 4 s
    const wavPath = await invoke('selftest_wav_path');
    const buf = await invoke('native_read_file', { path: wavPath });
    const file = new File([buf], 'selftest-tone.wav', { lastModified: Date.now() });
    file.path = wavPath;
    await window.__mdImportFiles([file]);
    await sleep(700);
    const tr = state.tracks.find(t => t.srcPath === wavPath);
    await check('track imported with srcPath', !!tr, tr && tr.srcPath);
    await check('track duration ≈ 4 s', tr && Math.abs(tr.duration - 4) < 0.6, tr && tr.duration);
    // 自测可重复运行：先清空当前专辑，避免上次运行留下的曲目叠加时长
    const curAlb = state.albums.find(a => a.id === state.currentAlbumId) || state.albums[0];
    curAlb.trackIds = [];
    addToAlbum(tr.id);
    await sleep(300);
    q('#dubGap').value = 1;
    q('#dubStart').click();
    await sleep(2000);
    const stageLead = q('#dubStage').textContent;
    await log('stage@2s=' + stageLead);
    await check('lead-in stage shown', stageLead.includes('引导'), stageLead);
    await sleep(2300);
    const stagePlay = q('#dubStage').textContent;
    const pk = parseFloat(q('#dubPeakL').textContent);
    await log(`stage@4.3s=${stagePlay} now=${q('#dubNow').textContent} peak=${q('#dubPeakL').textContent} elapsed=${q('#dubElapsed').textContent}`);
    await check('playing track during session', stagePlay.includes('正在对录'), stagePlay);
    await check('meter shows track audio', pk > -12 && pk < 0.5, pk);
    await check('controls locked while dubbing', q('#dubRate').disabled && q('#toneBtn').disabled);

    q('#dubPause').click();
    await sleep(500);
    const e1 = q('#dubElapsed').textContent;
    await sleep(800);
    const e2 = q('#dubElapsed').textContent;
    await check('paused clock frozen', e1 === e2, e1 + ' vs ' + e2);
    q('#dubPause').click();
    await sleep(700);
    const e3 = q('#dubElapsed').textContent;
    await check('resumed clock advances', e3 !== e2, e2 + ' -> ' + e3);

    for (let i = 0; i < 48 && !q('#dubStage').textContent.includes('对录结束'); i++) await sleep(250);
    const stageEnd = q('#dubStage').textContent;
    await log('stageEnd=' + stageEnd + ' elapsed=' + q('#dubElapsed').textContent + ' xrun=' + q('#engXrun').textContent);
    await check('session finished', stageEnd.includes('对录结束'), stageEnd);
    const secs = parseInt(q('#dubElapsed').textContent.split(':')[1], 10);
    await check('elapsed ≈ 7 s (3 s lead + 4 s track)', Math.abs(secs - 7) <= 1, q('#dubElapsed').textContent);
    await check('no underruns', q('#engXrun').textContent === '0', q('#engXrun').textContent);
    await check('controls unlocked after session', !q('#dubRate').disabled && !q('#toneBtn').disabled);

    q('#dubClose').click();
    await sleep(200);
    await log(fails === 0 ? 'ALL PASS' : ('FAILS=' + fails));
    await done(fails === 0 ? 0 : 1);
  } catch (e) {
    await log('EXCEPTION ' + (e && e.stack ? e.stack : e));
    await done(2);
  }
})();
