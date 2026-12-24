# BunnyZip

一个自用的 Windows 桌面解压缩软件：Tauri 2 + 自研前端（原生 HTML/CSS/JS）+ 7z.dll FFI，界面简洁、无广告、无捆绑。

## 功能

- 压缩 / 解压 / 预览：支持 zip、7z、rar、iso、wim 等 7-Zip 支持的格式；列表与网格（图片缩略图）两种视图
- 压缩包管理：加密 / 更改密码 / 取消加密（AES-256）、重命名条目、复制粘贴、修复压缩包、扫描可疑条目
- 密码管理器：密码由 Windows DPAPI 加密后保存在本机
- 系统集成：右键菜单（解压 / 快速压缩等）、文件关联与图标、命令行 `--extract-here` / `--extract-to` / `--quick7z` / `--quickzip`
- 体验：浅色 / 深色主题、可拖拽调整的列宽与信息面板、独立进度小窗、拖放压缩包到窗口直接打开

## 目录结构

| 目录 | 说明 |
| --- | --- |
| `archiver/` | 全部源码：`src-tauri/`（Rust 后端）、`dist/`（主界面 `index.html` + 进度小窗 `progress.html` + 字体/图标）、`installer/`（NSIS 安装脚本）、`ctxdll/`（右键菜单 COM 组件）、`shell/`（Win11 稀疏包清单） |
| `BunnyZip/` | 运行目录：`7z.dll`、`WebView2Loader.dll`、`bunnyzip_ctx.dll`、图标与许可文件（`BunnyZip.exe` 与安装包为构建产物，不入库） |
| `vendor/7zip/` | 7-Zip 官方 DLL / EXE 与许可 |
| `tools/` | 调试脚本 `devtools/`、windres 包装器源码 `windres-wrap/`（`mingw64/`、`nsis/` 工具链不入库） |
| `assets/`、`prototypes/` | 图标源素材与 UI 原型 |

## 构建

```bash
export PATH="$PWD/tools/mingw64/bin:$PATH"
cd archiver/src-tauri
cargo build --release --features custom-protocol
cp target/release/bunnyzip.exe ../../BunnyZip/BunnyZip.exe
```

详细步骤（工具链准备、安装包制作、单测、CDP 调试）见 [BUILD.md](BUILD.md)。

## 许可

7-Zip 组件遵循其自带许可（见 `BunnyZip/7z-License.txt` 与 `vendor/7zip/License.txt`）；界面字体为 HarmonyOS Sans（见 `archiver/dist/fonts/`）。
