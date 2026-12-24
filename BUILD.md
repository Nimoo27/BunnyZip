# BunnyZip 项目迁移包（2026-12-23）

自用 Windows 解压缩软件：Tauri 2 + 自研前端（`archiver/dist/`）+ 7z.dll FFI。

## 包内目录

| 目录 | 说明 |
| --- | --- |
| `archiver/` | 全部源码：`src-tauri/`（Rust 后端）、`dist/`（`index.html` 主界面 + `progress.html` 独立进度小窗 + 字体/图标）、`installer/BunnyZip.nsi`（NSIS 安装脚本）、`ctxdll/`（右键菜单 COM 组件）、`shell/`（Win11 稀疏包清单） |
| `BunnyZip/` | 可直接运行的成品目录：`BunnyZip.exe`、`BunnyZip-Setup-1.3.5.exe`、`7z.dll`、`WebView2Loader.dll`、`bunnyzip_ctx.dll`、`icons\`、`shell\`、许可文件 |
| `vendor/7zip/` | 7-Zip 官方 DLL/EXE 与许可（构建与运行依赖 `7z.dll`） |
| `tools/mingw64/bin/` | 构建时只需其中的 `windres.exe` 及依赖 DLL（已随包提供，无需另装 MSYS2/MinGW） |
| `tools/windres-wrap/` | `windres.exe` 预处理兼容包装器源码（迁移包缺 `cc1.exe`，见下方「工具链说明」） |
| `tools/nsis/nsis-3.11/` | 打包安装程序用的 `makensis.exe` |
| `tools/rustup-init.exe` | 新电脑未装 Rust 时用于安装 |
| `tools/devtools/` | CDP 调试脚本（`eval.py` / `cdp.py`） |
| `assets/icons-src/` | 文件关联图标的原始 PNG（及 PSD）素材 |
| `prototypes/` | UI 原型 HTML |
| `.workbuddy/memory/` | 开发记录（2026-12-22.md、2026-12-23.md），含踩坑与关键结论 |

## 新电脑准备

1. 安装 Rust（GNU 工具链 `x86_64-pc-windows-gnu`）：
   - 运行 `tools\rustup-init.exe`，或已装 rustup 时执行 `rustup default stable-x86_64-pc-windows-gnu`
   - 原开发机版本：rustc/cargo 1.100.1，任何较新的 stable 均可
2. WebView2 Runtime：Win11 自带，Win10 通常已装（没有则装 Evergreen Runtime）
3. 解压本包推荐用 7-Zip 或 Windows 11 资源管理器
4. 可选：Node.js（仅用于 `node --check` 校验前端 JS 语法）、Python（运行 `tools/devtools` 调试脚本）

> 无需安装 Visual Studio：`.cargo/config.toml` 已配置 `linker = "rust-lld"` + `link-self-contained=yes`。

## 构建 exe

Git Bash（进入解压出来的项目根目录）：

```bash
export PATH="$PWD/tools/mingw64/bin:$PATH"
cd archiver/src-tauri
cargo build --release --features custom-protocol
cp target/release/bunnyzip.exe ../../BunnyZip/BunnyZip.exe
```

Windows 终端（cmd）：

```bat
set PATH=%CD%\tools\mingw64\bin;%PATH%
cd archiver\src-tauri
cargo build --release --features custom-protocol
copy /Y target\release\bunnyzip.exe ..\..\BunnyZip\BunnyZip.exe
```

注意：

- **必须加 `--features custom-protocol`**，让前端资源嵌入 exe；直接 `cargo build` 是 dev 模式，窗口会空白。
- **工具链说明（windres 包装器）**：迁移包里的 `tools/mingw64/bin/` 只有 bin，缺 gcc 的 `lib/gcc/.../cc1.exe` 及 `libwinpthread-1.dll`、`libgcc_s_seh-1.dll`，GNU windres 默认调 gcc 预处理 `.rc` 会报 `preprocessing failed`。现 `tools/mingw64/bin/windres.exe` 是 Rust 写的小包装器（源码 `tools/windres-wrap/windres_wrap.rs`），真正程序改名为同目录 `windres-real.exe`；包装器调用它并加 `--preprocessor <自身>`，预处理器模式把 `.rc` 原样输出（Tauri 生成的 `resource.rc` 无 `#include`/`#ifdef`）。**不要把 `windres-real.exe` 改名回 `windres.exe` 覆盖包装器**；需要重编包装器时：`rustc -O tools/windres-wrap/windres_wrap.rs -o tools/mingw64/bin/windres.exe`。
- 首次构建会联网下载 crates。`archiver/src-tauri/.cargo/config.toml` 与 `archiver/ctxdll/.cargo/config.toml` 使用 `rsproxy.cn` 稀疏镜像；若不可用，删掉该配置文件改用官方源，或换成其他镜像。
- 覆盖 `BunnyZip.exe` 前先结束正在运行的 BunnyZip 进程（否则文件被占用）。
- 运行目录必须具备 `7z.dll` 与 `WebView2Loader.dll`（缺后者进程会 0xC0000135 静默退出）。

