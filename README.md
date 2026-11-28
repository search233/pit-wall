# F1 Pit Wall

本地 F1 维修墙。Rust 后端将历史归档或 SignalR 实时流合并为比赛快照，浏览器通过 WebSocket 显示计分塔、出站预测、赛道图和双车遥测。

## 一键启动与离线回放

在 Linux 或 WSL 中准备 Bash 4.3+、curl、Rust 稳定工具链（含 Cargo）、Node.js 22.12+ 的 22.x 或 Node.js 24 LTS，以及 npm。在项目根目录运行：

```bash
./scripts/dev.sh
```

脚本首次启动时安装前端依赖，随后编译并启动后端，待其就绪后启动 Vite。打开 [本地维修墙](http://127.0.0.1:5173/)，在右上角 **数据源 → 加载回放** 使用默认样本 `fixtures/session.jsonl.zst`，再点底部 **播放**。样本长 3 秒，适合离线检查计时、坐标和车速。自己的录制也可以填在同一输入框，路径相对于后端工作目录（一键启动时为项目根目录）。

开发服务固定使用前端端口 `5173` 和后端端口 `3000`。前端同源的 `/api/*` 和 `/ws/live` 由 Vite 转发。在启动终端按 **Ctrl+C** 停止两端服务并结束录制。

## 下载历史分站

官方历史频道需要有效的 F1 TV 订阅令牌。在赛季索引（例如 `https://livetiming.formula1.com/static/2024/Index.json`）中找到场次的 `Path`，将它接到 `https://livetiming.formula1.com/static/` 后即可得到场次目录。例如，2024 澳洲正赛的目录为 `https://livetiming.formula1.com/static/2024/2024-03-24_Australian_Grand_Prix/2024-03-24_Race/`。以下命令隐藏令牌输入，并将场次的十个计时频道合并为回放文件。

```bash
mkdir -p recordings
read -rsp 'F1 TV JWT: ' F1_TV_JWT
echo
export F1_TV_JWT
read -rp '场次目录 URL: ' session_url
cargo run --locked -p pit-wall-backend -- download "$session_url" recordings/race.jsonl.zst
unset F1_TV_JWT
```

下载完成后，在页面 **数据源** 中加载 `recordings/race.jsonl.zst`。

## 实时模式与录制

`./scripts/dev.sh --live` 启动后通过 SignalR Core 订阅公开频道。匿名可用数据随场次而异。也可以在已启动的页面选择 **数据源 → 切换至实时源**。要订阅车辆坐标、车载遥测和进站序列，在启动前将自己的有效 F1 TV JWT 传给后端。以下 Bash 示例隐藏输入，并将本场收到的原始帧录到新文件：

```bash
mkdir -p recordings
read -rsp 'F1 TV JWT: ' F1_TV_JWT
echo
export F1_TV_JWT
./scripts/dev.sh --live --record recordings/live-session.jsonl.zst
unset F1_TV_JWT
```

省略 `--record` 即可只观看。录制路径须使用新文件名。鉴权被拒时客户端会退回公开频道。可从 [本地状态接口](http://127.0.0.1:5173/api/status) 查看上游连接、已订阅频道和录制状态。每次重连收到的完整订阅快照也会写入录制，回放时按该快照恢复比赛状态。结束录制后，可在 **数据源** 中加载该文件回放。

## 操作速查

| 操作 | 控件或按键 |
| --- | --- |
| 播放、暂停、倍速、跳转 | 底部回放控制区提供 1×、5×、20×。拖动时间轴并松开即可 Seek。 |
| 防剧透延迟 | 拖动滑块选择 0–180 秒，每步 0.5 秒。点击 **−1s**、**+1s** 或 **归零** 立即调整本连接的延迟。缓冲尚未积累到目标时长时，页面等待可用快照。 |
| 键盘操作 | 用 **Tab / Shift+Tab** 切换控件，按钮获得焦点后按 **空格 / Enter** 激活。延迟滑块获得焦点后，**← / →** 微调 0.5 秒，**Home / End** 跳至 0 / 180 秒。 |
| 选择车手 | 点击计分塔车手设为焦点；在“双车遥测”选择 A / B。赛道图右上角可调整幽灵车的进站耗时，默认 21.0 秒。 |

## 工程检查

```bash
./scripts/gen-types.sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
(cd frontend && npm run typecheck && npm run test && npm run build)
```
