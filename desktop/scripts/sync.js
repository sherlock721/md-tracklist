/**
 * 把仓库根目录的 index.html 同步进 renderer/。
 * 浏览器版和桌面版共用同一份 UI 源码，避免两套代码走偏。
 */
const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..', '..');
const src = path.join(root, 'index.html');
const dst = path.resolve(__dirname, '..', 'renderer', 'index.html');

fs.mkdirSync(path.dirname(dst), { recursive: true });
fs.copyFileSync(src, dst);

const kb = (fs.statSync(dst).size / 1024).toFixed(0);
console.log(`synced index.html -> renderer/index.html (${kb} KB)`);
