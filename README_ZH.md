<div align="center">

# SoTa

**使用 Rust 编写的超轻量汽水音乐（SodaMusic）终端客户端。**

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows)](https://github.com/Anon2Tokyo/SoTa)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](./LICENSE)

[English](./README.md) | 简体中文

</div>

---

## 特性

- **极致轻量** — 播放时内存仅约 **10–30 MB**（官方 Electron 客户端约 480 MB+），Release 单文件体积约 4.4 MB。
- **HTTP Range 流式播放与后台预读** — 基于 512 KB 分片边下边解边播，配合后台异步预读（内存缓存上限 3 MB），起播快且不卡顿。
- **纯 Rust 解密与音频管线** — 进程内完成 CENC AES-128-CTR 解密（`aes`/`ctr`）、容器解复用与解码（`symphonia`）及音频输出（`rodio`）。
- **核心听歌体验完备** — 搜歌、私人漫游电台（自动续杯）、我的歌单、同步歌词、顺序/单曲/随机播放模式、红心收藏、后台下载。
- **扫码与 Cookie 登录** — 终端内直接渲染登录二维码，支持 `2046` 二次人机验证桥接窗口，亦支持手动导入 Cookie。
- **实时资源监控** — 顶栏实时展示进程工作集 / 私有内存占用。

## 环境要求

- **Windows 10 / 11**
- **Rust**（1.75+）与 **Cargo**
- **Node.js**（18+）— 仅在需要对 API 请求签名时按需调用，用完即退（听歌时 0 MB 驻留）
- **本地已安装官方汽水音乐桌面端** — **无需启动**，SoTa 仅按需读取其本地的 `bdms.node` 签名模块。本仓库不分发任何官方专有二进制文件。

## 快速开始

```powershell
git clone https://github.com/Anon2Tokyo/SoTa.git
cd SoTa
cargo build --release
.\target\release\sota.exe
```

可选：运行命令行冒烟测试：

```powershell
.\target\release\sota.exe --smoke-test "Beautiful World"
```

## 快捷键

| 按键 | 功能 |
| --- | --- |
| `/` | 搜索歌曲（`Enter` 确认，`Esc` 取消） |
| `f` | 开启 / 刷新私人漫游电台 |
| `Tab` | 切换 歌曲列表 / 我的歌单 |
| `j` / `k` 或 `↑` / `↓` | 上下移动光标 |
| `Enter` | 播放选中歌曲 / 打开选中歌单 |
| `Space` | 播放 / 暂停 |
| `←` / `→` | 快退 / 快进 5 秒 |
| `n` / `p` | 下一首 / 上一首 |
| `m` | 切换播放模式（顺序 / 单曲循环 / 随机） |
| `+` / `-` | 增大 / 减小音量 |
| `s` | 收藏 / 取消收藏（红心） |
| `d` | 后台下载当前播放歌曲至 `downloads/` |
| `L` | 扫码登录 |
| `c` | 手动设置 Cookie |
| `r` | 刷新账号信息与歌单 |
| `q` | 退出 |

## 配置说明

首次启动会自动在工作目录生成 `sota.json`（请勿将该文件提交至公开仓库）。

| 配置项 / 环境变量 | 说明 |
| --- | --- |
| `cookie` / `SODA_COOKIE` | 账号登录态 Cookie（扫码登录后自动写入） |
| `bdms_path` / `QISHUI_BDMS_PATH` | 本地 `bdms.node` 路径（默认自动探测常见安装目录） |
| `volume` | 持久化音量设置（`0.0` – `1.5`） |

## 架构概览

```text
sota.exe (Rust)
├── TUI (ratatui + crossterm) ── 同步歌词、歌单视图、实时内存显示
├── API & Auth (reqwest + tokio) ── 按需拉起 bridge/bdms-signer.mjs 完成签名
├── Stream Engine (RangeReader + Read-Ahead) ── 512 KB 分片，3 MB LRU 缓存上限
└── Audio Engine (AES-128-CTR + Symphonia + Rodio) ── 边下边解边播
```

## 免责声明

本项目为个人学习与研究用途的开源终端客户端，与字节跳动 / 汽水音乐无任何关联。本仓库**不包含**任何官方专有二进制文件，亦不提供任何绕过会员权限、版权保护或人机验证的功能。请尊重音乐版权并遵守汽水音乐服务条款。

## 开源协议

基于 [MIT License](./LICENSE) 开源。
