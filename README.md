# bilidown

B 站直播录制专用工具，基于 [biliup](https://github.com/biliup/biliup)。包括常驻监控、WebUI，支持多直播间开播检测、mesio/ffmpeg 录制、B 站弹幕 XML 下载、同名 `.ass` 外挂字幕转换、场次/分段管理与下载钩子。

## 功能

- 仅支持 B 站直播
- 多直播间常驻监控，断流重连、场次/分段记录
- 录制引擎：`mesio`（默认，无需外部依赖）+ `ffmpeg` 可选
- 弹幕：B 站实时弹幕 -> 每分段同名 XML（支持 `raw` / `detail` 额外信息开关）
- 字幕：自动由同名 XML 生成同名 `.ass`（通过 `bilidown-danmaku-factory`），画布/字号/速度/透明度/密度/边距等可在设置页配置，房间可通过 `override` 覆盖
- 登录：`bilidown login` 支持账号密码、短信、扫码、浏览器扫码、网页 Cookie 两种方式，输出 `cookies.json`；WebUI「B站登录」页同样支持全部六种方式（含短信滑块验证）
- 钩子：`preprocessor`/`segment_processor`/`downloaded_processor`/`postprocessor` 四阶段；步骤支持 `run`、`mv`、`copy`、`rm`、`remux(mp4)`
  - `mv`/`copy` 目标支持 `{streamer}`、`{title}`、`{url}` 与 `{strftime}`（按分段开始时间），自动建目录，并自动带上同名 `.xml`/`.ass`
  - `remux` 用 `ffmpeg -c copy` 无损转封装为 mp4
  - 钩子失败只记日志，不中断录制，不默认删文件
- 轻量 WebUI：直播间管理、B 站登录（扫码/浏览器链接/密码/短信/网页 Cookie）、全局设置、按场次的录制文件浏览（下载/删除/重新生成 ASS）、实时日志 + 系统状态
  - 无认证；默认只监听 `127.0.0.1`，显式 `--bind 0.0.0.0` 可用（注意不要直接暴露公网）

## 构建

```shell
cargo build --release -p bilidown-cli
# 产物：target/release/bilidown
```

运行测试：

```shell
cargo test --workspace
```

## 使用

```shell
# 登录 B 站（写入 ./cookies.json，可选 --proxy）
bilidown login -u cookies.json

# 启动服务（默认子命令；默认 http://127.0.0.1:19159）
bilidown
# 或显式：
bilidown server --bind 127.0.0.1 --port 19159
# 容器/远程（无认证，务必自行隔离网络）：
bilidown server --bind 0.0.0.0 --port 19159
```

说明：

- 工作目录下的 `cookies.json` 会在未显式配置 Cookie 时自动用于 B 站直播解析（也可在设置页填写 `user.bili_cookie_file` 或 `user.bili_cookie`）
- 弹幕默认关闭，可在 WebUI「设置 -> B 站」打开 `录制 B 站弹幕 XML`
- 文件名模板支持 `{streamer}`、`{title}`、`{url}` 与 `{strftime}`，例如 `{streamer}%Y-%m-%d %H_%M_%S{title}`
- 分段钩子示例（录完一段 -> 无损转 mp4 -> 按主播/日期复制到归档目录，并自动带上同名 XML/ASS）：

```json
[
  {"remux": "mp4"},
  {"copy": "/mnt/biliup/{streamer}/%Y-%m-%d/"}
]
```

- `ffmpeg` 下载器、`remux` 钩子和 `ffmpeg_path` 需要本机安装 ffmpeg（默认不随二进制或 Docker 镜像分发；Docker 可通过 `--build-arg INCLUDE_FFMPEG=true` 内置）
- 小于 `filtering_threshold`（默认 20MB）的碎片会被过滤删除；需要保留极小测试文件时可设为 0

## Docker

```shell
# 默认镜像不含 ffmpeg
docker build -t bilidown .
# 如需镜像内置 ffmpeg（ffmpeg 下载器 / remux 钩子可用）
docker build --build-arg INCLUDE_FFMPEG=true -t bilidown:ffmpeg .
docker run -p 19159:19159 -v bilidown-data:/opt/data bilidown
```

构建参数 `INCLUDE_FFMPEG` 默认 `false`；设为 `true` 时会在运行镜像中通过 apt 安装 Debian 的 ffmpeg。不内置时，需要 ffmpeg 后端或 `remux` 钩子请在容器内自行安装或挂载。WebUI 在容器内绑定 `0.0.0.0` 且无认证，登录接口也随 WebUI 暴露，只建议在可信网络中映射端口。

## 许可与上游

- 本项目基于 [biliup](https://github.com/biliup/biliup) 裁剪而来，上游采用 MIT 许可证，Copyright (c) 2019 ForgQi。
- 本项目采用 MIT 许可证，见 [LICENSE](LICENSE)；裁剪与修改部分 Copyright (c) 2026 Alex6357。
- `bilidown-danmaku-factory` 的 XML->ASS 排版算法源自 [DanmakuFactory](https://github.com/hihkm/DanmakuFactory)（MIT，Copyright (c) 2022 hkm），完整声明见 `crates/bilidown-danmaku-factory/THIRD-PARTY-NOTICES.txt` 与 `LICENSE-DanmakuFactory`。
- 其他第三方与上游致谢详见 [NOTICES.md](NOTICES.md)。

## 目录结构

```text
crates/
  bilidown-core/             B 站直播解析、登录凭据、基础 HTTP 工具
  bilidown-danmaku/          B 站直播弹幕录制客户端（XML）
  bilidown-danmaku-factory/  XML -> ASS 转换
  bilidown-cli/              CLI / 录制调度 / SQLite / REST API / 内嵌 WebUI
```
