/**
 * 桌面版端到端测试（用 Electron 自己跑）
 *   npx electron test/e2e.js
 *
 * 覆盖：真实文件导入 → 记录绝对路径 → 原生打包落盘 → 重载后自动恢复挂载 → 懒加载读取。
 * 不走原生目录弹窗（那会阻塞），直接调用同一个 IPC。
 */
const { app, BrowserWindow } = require('electron');
const path = require('path');
const fs = require('fs');
const { registerIpc } = require('../ipc');

fs.rmSync('/tmp/mdtest-userdata', { recursive: true, force: true });
app.setPath('userData', '/tmp/mdtest-userdata');
app.commandLine.appendSwitch('disable-gpu');

const TMP = '/tmp/mdtest-audio';
const OUT = '/tmp/mdtest-out';

function wav(seconds, freq) {
  const rate = 8000, ch = 1, bits = 16;
  const n = Math.floor(rate * seconds);
  const buf = Buffer.alloc(44 + n * 2);
  buf.write('RIFF', 0); buf.writeUInt32LE(36 + n * 2, 4); buf.write('WAVE', 8);
  buf.write('fmt ', 12); buf.writeUInt32LE(16, 16); buf.writeUInt16LE(1, 20);
  buf.writeUInt16LE(ch, 22); buf.writeUInt32LE(rate, 24);
  buf.writeUInt32LE(rate * ch * bits / 8, 28); buf.writeUInt16LE(ch * bits / 8, 32);
  buf.writeUInt16LE(bits, 34); buf.write('data', 36); buf.writeUInt32LE(n * 2, 40);
  for (let i = 0; i < n; i++) {
    buf.writeInt16LE(Math.round(1200 * Math.sin(2 * Math.PI * freq * i / rate)), 44 + i * 2);
  }
  return buf;
}