## 重新打包安装程序

```bash
cd archiver/installer
../../tools/nsis/nsis-3.11/makensis.exe BunnyZip.nsi
```

输出 `BunnyZip/BunnyZip-Setup-<版本>.exe`（版本取 `BunnyZip.nsi` 的 `APP_VERSION`，含 `icons\*.ico`）。除非用户明确要求，平时无需重打安装包。

- Git Bash 下若路径被自动转换导致报错，前面加 `MSYS2_ARG_CONV_EXCL='*'`。
- `BunnyZip.nsi` 文件必须保留 **UTF-8 BOM**（脚本含中文，无 BOM 会被 makensis 按 ACP 读取而乱码）。

## 可选：重编右键菜单 COM DLL

```bash
cd archiver/ctxdll
cargo build --release
cp target/release/bunnyzip_ctx.dll ../../BunnyZip/
```

（`src/bin/comtest.rs` 是 COM 逻辑测试工具，可用于手动验证。）

## 调试（可选）

需要看页面 / 跑 JS 时，启动前设置环境变量开放 CDP：

```
WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222 --remote-allow-origins=* --no-sandbox
```

- `python tools/devtools/eval.py <js文件> main` 在主窗口执行 JS；目标换成 `progress` 即进度小窗。
- 需要较新版本的 WebView2 才支持 `--remote-debugging-port`。

## 1.2.0 新增功能与配置

菜单所有原「原型占位」项均已接入真实实现：

- **最近文件 / 清除最近记录**：`recent.json`（`%APPDATA%\com.rin75.bunnyzip\recent.json`，最多 12 条），打开/另存/粘贴后自动刷新，文件不存在标「已丢失」。
- **另存为**（Ctrl+Shift+S）：复制当前包到新路径并切换为当前包，写入最近记录。
- **删除压缩包**（Ctrl+Delete）：走 `SHFileOperationW` 移入回收站（不永久删除），失败自动恢复。
- **重命名**（F2）：基于 7z `IArchiveUpdateCallback` 的 `newData=0 && newProps=1` 改名压缩包内条目（7z/zip 通用），保留原条目压缩数据；校验非法字符与重名。
- **复制 / 粘贴**（Ctrl+C / Ctrl+V）：复制压缩包内条目，可跨压缩包粘贴到目标目录（自动解压到临时目录后写回），重名追加 ` (2)`。
- **压缩包注释**（Ctrl+M）：7z 格式本身无压缩包级注释，条目注释也只读，故存本机 `comments.json`（按压缩包路径），清空即删除。
- **修复压缩包**：逐条 `extract_some` 到临时目录，成功的条目重建为 7z（zip 输出 zip），带进度与取消，返回恢复/跳过数量。
- **扫描恶意软件**：本地启发式（可执行/脚本扩展名、双扩展名伪装、autorun.inf、RTL 控制字符、隐藏/系统属性、尾部点/空格），结果列表可一键移除可疑条目。
- **检查更新**：WinHTTP 请求更新源 JSON 清单 `{version,url,notes}`。更新源按顺序读取环境变量 `BUNNYZIP_UPDATE_URL` 或文件 `%APPDATA%\com.rin75.bunnyzip\update_url.txt` 第一行；未配置时显示「离线版本检查」并只比较本地版本。
- **标题栏拖拽**：不再用 `data-tauri-drag-region`（`startDragging()` 在 Windows 无边框透明窗下会卡住/粘鼠标），改为前端指针事件 + `outerPosition()`/`setPosition()` 手动移动（按 `devicePixelRatio` 换算，rAF 节流，`pointerup/pointercancel/lostpointercapture/blur/visibilitychange/(buttons&1)===0` 兜底停止，双击最大化）。`progress.html` 同样处理。**`capabilities/default.json` 必须包含 `core:window:allow-set-position` 与 `core:window:allow-outer-position`**，否则 `setPosition` 会因 ACL 被拒而拖不动。

