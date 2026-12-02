/**
 * 预加载脚本：只暴露必要的原生能力，渲染层仍然跑在隔离世界里。
 */
const { contextBridge, ipcRenderer, webUtils } = require('electron');

contextBridge.exposeInMainWorld('mdNative', {
  available: true,
  platform: process.platform,

  /** 拿到用户选中文件的真实路径（Electron 32+ 必须走 webUtils） */
  pathFor(file) {
    try { return webUtils.getPathForFile(file) || ''; } catch (e) { return ''; }
  },

  pickFolder: def => ipcRenderer.invoke('pick-folder', def),
  folderExists: (baseDir, folderName) => ipcRenderer.invoke('folder-exists', { baseDir, folderName }),
  pack: req => ipcRenderer.invoke('pack', req),
  openPath: p => ipcRenderer.invoke('open-path', p),
  revealPath: p => ipcRenderer.invoke('reveal-path', p),
  stat: paths => ipcRenderer.invoke('stat', paths),
  readFile: p => ipcRenderer.invoke('read-file', p),
  musicDir: () => ipcRenderer.invoke('music-dir'),
  version: () => ipcRenderer.invoke('app-version'),

  onPackProgress(cb) {
    const h = (_e, d) => cb(d);
    ipcRenderer.on('pack-progress', h);
    return () => ipcRenderer.removeListener('pack-progress', h);
  },
});
