# BunnyZip

**现代、美观、简洁、轻快的压缩工具。**

BunnyZip 是一款面向当下审美的 Windows 压缩软件，完全免费。告别传统压缩软件陈旧繁杂的界面，以现代极简设计呈现：支持深色与浅色主题，布局干净有序，优雅耐看，上手自然。

## 特点

- **精致现代界面**：信息分区清晰，文件列表、压缩信息、参数面板一目了然，浏览长列表时舒适不杂乱。
- **稳定高效处理**：支持 zip、7z、rar、iso、wim 等主流格式，快速读取、测试、解压，实时显示压缩率。
- **安全加密归档**：支持 AES-256 加密创建压缩包，可更改密码或取消加密，保护图纸、项目资料等敏感文件。
- **一体化文件管理**：内置图片预览、完整性测试、添加/删除文件、修复压缩包、单独解压，不必来回切换文件夹。

---

**A modern, beautiful, clean, and lightweight archive tool.**

BunnyZip is a free archive manager for Windows, designed for modern taste. Leave dated, cluttered interfaces behind: a minimal, refined design with dark and light themes — a clear, elegant layout with a natural learning curve.

- **Refined, modern interface**: Clear sections for files, archive info, and options — comfortable to browse even in long lists.
- **Fast and reliable**: Supports zip, 7z, rar, iso, wim and more — quick to read, test, and extract, with real-time compression ratio.
- **Secure archiving**: Create AES-256 encrypted archives, change passwords, or remove encryption to protect drawings and project data.
- **All-in-one file management**: Image previews, integrity tests, add/delete files, archive repair, and per-file extraction — no jumping between folders.

## 目录结构

| 目录 | 说明 |
| --- | --- |
| `archiver/` | 全部源码：`src-tauri/`（Rust 后端）、`dist/`（主界面 `index.html` + 进度小窗 `progress.html` + 字体/图标）、`installer/`（NSIS 安装脚本）、`ctxdll/`（右键菜单 COM 组件）、`shell/`（Win11 稀疏包清单） |
| `BunnyZip/` | 运行目录：`BunnyZip.exe`、`7z.dll`、`WebView2Loader.dll`、`bunnyzip_ctx.dll`、图标与许可文件；最新安装包 `BunnyZip-Setup-0.3.15-beta.exe` 随仓库提供（`BunnyZip.exe` 为构建产物，不入库） |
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

BunnyZip 自有源码（不含第三方库与 7-Zip 组件）采用 **MIT** 许可；项目 Logo、应用图标与文件关联图标采用 CC BY-ND 4.0 许可。完整条款见 [License.md](License.md)。

- 7-Zip 组件（`BunnyZip/7z.dll`、`vendor/7zip/` 等）遵循 7-Zip 许可（GNU LGPL + unRAR 限制条款等，见 `BunnyZip/7z-License.txt` 与 `vendor/7zip/License.txt`）
- 界面字体 HarmonyOS Sans 遵循华为 HarmonyOS Sans 字体许可协议
- 其余第三方库遵循各自原始许可