可选单测（需带 mingw PATH；旧的 sevenz 测试已补 `Conflict::Overwrite` 参数）：

```bash
cd archiver/src-tauri
cargo test --release --bin bunnyzip scan::tests::flags_risky_entries
cargo test --release --bin bunnyzip update::tests::compares_versions
```

## 1.3.0 新增功能与改动

> 1.3.0 已打包为 `BunnyZip/BunnyZip-Setup-1.3.0.exe`（2026-12-24 10:09，含上述全部改动与隐藏启动收尾修复），旧 1.2.0 安装包已移除。

- **网格视图缩略图**：所有网格缩放级别（`zoomLevel > 0`）都显示图片缩略图，列表视图（level 0）不显示；`flushThumbs` 统一按 320 取图，`IntersectionObserver` 懒加载。
- **设置界面新布局**：左侧分类导航（外观 / 压缩 / 系统集成）+ 实时搜索（`#setSearch` / `#setNav`），右侧卡片列表（图标 + 名称 + 描述 + 控件/开关），主题改为 `#themeSeg` 分段按钮（跟随系统 / 浅色 / 深色）。设置项本身不变。
- **启动不闪主窗**：`tauri.conf.json` 主窗 `visible:false`，`setup` 钩子里对非隐藏启动再 `show/focus`；右键「解压到 / 解压到当前 / 快速压缩」（`--extract-here` / `--extract-to` / `--quick7z` / `--quickzip`）走 `start_hidden`，只显示进度小窗；前端前置步骤失败/取消时调 `show_main_window`（`ensureMainVisible`）兜底显示主窗。
- **进度小窗整窗可拖**：`progress.html` 的 `initDrag` 改为 `document` 级 `pointerdown`，除 `button` / 滚动条（`.prog-files` 与卡片右侧 10px）/ `.prog-error` 外，卡片与窗口透明边距都能拖动；指针捕获挂在 `documentElement`，拖拽期间 `body` 加 `.prog-dragging`。**光标保持普通箭头，不用 `grab/grabbing`**（与主窗口标题栏一致）。
- **进度窗文件列表可滚动**：`.prog-files` `max-height:148px; overflow-y:auto`，`MAX_ROWS=200`，距底 <44px 时新条目自动滚到底。
- **加密压缩包**：命令 `encrypt_archive(password, level)`，仅支持 7z/zip：解压到临时目录后按原格式带密码重压（zip 用 `em=AES256`，7z 用 `he=true`），校验、备份旧包、失败回滚；临时输出必须保留目标扩展名（`encnew.<fmt>`），否则 7z.dll 不按对应格式处理器识别。前端 `#encryptOverlay` 弹窗，菜单「工具 → 加密压缩包…」；进度窗 `kind:'encrypt'`（标题「正在加密」，复用 `compress` 通道）。
- **表头列宽可拖拽**：每个 `.th` 追加 `.col-resizer` 手柄，pointer 事件改 `--cols` 像素宽，持久化到 `localStorage` 的 `bunnyzip.colwidths.v1`，双击手柄恢复默认；点手柄不触发排序。
- **最大化按钮状态**：`#winMax` 内分 `#winMaxIcon` / `#winRestoreIcon`，窗口 `onResized` 后按 `isMaximized()` 切换图标与提示（「最大化」↔「向下还原」）。
- **右键/CLI 流程收尾不再弹主窗**：`AppState` 记录 `cli_hidden_origin`（启动时 `start_hidden`）与 `progress_from_hidden`（`progress_open` 时快照）；隐藏来源的流程在 `progress_close` 时直接 `app.exit(0)`，不再 `show` 主窗口。同名冲突弹窗（在主窗口 DOM 里）会先 `progress_show_main()` 显示主窗，选择后 `progress_open` 再隐藏主窗；只有 `show_main_window()`（前置失败/取消，用户需要回到主窗操作）才会清除 `cli_hidden_origin`。密码提示的 `progress_show_main` 不清除来源标记。
- **关闭窗口的进程收尾**：`on_window_event` 里主窗口 `CloseRequested` → `app.exit(0)`（隐藏的进度小窗常驻，否则关主窗后进程会残留后台）；进度小窗 `CloseRequested`（Alt+F4）被拦截并发 `progress-close-request` 给前端走统一的取消+`progress_close` 流程（前端 `boot()` 监听该事件）。
- **已在主窗口内（非 CLI）触发时行为不变**：关闭进度小窗仍回到主窗口；主窗口 X 关闭即退出进程。
- **右键菜单实际启动的是安装目录的 exe**（`C:\Program Files\BunnyZip\BunnyZip.exe`），更新 `BunnyZip/BunnyZip.exe` 后还必须把安装目录的 exe 同步替换（需管理员权限或重打安装包），否则右键仍走旧版会闪主窗。
- **进度窗拖拽验证**（隔离实例 + CDP `Input.dispatchMouseEvent`）：标题/百分比/图表/文件列表/透明边距均可拖且松手即停；关闭、取消/底部按钮、文件列表滚动条不触发拖拽；文件列表滚轮仍可滚动。CDP 合成事件的 `screenX` 会带 DPI 倍率，移动像素数看起来偏大，真实鼠标为 1:1。
- **CLI 隐藏主窗验证**：`BunnyZip.exe --extract-to <zip>` 实测主窗 `isVisible()===false`、进度窗 `visible===true`，压缩包内容正常解压到同名子目录。用 Win32 `IsWindowVisible` 3ms 轮询复核：`--extract-to` / `--quick7z` 全程主窗口从未可见，完成后点小窗「关闭」进程 0.05s 内以 code 0 退出；同名冲突时主窗仅用于展示冲突弹窗，选完后隐藏，完成后同样直接退出。

