/**
 * 原生能力（IPC）注册。主进程和端到端测试共用同一份实现。
 */
const { ipcMain, dialog, shell, app } = require('electron');
const path = require('path');
const fs = require('fs');
const fsp = fs.promises;

let ctx = {};

function registerIpc(options) {
  ctx = options || {};

  ipcMain.handle('pick-folder', async (_e, defaultPath) => {
    const fallback = (ctx.getLastPackDir && ctx.getLastPackDir()) || app.getPath('music');
    const res = await dialog.showOpenDialog(ctx.getWin ? ctx.getWin() : null, {
      title: '选择打包位置',
      defaultPath: defaultPath || fallback,
      buttonLabel: '打包到这里',
      properties: ['openDirectory', 'createDirectory'],
      message: '会在所选文件夹里新建一个以专辑名命名的子文件夹',
    });
    if (res.canceled || !res.filePaths.length) return null;
    if (ctx.setLastPackDir) ctx.setLastPackDir(res.filePaths[0]);
    return res.filePaths[0];
  });

  ipcMain.handle('folder-exists', async (_e, { baseDir, folderName }) => {
    try {
      const st = await fsp.stat(path.join(baseDir, folderName));
      return st.isDirectory();
    } catch (e) { return false; }
  });

  ipcMain.handle('pack', async (e, req) => {
    const { baseDir, folderName, files, tracklist, m3u } = req || {};
    if (!baseDir || !folderName || !Array.isArray(files)) return { ok: false, error: 'bad-args' };

    const dir = path.join(baseDir, folderName);
    await fsp.mkdir(dir, { recursive: true });

    const written = [];
    const errors = [];
    const total = files.length;
    for (let i = 0; i < total; i++) {
      const f = files[i];
      const dest = path.join(dir, f.name);
      try {
        await fsp.copyFile(f.src, dest);
        written.push(f.name);
      } catch (err) {
        errors.push({ name: f.name, message: err.message });
      }
      if (e.sender && !e.sender.isDestroyed()) {
        e.sender.send('pack-progress', { i: i + 1, total, name: f.name });
      }
    }

    try {
      if (tracklist) await fsp.writeFile(path.join(dir, '曲目清单.txt'), '\ufeff' + tracklist, 'utf8');
      if (m3u) await fsp.writeFile(path.join(dir, 'playlist.m3u8'), m3u, 'utf8');
    } catch (err) {
      errors.push({ name: 'tracklist', message: err.message });
    }

    return { ok: true, dir, written, errors };
  });

  ipcMain.handle('open-path', async (_e, p) => {
    if (!p) return false;
    await shell.openPath(p);
    return true;
  });

  ipcMain.handle('reveal-path', (_e, p) => {
    if (p) shell.showItemInFolder(p);
  });

  ipcMain.handle('stat', async (_e, paths) => {
    const out = [];
    for (const p of paths || []) {
      try {
        const st = await fsp.stat(p);
        out.push({ path: p, exists: true, size: st.size, mtimeMs: st.mtimeMs });
      } catch (e) {
        out.push({ path: p, exists: false });
      }
    }
    return out;
  });

  ipcMain.handle('read-file', async (_e, p) => fsp.readFile(p));

  ipcMain.handle('music-dir', () => app.getPath('music'));
  ipcMain.handle('app-version', () => app.getVersion());
}

module.exports = { registerIpc };
