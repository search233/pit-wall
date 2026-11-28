# F1 Pit Wall

本地 F1 维修墙。Rust 后端将历史归档或 SignalR 实时流合并为比赛快照，浏览器通过 WebSocket 显示计分塔、出站预测、赛道图和双车遥测。

## Windows x64 便携版

**Windows x64 测试版 v0.1.0-beta.1**　[直接下载 PitWall.exe](https://github.com/search233/pit-wall/releases/download/v0.1.0-beta.1/PitWall.exe) · [版本说明](https://github.com/search233/pit-wall/releases/tag/v0.1.0-beta.1)

本测试版未进行代码签名。Windows SmartScreen 可能显示警告，应用程序控制策略也可能阻止运行。如果设备阻止启动，可以使用下文的 WSL 源码运行方式。

双击 **PitWall.exe** 会在默认浏览器打开维修墙，并载入一个暂停在起点的 3 秒演示回放。点击底部 **播放** 即可查看。网页和样本都随程序分发，一台 Windows x64 电脑和浏览器即可运行。保留程序的控制台窗口，按 **Ctrl+C** 结束服务并收尾录制。默认地址为 `http://127.0.0.1:3000/`；端口已被占用时，窗口会打印实际地址。

双击启动时，自定义回放文件的相对路径从 EXE 所在目录计算，也可以在 **数据源 → 加载回放** 输入绝对路径。`serve`、`download` 等命令行操作仍从终端的工作目录解析路径。

要从源码重新制作便携版，在有 Node.js、npm、Rust 和 C++ 构建工具的 Windows x64 电脑上，将仓库放在本地磁盘，在项目根目录打开 PowerShell 执行以下命令。

```powershell
cd frontend
npm ci
npm run build
cd ..
cargo build --locked --release -p pit-wall-backend --features portable
Copy-Item .\target\release\pit-wall-backend.exe .\PitWall.exe
```

### 从 GitHub 发布单文件

推送与前后端版本一致的测试版标签（例如 `v0.1.0-beta.1`）后，GitHub Actions 在 Windows 上检查并构建单文件程序，验证内置回放，再将 `PitWall.exe` 作为预发布附件上传。测试版的下载地址包含完整标签。

签名正式版的发布流程如下。维护者先将打包改动合入默认分支，从该提交创建并推送与前后端版本一致的标签（例如 `v0.1.0`）。在该标签上运行 **Build Windows release executable** 工作流。以下命令在已登录 GitHub CLI 的终端执行：

```powershell
gh workflow run windows-release.yml --repo search233/pit-wall --ref v0.1.0
```

工作流在 Windows x64 上运行测试，在空目录中单独启动程序并播放内置演示。成功后，在对应的 Actions 运行页下载 `PitWall-windows-x64-unsigned`，解压得到待签名的 `PitWall.exe`。用发布者选定的 Authenticode 服务对这一份 EXE 签名并加时间戳。符合条件的开源项目可申请 [SignPath Foundation 免费签名](https://signpath.org/terms)。

在 Windows 上打开签名后的文件所在目录，核对签名者及时间戳，再上传这一份 EXE：

```powershell
$signature = Get-AuthenticodeSignature -LiteralPath .\PitWall.exe
if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or !$signature.TimeStamperCertificate) {
    throw 'A valid timestamped Authenticode signature is required.'
}
$signature.SignerCertificate.Subject
gh release create v0.1.0 .\PitWall.exe --repo search233/pit-wall --verify-tag --draft --generate-notes
```

在 [GitHub Releases](https://github.com/search233/pit-wall/releases) 核对草稿里的版本和附件，发布为最新正式版。用户可以直接下载 `PitWall.exe`。首个正式版发布后，固定下载地址为 `https://github.com/search233/pit-wall/releases/latest/download/PitWall.exe`。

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

## 许可证

项目代码采用 [MIT 许可证](LICENSE)。运行 `PitWall.exe --license` 可查看许可全文。