## 1.3.1 新增功能与改动

> 版本规则：每次修改都递增补丁号（1.3.0 → 1.3.1 → …）。1.3.1 安装包 `BunnyZip/BunnyZip-Setup-1.3.1.exe`（含 1.3.1 exe）。

- **窗口描边 + 激活阴影**：主窗改为透明 26px 阴影边距（`--win-gap`）+ `.window` 1px `#3e3f42` 描边（`--win-border`）；窗口激活时 `body.win-active .window` 投影 `--win-shadow`，失焦去掉（`onFocusChanged` + DOM focus/blur 兜底）；最大化加 `body.win-maximized` 去边距/圆角/阴影。边距里放 8 个 `.win-resize` 热区（光标 `ns/ew/nwse/nesw-resize`），pointerdown 调 `startResizeDragging(dir)`（需要 capability `core:window:allow-start-resize-dragging`）；`--win-gap` 在最大化时归零，`.drop-hint` inset 跟着 `--win-gap` 走。
- **加密压缩包缩略图**：`image_thumbnails` 增加 `password` 参数；无密码/错密码时 `extract_flat` 的「密码错误」向上抛出（不再静默返回空）；验证成功后后端把密码写回当前 `Archive`（后续打开/解压不再重复要密码）。前端 `flushThumbs` 遇密码错误先静默尝试密码管理器里保存的密码，再弹 `askPassword` 输入（支持重试，取消后本归档不再重复弹窗）；`resetThumbs` 清空 `thumbPwDeclined`/`thumbSavedState`；`openEntry` 成功后调 `retryThumbs()` 补拉网格缩略图。
- **右键菜单健壮性**：Win11 新式稀疏包注册失败时，清掉半边注册（CLSID/MARKER）并自动退回传统 HKCU verb（Win11 位于「显示更多选项」），返回 `new_menu=false` 与失败原因；`--register-menu` 失败改为打印原因并以退出码 1 结束，NSIS 安装器检查退出码并在交互安装时弹窗提示（不再静默成功）；`--unregister-menu` 失败同样非零退出。

## 1.3.2 修复：旧式右键菜单二级子菜单不展开