const results = [];
function check(name, ok, detail) {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`);
}

const sleep = ms => new Promise(r => setTimeout(r, ms));

async function waitFor(fn, timeout = 8000) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    if (await fn()) return true;
    await sleep(120);
  }
  return false;
}

app.whenReady().then(async () => {
  fs.rmSync(TMP, { recursive: true, force: true });
  fs.rmSync(OUT, { recursive: true, force: true });
  fs.mkdirSync(TMP, { recursive: true });

  const specs = [
    { name: '01 夜航.wav', sec: 1.5 },
    { name: '02 Rainy Day.wav', sec: 2.5 },
    { name: '03 最后一班车.wav', sec: 0.8 },
  ];
  specs.forEach((s, i) => fs.writeFileSync(path.join(TMP, s.name), wav(s.sec, 220 + i * 110)));

  const win = new BrowserWindow({
    width: 1200, height: 840, show: false,
    webPreferences: {
      preload: path.join(__dirname, '..', 'preload.js'),
      contextIsolation: true, nodeIntegration: false, sandbox: false,
    },
  });
  await win.loadFile(path.join(__dirname, '..', 'renderer', 'index.html'));
  await sleep(500);

  const wc = win.webContents;
  const js = code => wc.executeJavaScript(code, true);

  registerIpc({ getWin: () => win, getLastPackDir: () => '', setLastPackDir() {} });

  check('预加载桥可用', await js('!!(window.mdNative && window.mdNative.available)'));
  check('渲染层拿不到 Node（隔离生效）', await js('typeof require === "undefined"'));

  // --- 1. 真实文件导入 ---
  wc.debugger.attach('1.3');
  const { root } = await wc.debugger.sendCommand('DOM.getDocument');
  const { nodeId } = await wc.debugger.sendCommand('DOM.querySelector', { nodeId: root.nodeId, selector: '#fileInput' });
  await wc.debugger.sendCommand('DOM.setFileInputFiles', {
    nodeId, files: specs.map(s => path.join(TMP, s.name)),
  });

  const imported = await waitFor(() => js('state.tracks.length === 3'));
  check('导入 3 个真实文件', imported, 'tracks=' + await js('state.tracks.length'));

  const paths = await js('state.tracks.map(t => t.srcPath)');
  check('每首记录了绝对路径', paths.every(p => p && p.startsWith(TMP)), JSON.stringify(paths));

  const durs = await js('state.tracks.map(t => t.duration)');
  check('时长解析正确（1.5 / 2.5 / 0.8）',
    Math.abs(durs[0] - 1.5) < 0.15 && Math.abs(durs[1] - 2.5) < 0.15 && Math.abs(durs[2] - 0.8) < 0.15,
    JSON.stringify(durs.map(d => +d.toFixed(2))));

  const titles = await js('state.tracks.map(t => t.title)');
  check('中文/空格文件名没有乱码',
    /夜航/.test(titles[0]) && /最后一班车/.test(titles[2]) && !/\uFFFD/.test(titles.join('')),
    JSON.stringify(titles));

  // 建专辑
  await js(`(() => {
    const a = curAlbum();
    a.trackIds = state.tracks.map(t => t.id);
    a.name = '测试专辑 A';
    saveState(); renderAlbumTracks();
    return a.trackIds.length;
  })()`);

  // --- 2. 原生打包 ---
  const packReq = await js(`(async () => {
    const a = curAlbum();
    const used = new Set();
    const plan = a.trackIds.map((id, i) => {
      const t = trackById(id);
      return { src: t.srcPath, name: packFileName(t, i, used), t };
    });
    const res = await window.mdNative.pack({
      baseDir: ${JSON.stringify(OUT)},
      folderName: '测试专辑 A',
      files: plan.map(p => ({ src: p.src, name: p.name })),
      tracklist: tracklistText(a),
      m3u: m3uText(plan.map(p => ({ name: p.name, dur: p.t.duration, title: p.t.title, artist: p.t.artist }))),
    });
    return res;
  })()`);

  check('IPC 打包返回成功', packReq && packReq.ok, JSON.stringify(packReq && packReq.errors));

  const dest = path.join(OUT, '测试专辑 A');
  const files = fs.existsSync(dest) ? fs.readdirSync(dest) : [];
  check('子文件夹以专辑名创建', fs.existsSync(dest), dest);
  check('3 首音频 + 清单 + 播放列表', files.length === 5, JSON.stringify(files));

  const copied = specs.every(s => {
    const p = path.join(dest, files.find(f => f.includes(s.name.replace('.wav', ''))));
    return fs.existsSync(p) && fs.statSync(p).size > 1000;
  });
  check('音频文件字节完整', copied);

  const tl = fs.readFileSync(path.join(dest, '曲目清单.txt'));
  check('曲目清单带 BOM', tl[0] === 0xEF && tl[1] === 0xBB && tl[2] === 0xBF);
  check('曲目清单按专辑顺序', tl.toString('utf8').includes('夜航') && tl.toString('utf8').indexOf('夜航') < tl.toString('utf8').indexOf('最后一班车'));

  const m3u = fs.readFileSync(path.join(dest, 'playlist.m3u8'), 'utf8');
  check('playlist.m3u8 顺序正确', m3u.startsWith('#EXTM3U') && m3u.split('\n').filter(l => l && !l.startsWith('#')).length === 3);

  check('已存在的文件夹能被识别', await js(`window.mdNative.folderExists(${JSON.stringify(OUT)}, '测试专辑 A')`));

  // --- 3. 重载后自动恢复 ---
  await win.reload();
  await sleep(600);
  const restored = await waitFor(() => js('typeof fileMap !== "undefined" && fileMap.size === 3'), 8000);
  check('重启后自动恢复挂载', restored, 'fileMap.size=' + await js('typeof fileMap !== "undefined" ? fileMap.size : "n/a"'));
  check('恢复为懒挂载占位', await js('[...fileMap.values()].every(v => v.__lazy === true)'));

  const lazyRead = await js(`(async () => {
    const id = state.tracks[0].id;
    const f = await ensureFile(id);
    return f ? f.size : 0;
  })()`);
  check('懒加载能读出真实字节', lazyRead > 1000, 'size=' + lazyRead);

  // --- 4. 走真实的「打包到文件夹」按钮 ---
  const OUT2 = '/tmp/mdtest-out2';
  fs.rmSync(OUT2, { recursive: true, force: true });
  fs.mkdirSync(OUT2, { recursive: true });
  await js(`window.__pickFolderOverride = ${JSON.stringify(OUT2)}; document.querySelector('#btnPack').click(); true`);
  const packed2 = await waitFor(() => fs.existsSync(path.join(OUT2, '测试专辑 A', '曲目清单.txt')), 12000);
  const dest2 = path.join(OUT2, '测试专辑 A');
  check('点按钮即可原生打包（无需文件访问权限）', packed2,
    packed2 ? fs.readdirSync(dest2).join(', ') : '未生成');
  check('按钮流程也带上播放列表', fs.existsSync(path.join(dest2, 'playlist.m3u8')));
  const panelText = await js(`[...document.querySelectorAll('.mask .dialog p')].map(p => p.textContent).join(' | ')`);
  check('进度面板给出完成提示', /完成|Done/.test(panelText), panelText.slice(0, 60));

  // --- 5. 目录导入也要带绝对路径 ---
  const { root: root2 } = await wc.debugger.sendCommand('DOM.getDocument');
  const dirNode = await wc.debugger.sendCommand('DOM.querySelector', { nodeId: root2.nodeId, selector: '#dirInput' });
  await wc.debugger.sendCommand('DOM.setFileInputFiles', { nodeId: dirNode.nodeId, files: [TMP] });
  await sleep(1200);
  const dirPaths = await js('state.tracks.map(t => t.srcPath)');
  check('目录导入同样记录绝对路径', dirPaths.length === 3 && dirPaths.every(p => p && p.startsWith(TMP)),
    JSON.stringify(dirPaths.map(p => p ? p.split('/').pop() : '')));
  check('目录导入不会重复入库', await js('state.tracks.length === 3'), 'tracks=' + await js('state.tracks.length'));

  const shot = await wc.capturePage();
  fs.writeFileSync('/tmp/mdtest-shot.png', shot.toPNG());

  const failed = results.filter(r => !r.ok);
  console.log('\n' + (failed.length ? `❌ ${failed.length} 项失败` : `✅ 全部 ${results.length} 项通过`));
  fs.writeFileSync('/tmp/mdtest-result.json', JSON.stringify(results, null, 2));
  app.exit(failed.length ? 1 : 0);
}).catch(err => {
  console.error('测试异常：', err);
  app.exit(2);
});
