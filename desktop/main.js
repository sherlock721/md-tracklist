/**
 * MD 刻录排曲 · 桌面版主进程
 *
 * 与浏览器版的唯一本质差别：写文件夹这件事交给系统来做。
 * 主进程用 Node 的 fs 直接把曲目复制进用户在原生面板里选中的目录，
 * 不需要 File System Access API，也就没有 file:// / https 的限制。
 */
const { app, BrowserWindow, ipcMain, dialog, shell, Menu } = require('electron');
const path = require('path');
const fs = require('fs');
const { registerIpc } = require('./ipc');

const APP_NAME = 'MD 刻录排曲';

/* ---------------- 设置（窗口尺寸、上次打包目录） ---------------- */
let settingsFile = null;
let settings = { width: 1180, height: 820, x: null, y: null, lastPackDir: '' };

function loadSettings() {
  try {
    settingsFile = path.join(app.getPath('userData'), 'settings.json');
    const raw = fs.readFileSync(settingsFile, 'utf8');
    const s = JSON.parse(raw);
    if (s && typeof s === 'object') settings = Object.assign(settings, s);
  } catch (e) { /* 首次运行没有文件，用默认值 */ }
}

function saveSettings() {
  if (!settingsFile) return;
  try { fs.writeFileSync(settingsFile, JSON.stringify(settings, null, 2)); } catch (e) {}
}

/* ---------------- 窗口 ---------------- */
let win = null;

function createWindow() {
  const opts = {
    width: settings.width || 1180,
    height: settings.height || 820,
    minWidth: 860,
    minHeight: 600,
    title: APP_NAME,
    backgroundColor: '#0f1115',
    show: false,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      spellcheck: false,
    },
  };
  if (Number.isFinite(settings.x) && Number.isFinite(settings.y)) {
    opts.x = settings.x;
    opts.y = settings.y;
  }

  win = new BrowserWindow(opts);
  win.loadFile(path.join(__dirname, 'renderer', 'index.html'));

  win.once('ready-to-show', () => win.show());

  const remember = () => {
    if (!win || win.isDestroyed() || win.isMinimized()) return;
    const b = win.getBounds();
    settings.width = b.width;
    settings.height = b.height;
    settings.x = b.x;
    settings.y = b.y;
  };
  win.on('resize', remember);
  win.on('move', remember);
  win.on('close', () => { remember(); saveSettings(); });
  win.on('closed', () => { win = null; });

  // 站内跳转一律拦下，外链丢给系统浏览器
  win.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:/i.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  win.webContents.on('will-navigate', (e, url) => {
    if (!url.startsWith('file://')) {
      e.preventDefault();
      if (/^https?:/i.test(url)) shell.openExternal(url);
    }
  });
}

/* ---------------- 菜单（macOS 下没有菜单就没有 ⌘C/⌘V） ---------------- */
function buildMenu() {
  const isMac = process.platform === 'darwin';
  const template = [
    ...(isMac ? [{
      label: APP_NAME,
      submenu: [
        { role: 'about', label: `关于 ${APP_NAME}` },
        { type: 'separator' },
        { role: 'hide', label: '隐藏' },
        { role: 'hideOthers', label: '隐藏其他' },
        { role: 'unhide', label: '显示全部' },
        { type: 'separator' },
        { role: 'quit', label: '退出' },
      ],
    }] : []),
    {
      label: '编辑',
      submenu: [
        { role: 'undo', label: '撤销' },
        { role: 'redo', label: '重做' },
        { type: 'separator' },
        { role: 'cut', label: '剪切' },
        { role: 'copy', label: '复制' },
        { role: 'paste', label: '粘贴' },
        { role: 'selectAll', label: '全选' },
      ],
    },
    {
      label: '视图',
      submenu: [
        { role: 'reload', label: '重新载入' },
        { role: 'toggleDevTools', label: '开发者工具' },
        { type: 'separator' },
        { role: 'resetZoom', label: '实际大小' },
        { role: 'zoomIn', label: '放大' },
        { role: 'zoomOut', label: '缩小' },
        { type: 'separator' },
        { role: 'togglefullscreen', label: '全屏' },
      ],
    },
    {
      label: '窗口',
      submenu: [
        { role: 'minimize', label: '最小化' },
        { role: 'zoom', label: '缩放' },
        { role: 'close', label: '关闭' },
      ],
    },
  ];
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

/* ---------------- 启动 ---------------- */
app.setName(APP_NAME);

app.whenReady().then(() => {
  loadSettings();
  registerIpc({
    getWin: () => win,
    getLastPackDir: () => settings.lastPackDir,
    setLastPackDir: p => { settings.lastPackDir = p; saveSettings(); },
  });
  buildMenu();
  createWindow();

  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on('window-all-closed', () => {
  saveSettings();
  if (process.platform !== 'darwin') app.quit();
});