> 安装包 `BunnyZip/BunnyZip-Setup-1.3.2.exe`（含 1.3.2 exe）；旧的 1.3.1 安装包已删除。

- **根因**：传统（Win10 / Win11「显示更多选项」/ 新式注册失败回退）右键菜单里，1.3.1 的 `write_legacy` 在父键写了 `SubCommands = ""` 并把子项放在父键自己的 `shell\<verb>` 下。`SubCommands` 只接受分号分隔的**系统内置命令名列表**（空串表示没有子命令），Explorer 不会把父键下的 `shell` 子项当作子菜单，所以只显示一级「BunnyZip」且悬停不展开。
- **修复**：父键改 `ExtendedSubCommandsKey` 指向独立容器键（`HKCU\Software\Classes\BunnyZip.Menu.File` / `BunnyZip.Menu.Bg`），子项（`compress` / `to7z` / `tozip`）放在容器键的 `shell\<verb>` 下，各自带 `MUIVerb`、`Icon`、`command`；父键默认值留空（不设），不再写 `SubCommands`。这是 Win7 起官方支持的级联菜单写法，且 HKCU 免提权。`remove_legacy_keys` 同步删除两个容器键；覆盖安装时 `--register-menu` 会先清旧键再按新结构重写。
- **验证**：新增单测 `ctxmenu::tests::legacy_cascade_shape`（`cargo test --release legacy_cascade_shape`）校验父键与两个容器键、三组子项及 `command` 键结构后清理。旧菜单实际悬停展开需在 Win10 机器上目测确认。

### 1.3.3 补充：文件夹右键补上 BunnyZip

- 传统菜单的 `Software\Classes\*\shell` 只匹配文件、不匹配文件夹，`write_legacy` 之前只写了 `*`、`Directory\Background`，漏了 `Directory\shell`（`DIR_KEY` 常量早就有但没写入），所以旧菜单下文件夹图标右键完全没有 BunnyZip。
- 现在 `write_legacy` 也会写 `Software\Classes\Directory\shell\BunnyZip`，`ExtendedSubCommandsKey` 复用 `BunnyZip.Menu.File`（`%1` 对文件夹同样展开为文件夹路径），子项为 添加到压缩包… / 压缩为 .7z / 压缩为 .zip。Win11 新式菜单的 AppxManifest 本来就有 `Directory` 项，不受影响。单测补了 `DIR_KEY` 断言。

## 1.3.4 进度小窗取消置顶 + 最小化按钮；右键菜单全部平铺为一级

> 安装包 `BunnyZip/BunnyZip-Setup-1.3.4.exe`（含 1.3.4 exe、新版 bunnyzip_ctx.dll、清单 1.2.0.0）。

- **进度小窗**：`tauri.conf.json` 的 progress 窗口 `alwaysOnTop:false`、`skipTaskbar:false`（取消置顶后可被其他窗口盖住；显示到任务栏，最小化后能从任务栏点回来）；`progress_open` 里补 `set_always_on_top(false)` + `unminimize()`，`progress_resume` 补 `unminimize()`；`progress.html` 标题栏右侧新增 `#progMin` 最小化按钮（调用 `getCurrentWindow().minimize()`，加入拖拽 IGNORE 列表），与关闭按钮并排放在 `.prog-winbtns`。
- **Win11 新式菜单（ctxdll + AppxManifest）**：去掉 `BunnyZip` 父菜单与 `EnumSubCommands`。7 个独立 CLSID（`...1B01`~`...1B07`：open / extract-here / extract-to / compress / quick7z / quickzip / bg-open）各自实现单个一级命令；`GetFlags` 恒 `ECF_DEFAULT`，`GetIcon` 统一返回 exe 图标，`EnumSubCommands` 恒 `E_NOTIMPL`；`AppxManifest.xml` 版本 1.2.0.0，`*` 注册 6 个 Verb（解压三项用 `ECS_HIDDEN` 在非压缩包上隐藏）、`Directory` 注册 3 个压缩项、`Directory\Background` 注册 4 项（打开 BunnyZip + 3 个压缩项）；`ctxmenu.rs` 的 `ALL_CLSIDS` 同步 7 个 CLSID 的 InprocServer32 注册/清理。
- **传统菜单（Win10 / Win11 回退）**：`write_legacy` 不再写父菜单/级联容器，直接在 `*\shell`、`Directory\shell` 写 `BunnyZipQuick7z`（压缩为 .7z）/ `BunnyZipQuickZip`（压缩为 .zip）/ `BunnyZipCompress`（添加到压缩包…），`Directory\Background\shell` 写 `BunnyZipBgQuick7z` / `BunnyZipBgQuickZip` / `BunnyZipBgCompress`；压缩包扩展名的解压三项保持原样（各扩展名下各 3 个一级项）。`remove_legacy_keys` 同时清理旧父菜单/容器键（`BunnyZip`、`BunnyZip.Menu.*`）和新平铺键；单测 `legacy_flat_shape` 覆盖。
- **验证**：`cargo test --release legacy_flat_shape` 通过；python ctypes 直接 `DllGetClassObject` 调用 7 个新 CLSID 验证标题/图标/状态/无子命令；隔离实例 CDP 验证进度窗 `topmost=false`、最小化 `IsIconic=true`、`progress_resume` 恢复、标题栏截图正常。

