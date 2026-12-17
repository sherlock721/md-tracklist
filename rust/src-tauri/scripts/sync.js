#!/usr/bin/env node
/**
 * 把仓库根目录的 index.html 同步进 src-tauri/ui/index.html，并在主脚本前注入 bridge.js。
 * 单一 UI 源：网页版 / Electron 版 / Rust 版共用同一份 index.html。
 */
const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..', '..', '..'); // md-tracklist/
const src = path.join(root, 'index.html');
const outDir = path.resolve(__dirname, '..', 'ui');
const out = path.join(outDir, 'index.html');

let html = fs.readFileSync(src, 'utf8');
if (!html.includes('src="bridge.js"')) {
  // 注入到最后一个 <script>（应用主脚本）之前
  const idx = html.lastIndexOf('<script>');
  if (idx < 0) throw new Error('index.html 里找不到主 <script>');
  html = html.slice(0, idx) + '<script src="bridge.js"></script>\n' + html.slice(idx);
}
fs.mkdirSync(outDir, { recursive: true });
fs.writeFileSync(out, html);
console.log(`[sync] ${src} -> ${out} (${Buffer.byteLength(html)} bytes)`);
