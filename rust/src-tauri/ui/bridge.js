/**
 * Tauri 2 桥接层：把 mdNative（与原 Electron preload 同名 API）和 Rust 音频引擎暴露给界面。
 * 由 src-tauri/scripts/sync.js 注入到 ui/index.html，位于应用主脚本之前。
 */
(function () {
  const T = window.__TAURI__;
  if (!T || !T.core || !T.core.invoke) return;
  const invoke = T.core.invoke;
  const listen = (T.event && T.event.listen) ? T.event.listen.bind(T.event) : null;

  /** 路径 → File（带 .path，供界面记录 srcPath 实现重开自动恢复挂载） */
  async function fileFromPath(info) {
    const buf = await invoke('native_read_file', { path: info.path });
    const file = new File([buf], info.name, { lastModified: info.mtimeMs || Date.now() });
    try { file.path = info.path; } catch (e) {}
    return file;
  }

  async function importInfos(infos, toAlbum) {
    if (!infos || !infos.length) return;
    const files = [];
    for (const info of infos) {
      try { files.push(await fileFromPath(info)); } catch (e) { console.warn('read failed', info.path, e); }
    }
    if (!files.length) return;
    if (toAlbum && typeof window.__mdImportToAlbum === 'function') window.__mdImportToAlbum(files);
    else if (typeof window.__mdImportFiles === 'function') window.__mdImportFiles(files);
  }

  // ── 系统拖入（Tauri 拦截原生拖放并给出真实路径）──
  if (listen) {
    listen('tauri://drag-drop', async (ev) => {
      const payload = (ev && ev.payload) || {};
      const paths = payload.paths || [];
      if (!paths.length) return;
      let infos = [];
      try { infos = await invoke('native_collect_audio', { paths }); } catch (e) { console.warn(e); }
      if (!infos.length) return;
      // 落点在专辑曲目列表上 → 导入后直接加入当前专辑
      let toAlbum = false;
      const pos = payload.position;
      if (pos) {
        const dpr = window.devicePixelRatio || 1;
        const el = document.elementFromPoint(pos.x / dpr, pos.y / dpr);
        toAlbum = !!(el && el.closest && el.closest('#albList'));
      }
      await importInfos(infos, toAlbum);
    });
  }

  // ── 导入 / 重挂按钮改走原生文件面板（拿到真实路径）──
  document.addEventListener('click', async (ev) => {
    const btn = ev.target && ev.target.closest && ev.target.closest('#btnImportFile,#btnImportDir,#btnRemount');
    if (!btn) return;
    ev.preventDefault();
    ev.stopPropagation();
    const kind = btn.id === 'btnImportDir' ? 'folder' : 'files';
    let infos = [];
    try { infos = await invoke('native_pick_audio', { kind }); } catch (e) { console.warn(e); }
    await importInfos(infos, false);
  }, true);

  // ── 音频引擎（Rust）──
  const engine = {
    available: true,
    devices: () => invoke('engine_devices'),
    open: (cfg) => invoke('engine_open', { cfg }),
    close: () => invoke('engine_close'),
    status: () => invoke('engine_status'),
    meter: () => invoke('engine_meter'),
    setDsp: (params) => invoke('engine_set_dsp', { params }),
    load: (items, start) => invoke('engine_load', { items, start: start || 0 }),
    play: () => invoke('engine_play'),
    pause: () => invoke('engine_pause'),
    resume: () => invoke('engine_resume'),
    stop: () => invoke('engine_stop'),
    tone: (on, kind, freq, levelDb) => invoke('engine_tone', { on, kind, freq, levelDb }),
    onEvent(cb) {
      if (!listen) return () => {};
      let un = null;
      let dead = false;
      listen('engine://event', (e) => { try { cb(e.payload); } catch (err) { console.warn(err); } }).then(f => {
        if (dead) { try { f(); } catch (e) {} } else un = f;
      });
      return () => { dead = true; if (un) { try { un(); } catch (e) {} } };
    },
  };

  window.mdNative = {
    available: true,
    platform: /Mac/i.test(navigator.userAgent) ? 'macos' : 'windows',
    rust: true,
    engine,
    pathFor(file) { try { return (file && file.path) || ''; } catch (e) { return ''; } },
    pickFolder: (def) => invoke('native_pick_folder', { defaultPath: def || null }),
    folderExists: (baseDir, folderName) => invoke('native_folder_exists', { baseDir, folderName }),
    pack: (req) => invoke('native_pack', { req }),
    openPath: (p) => invoke('native_open', { path: p }),
    revealPath: (p) => invoke('native_reveal', { path: p }),
    stat: (paths) => invoke('native_stat', { paths }),
    readFile: (p) => invoke('native_read_file', { path: p }),
    musicDir: () => invoke('native_music_dir'),
    version: () => invoke('native_version'),
    pickAudio: (kind) => invoke('native_pick_audio', { kind }),
    onPackProgress(cb) {
      if (!listen) return () => {};
      let un = null;
      let dead = false;
      listen('pack-progress', (e) => { try { cb(e.payload); } catch (err) {} }).then(f => {
        if (dead) { try { f(); } catch (e) {} } else un = f;
      });
      return () => { dead = true; if (un) { try { un(); } catch (e) {} } };
    },
  };
})();