## 1.3.5 修复菜单栏无法点击；从 GitHub Releases 检查并自动更新；视图切换图标动效

> 安装包 `BunnyZip/BunnyZip-Setup-1.3.5.exe`（含 1.3.5 exe、自动更新完成后自动重启的新版安装脚本）。

- **菜单栏点不开（根因 + 修复）**：菜单并入标题栏后，`.menu-root` 是普通 `div`，标题栏自定义拖拽逻辑 `isInteractiveTarget(t)` 只排除了 `button, input, select, textarea, a, .search, .win-controls, .icon-btn`，按下菜单时 `pointerdown` 被当成拖拽起点并 `setPointerCapture`，随后的 `click` 被吞掉。选择器补上 `, .menubar` 后文件 / 编辑 / 视图 / 工具 / 帮助全部可点、悬停可切换菜单、菜单项可触发动作。
- **视图切换图标 hover 动效**：列表按钮 `:first-child:hover svg path` 三条 `path`（`M9 6h11M9 12h11M9 18h11` 拆成 3 条）依次从右往左写出——`@keyframes vsWrite`（`transform-origin: right center`，`scaleX 0→1.02→1`，`opacity 0→1`），`delay 0/.1/.2s`，`.4s cubic-bezier(.3,.85,.3,1)`；网格按钮 `:last-child:hover svg rect` 四格从图标画面外飞入汇聚——`@keyframes vsIn`（`--ox/--oy` = ±12px，按左上/右上/左下/右下分别取 sign；`scale .94 → 1.04 → 1`，`opacity 0→1`），`delay 0/.055/.11/.165s`，`.46s cubic-bezier(.22,.85,.3,1)`；靠 svg 默认 `overflow:hidden` 裁切画面外部分。
- **自动更新（GitHub Releases，自研 WinHTTP，不用 tauri-plugin-updater）**：`update.rs` 重写——
  - 检查：先看自定义清单（环境变量 `BUNNYZIP_UPDATE_URL` 或 `%APPDATA%\com.rin75.bunnyzip\update_url.txt` 第一行，JSON 字段 `version/url/notes/asset_url/asset_name/asset_size/sha256`），未配置时查询 `https://api.github.com/repos/Nimoo27/BunnyZip/releases/latest`（取 `tag_name/body/html_url/published_at/assets`，资产名匹配 `BunnyZip-Setup*.exe`，`digest` 去 `sha256:` 前缀）；404 → `configured:false`（仓库暂无 Release），403/429 → 提示 API 限流。版本比较按数字段逐段比。
  - 代理：`WinHttpOpen` 依次尝试环境变量 `HTTPS_PROXY/https_proxy/HTTP_PROXY/ALL_PROXY` → 注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`（`ProxyEnable`/`ProxyServer`，支持 `https=host:port;http=...` 写法 / `ProxyOverride`）→ 直连。`normalize_proxy` 去掉协议前缀与路径；绕过列表过滤掉含 `:`（IPv6、端口）或 `[A-Za-z0-9.*-_<>]` 以外字符的项，否则 `WinHttpOpen` 报 `ERROR_INVALID_PARAMETER`（87）。
  - 下载：`download_update(url, name, sha256)` 保存到 `%LOCALAPPDATA%\com.rin75.bunnyzip\updates\`，302 跟随用 `WinHttpSetOption(88 /* WINHTTP_OPTION_REDIRECT_POLICY */, 2)`；进度节流 80ms 以 `update-progress` 事件 `{done,total}` 推给前端；SHA-256 自实现，校验失败删除文件。
  - 安装：`install_update(path)` 校验路径在 updates 目录且文件名为 `bunnyzip-setup*.exe`，`ShellExecuteW("runas", path, "/S /AUTOUPDATE=1")`，600ms 后 `app.exit(0)`。
  - 安装脚本（`installer/BunnyZip.nsi`）：`!include "StrFunc.nsh"` + `${Using:StrFunc} StrStr`（调用必须写在 include 之后），安装末尾检测 `/AUTOUPDATE=1` 则 `Exec 'explorer.exe "$INSTDIR\${APP_EXE}"'` 降权重启新版（不设 RUNAS 标志，避免以管理员身份重启）。
  - 前端（`index.html`）：启动 4 秒后 `autoCheckUpdate()` 静默检查；「帮助 → 检查更新」手动检查。发现新版本弹「软件更新」（发布页 / 稍后 / 立即更新，无资产时「前往下载」）；下载中弹「正在更新」进度条（`#updProgBar`/`#updProgText`）；完成后「正在安装更新」；失败弹「更新失败」（发布页 / 关闭 / 重试）。`updBusy` 期间 Esc、点遮罩、点「稍后」都不会关闭弹窗。`initUpdateProgress` 必须用 `window.__TAURI__.event.listen`，不能引用脚本后部才 `const` 的 `invoke`（TDZ 会让整段脚本失效）。
