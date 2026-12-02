#!/bin/bash
# MD 刻录排曲 · 本地启动脚本（macOS）
#
# 双击运行。它会起一个本地 HTTP 服务，并用 Chrome 打开页面。
#
# 为什么需要它：
# 直接双击 index.html 打开时用的是 file:// 协议，浏览器不允许网页写入你选的文件夹，
# 「打包到文件夹」就只剩下下载 ZIP 这条路。改走 http://localhost 之后，
# Chrome / Edge 可以直接把曲目复制到你指定的目录里。

cd "$(dirname "$0")" || exit 1

PORT="${1:-8123}"
URL="http://127.0.0.1:$PORT/"
SRV=""

if lsof -nP -iTCP:"$PORT" -sTCP:LISTEN >/dev/null 2>&1; then
  echo "端口 $PORT 已被占用，直接打开页面。"
else
  python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1 &
  SRV=$!
  sleep 1
fi

if [ -d "/Applications/Google Chrome.app" ]; then
  open -na "Google Chrome" --args --new-window "$URL"
elif [ -d "/Applications/Microsoft Edge.app" ]; then
  open -na "Microsoft Edge" --args --new-window "$URL"
else
  echo "没找到 Chrome / Edge。Safari 可以打开页面，但它不支持直接写入文件夹。"
  open "$URL"
fi

echo ""
echo "地址：$URL"
echo "关闭这个终端窗口，服务就停了。"
echo ""

if [ -n "$SRV" ]; then
  trap 'kill $SRV 2>/dev/null' INT TERM
  wait $SRV
fi