- **验证**：Rust 单测 `compares_versions` / `installer_names` / `sha256_vectors` 通过；`#[ignore]` 实测 `live_download_redirect_and_hash`（本地 302 + 进度采样 + 错哈希拒绝）、`live_manifest_override_check`、`live_github_check` 通过；前端用 msedge + mock `__TAURI__` 跑通更新弹窗全流程与失败重试、五个菜单真实点击与悬停切换、视图切换 `animationName` 与延迟。注意：本机实测「检查更新」要有可更新版本，仓库必须发布 Release 并上传 `BunnyZip-Setup-x.y.z.exe` 资产。

## 关键实现备忘

- **独立进度小窗**：`tauri.conf.json` 预声明隐藏窗口 `progress`（`url=progress.html`，560×620，透明无边框置顶，`visible=false`）。`progress_open` 保存 init、隐藏主窗、显示小窗；`progress_finish` 回传结果；`progress_close` 关闭小窗恢复主窗；`progress_show_main` / `progress_resume` 用于中途密码弹窗时切换窗口。不要改成运行命令里动态 `WebviewWindowBuilder::build()`，在 Tauri 2 里会卡死。
- **进度计算**：7z 的 `SetCompleted` 回调是累计已处理字节数，`sevenz.rs` 里用 `cb_done`（取 max）驱动，避免压缩卡 0%/1%、解压提前 100%。
- **同名冲突**：`extract_conflicts` 预扫描 + `#conflictOverlay` 弹窗（覆盖 / 保留两者 / 跳过 / 取消）；`Conflict::Rename` 走 `unique_path` 生成 `name (2).ext`。
- **密码管理器**：`pwmgr.rs` 用 DPAPI（当前用户）加密后写 `%APPDATA%\com.rin75.bunnyzip\passwords.dat`；菜单 `pwmgr` 打开管理弹窗。
- **文件关联**：ProgID `BunnyZip.zip/.7z/.rar/.iso/.wim` + `BunnyZip.Archive`（其余格式通用），`DefaultIcon` 指向 `<安装目录>\icons\*.ico`；图标由 `assets/icons-src` 的 PNG 用 Pillow 转多尺寸 ICO。
- **主题**：设置里 `#themeSeg` 分段按钮切换 `light / dark / system`，跟随系统用 `matchMedia('(prefers-color-scheme: dark)')`；进度小窗按 `init.theme` 同步。
- 更多细节见 `.workbuddy/memory/2026-12-23.md`。
