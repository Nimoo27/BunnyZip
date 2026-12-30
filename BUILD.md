# BunnyZip 项目迁移包（2026-12-23）

自用 Windows 解压缩软件：Tauri 2 + 自研前端（`archiver/dist/`）+ 7z.dll FFI。

## 包内目录

| 目录 | 说明 |
| --- | --- |
| `archiver/` | 全部源码：`src-tauri/`（Rust 后端）、`dist/`（`index.html` 主界面 + `progress.html` 独立进度小窗 + 字体/图标）、`installer/BunnyZip.nsi`（NSIS 安装脚本）、`ctxdll/`（右键菜单 COM 组件）、`shell/`（Win11 稀疏包清单） |
| `BunnyZip/` | 可直接运行的成品目录：`BunnyZip.exe`、`BunnyZip-Setup-1.3.6-inno.exe`、`7z.dll`、`WebView2Loader.dll`、`bunnyzip_ctx.dll`、`icons\`、`shell\`、许可文件 |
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

### 未发布修复（图标白边 / 关于文字 / 启动检查更新 / 压缩包注释 / 分卷入口 / 列表分隔符）

- **图标白边**：图标本身一直是透明底；白圈来自标题栏 `.brand-mark` 的蓝色 `box-shadow` 光晕（浅色主题下泛白）。去掉 `box-shadow` 并改 `object-fit:contain`；关于弹窗图标去掉内联 `object-fit:cover`。
- **关于文字**：去掉 unRAR 限制条款，改为「界面与交互由 BunnyZip 自主实现，压缩与解压由 7-Zip 的 7z.dll 完成（LGPL-2.1 开源许可）。」
- **启动检查更新**：`autoCheckUpdate()` 提前到启动后 1.5s，失败每隔 15s 重试（最多 3 次）；更新弹窗补充「自动下载校验并静默覆盖安装后重启，无需手动卸载重装」说明。
- **压缩包注释**：`sevenz.rs` 通过 `IInArchive::GetArchiveProperty(kpidComment)` 读取内嵌注释 → `ArchiveInfo.comment`；新增 `set_zip_comment`（写入 EOCD 末尾注释，按系统 ANSI 编码以兼容 7z.dll / WinRAR，保留尾部附加数据，临时文件替换）与 `archive_comment_set` 命令；读取时用 `fix_zip_comment` 兼容外部写入的 UTF-8 注释。前端右侧信息面板新增「压缩包注释 / 本机备注」块：有注释直接显示，无注释时可点击添加；zip/jar/apk 写入压缩包本身，其余格式与分卷包保存为本机备注。
- **分卷入口**：文件菜单新增「打开分卷压缩包（.001）…」「新建分卷压缩文件…」；后者打开新建对话框并预设每卷 100 MB、聚焦高亮「分卷压缩」、显示 `.001` 说明；`.001` 加入 `assoc.rs` 的 `ARCHIVE_EXTS`（ProgID `BunnyZip.001`，图标 `generic.ico`），随文件关联一起注册。
- **列表 / 网格分隔符**：列分隔线规则限定为 `.filearea:not(.grid) .row .cell:not(:last-child)`；网格视图 `.cell` 重置 `border-right:none; padding-right:0`。
- **验证**：`cargo test --release -- --skip open_and_extract --skip dbg_hg --skip sysicons --skip live_` 9 项通过（含 `zip_archive_comment_roundtrip`）；msedge + mock 验证注释编辑流程、文件菜单分卷入口、分卷对话框标题/预设与列表/网格截图。

### 未发布修复（第 41 轮：全选 / 注释简化 / 分卷档位 / 面包屑截断 / 侧栏可拖拽 / 禁止选字 / 行内重命名 / 菜单精简 / 主题滑块 / 图标动效 / 表头居中）

- **文件关联全选**：`#assocOverlay` 增加「全选」复选框 `#assocAll`（位于格式列表右上），勾选/取消联动全部格式；列表变化时同步半选（`indeterminate`）状态。
- **右侧注释区简化**：去掉标题栏的「添加」文字按钮与冗长占位提示；有注释时显示注释正文 + 行尾铅笔图标按钮，无注释时显示「铅笔图标 + 添加注释」的可点击占位；由 `renderInspNote` 动态生成，事件委托在 `#inspNoteBody`。
- **分卷档位**：`#compVol` 新增「每卷 3 GB」(3072) 与「每卷 5 GB」(5120)。
- **地址栏长名称省略**：新增 `shortCrumb(text, max)`（中间省略，保留首尾，默认 20 字 / 压缩包名 24 字），应用于 `buildCrumbsHtml` 与 `setCrumbs`；完整名称放入 `title`；CSS 增加 `max-width` + 省略兜底。
- **目录 / 主区分隔线可拖拽**：`.sidebar` 后新增 `.side-resizer`（0 宽热区，悬停显示蓝色分隔线）；`initSidebarResize` 拖拽改侧栏宽度（148–480px，且至少留 360px 给主区），localStorage 记忆 `bunnyzip.sidewidth.v1`，双击恢复 200px，`body.tree-off` 时隐藏。
- **非文本不可选中**：`body{ user-select:none }`，仅输入框/文本域与可复制文本（`.insp-note-text`、`.about-note`、`.upd-notes`、`.result-list`、`.pwd-msg`、`.conflict-list`、`.rename-input` 等）允许 `user-select:text`。
- **行内重命名**：不再弹窗；`startInlineRename` 在选中行 `.cell.name` 内插入 `.rename-input`，自动聚焦并选中主文件名（不含扩展名）；Enter / 失焦提交、Esc 取消、空名提示；IME 组合输入期间不误提交；列表与网格视图均支持；重命名执行逻辑抽为 `doRowRename`。
- **删除分卷打开入口**：移除文件菜单「打开分卷压缩包（.001）…」及 `openVolumeFile`（`.001` 已在打开对话框过滤与文件关联中，可双击/拖入/打开对话框直接打开）；保留「新建分卷压缩文件…」。
- **主题分段滑块动画**：`.theme-seg` 增加 `.theme-seg-ind` 绝对定位滑块，选中项变化时 `transform/width` 0.3s 过渡；`updateThemeSegInd` 在 `applyTheme`、打开设置（rAF）与窗口缩放时同步位置。
- **设置导航**：去掉选中项左侧蓝色竖条（`inset box-shadow`），分类图标加入悬停形变动画（外观旋转、压缩轻弹、系统盾牌轻晃）。
- **搜索框悬停动效**：标题栏 `.search` 与设置内 `.set-search` 悬停时放大镜旋转放大并变主题蓝，边框 / 背景过渡，`Ctrl K` 键帽轻浮。
- **表头**：`.table-head` 加高至 `min-height:32px` 并 `align-items:center`（垂直居中），所有 `.th` 文字水平居中（含名称与数值列），去掉底部多余内边距。
- **验证**：msedge + mock 验证注释空/有内容两种渲染与编辑弹窗、长名称面包屑、F2 行内重命名（列表与网格、Esc/Enter）、侧栏拖拽 +80px、文件关联全选、分卷档位、菜单项移除、主题滑块位置/过渡、表头高度与对齐、`body user-select:none`，无页面错误；截图目视确认版式。

### 未发布修复（第 42 轮：多开 / 拖放根因 / 嵌套打开与切换提速 / 智能解压 / 密码管理器重做 / 浅色 hover / 滚动条 / 进度末行 / 路径栏去提示）

> 版本仍 `1.3.5`（未推送）。已重打本地测试包 `BunnyZip/BunnyZip-Setup-1.3.5-fixes.exe`（约 28.96 MB，含最新 exe、ctxdll 与 1.2.1.0 清单；已发布的 `BunnyZip-Setup-1.3.5.exe` 未覆盖）。`C:\Program Files\BunnyZip` 因普通权限不可写尚未覆盖；当前 Win11 稀疏包已重注册为 `1.2.1.0`，`InstallLocation` 指向仓库 `BunnyZip/shell`、`ExternalLocation` 指向仓库 `BunnyZip`（右键菜单立即使用新版 exe/dll，含「智能解压」；Explorer 若缓存菜单列表需重启资源管理器后生效）。运行安装包装到 `C:\Program Files\BunnyZip` 会由 `--register-menu` 自动把菜单切回安装目录。

- **拖拽打开压缩包修复（根因级）**：实测光标下最顶层是 `Chrome_RenderWidgetHostHWND`（属主为 WebView2 浏览器进程 pid，非主程序），OLE 只在同进程内向上查 `IDropTarget`；wry 一次性 `EnumChildWindows` 早于子窗口 reparent/创建，加上 `SetAllowExternalDrop(false)` 使 Chromium 自己注册的目标失效，最终两边都不收（上游 wry #1639/#1638）。`tauri.conf.json` 给 main 窗口设 `dragDropEnabled:false`；新增 `src-tauri/src/native_drop.rs`：关闭 WebView2 外部拖放后，在主线程 `SetWinEventHook`（CREATE/SHOW/PARENTCHANGE）+ 多次延迟补扫，把自定义 `IDropTarget` 注册到主窗口全部后代 HWND（含跨进程 `Chrome_RenderWidgetHostHWND`）与根窗口（保持强引用，按 HWND 去重），发出与 Tauri `emit_to_webview` 完全一致的 `tauri://drag-enter/over/drop/leave`（`emit_filter` 匹配 Webview/WebviewWindow label=`main`）。支持长路径回退 `SHCreateShellItemArrayFromDataObject`，Drop 用 `DragFinish` 释放 HDROP、其余用 `ReleaseStgMedium`。`Cargo.toml` 新增 Windows 依赖 `windows 0.62`（含 `Win32_Graphics_Gdi`/`Win32_System_Com_StructuredStorage` 等特性）与 `webview2-com 0.39`、`windows-core 0.62`（复用 lock 中已有版本，未升任何依赖版本）。
- **包内双击文件/图片打开慢（根因级）**：旧逻辑每次 `open_entry` 都重新 `open_with_password`，拉起看图前同步解 3 张图，随后后台对剩余每张图**单独** `extract_flat`（固实包每解一张都从头重解固实块 + 深拷贝整表 `entries`）且不可取消——大量图片形成 O(N²) 解压风暴拖慢下一次双击。现改为：`ExtractInner.entries`/`Archive.entries` 改 `Arc<Vec<Entry>>`（`extract_indices` 不再整表深拷贝）；`AppState` 新增带缓存键（路径+mtime+大小）+密码的 `open_arch`（前台）与 `bg_open_arch`（后台）缓存及 `open_bg_cancel` 取消令牌；图片只解当前这一张立即 `shell_open`，已解过且大小一致的文件直接打开；后台把未落盘邻近图片索引升序排序后用一次 `extract_flat_cancel` 单趟解压（可被下次点击立即取消，互不抢锁）。无界面实测（3191 项 7z）：40 张图预取旧逐张 377ms → 新单趟 68.7ms（5.5x，大固实包差距更大），当前张仅解 1 张。
- **多层嵌套目录点进去卡**：`renderArchiveDir` 改为单次 `innerHTML` 拼接（新增 `folderRowHtml`，替代每行 `createElement('template')` 解析）；`renderRing` 去掉强制同步回流的 `getBoundingClientRect` 改用 WAAPI `circle.animate` 过渡；`updateInspector` 用 `__stats` 单遍缓存替代多次 `filter` 与 `Math.min(...)` 展开。深层目录 `goToPath`（约 300 行）由 58–73ms 降到约 24–38ms（其中 `updateSelInfo` 从约 21ms 降至 0.3ms）。
- **密码管理器**：固定尺寸弹窗（空记录与多记录实测宽高完全一致）、列表固定 252px 高、密码列固定 116px 省略、掩码固定 8 圆点；显示/隐藏、复制、删除图标按钮；按用户反馈：行本身 `:hover` 不变色，仅按钮悬停变色——眼睛与复制变 `--accent-2` 蓝，删除变 `#e5484d` 红（淡红底）；**点击弹窗外部或从输入框拖选文字划出去均不关闭**（去掉 `pwMgrOverlay` 的 `overlayCloseOnBackdrop`，只留右上角关闭与 Esc）；副标题精简为一行；密码输入框 `#pwmPassword` 改为 `type="text"` + CSS `-webkit-text-security: disc`（`.pw-shown` 切明文）配合 `data-disc-mask` 自定义眼睛逻辑，绕开 Chromium 对 `type=password` 禁用 IME 的限制，中文输入法候选/Shift 正常；全局与输入框 keydown 加 `isComposing || keyCode===229` 过滤。
- **压缩进度小窗最后一行**：`CompressInner.emit` 的 `done` 取 `cb_done.max(self.done + self.cur_read).min(total)` 兜底；`progress.html` 新建行按 `st.totalBytes > 0 && !st.indet` 决定是否加 `.unknown`，新增 `syncActiveRow()` 在 `frame`/`updateTexts` 中用真实 `shownPct` 相对进度驱动 `scaleX` 与百分比。真实 Tauri 事件序列验证：最后一行无 `unknown`、动画名 `none`，百分比平滑推进至 100% 后转 `done`。
- **智能解压**：右键新增独立一级「智能解压」（新 CLSID `7B1E2C4A-...-2F4C6D8A1B08`，`AppxManifest.xml` 升至 `1.2.1.0` 并加 Verb `BunnyZipExtractSmart`，`ctxmenu.rs` `ALL_CLSIDS` 与 legacy verb 同步为 8 项；legacy 单测 `legacy_flat_shape` 通过），前端 `startSmartExtract` 与 CLI `extract-smart` 支持。稀疏包已重注册到 1.2.1.0。
- **多开**：根因是多进程共用同一 WebView2 用户数据目录导致第二个 WebView2 初始化失败。主实例用命名互斥体 `Local\BunnyZip.WebView2.DefaultDataDir` 检测，已存在实例时给每个窗口独立相对 `data_directory`（退出清理），设置通过 `app_data_dir/shared-settings.json` 镜像共享；前端 `saveSettings` 同步镜像并在启动时读取。Explorer 真实双实例已实测各自打开不同压缩包。
- **其它**：浅色主题普通工具栏按钮 hover 用 `--tb-hover-bg`（`rgba(15,23,42,.10)`）+ 文字图标 `--tb-hover`（`#0a84ff`），浅色主蓝按钮 hover 加深为 `#0068d6`；全局滚动条统一美化（`--scroll-hover`/`--scroll-active`）；路径栏所有 crumb/divider 去掉 `title` 提示（实测 DOM 中路径栏 `title` 数为 0）；`.001` 加入 `ARCH_RE`。
- **验证与测试纪律**：`cargo check` 通过；单测（跳过缺少本地夹具的 `open_and_extract` 与联网测试）10 项全过。所有 UI 验证均在后台隐藏测试实例（独立 CDP 端口、窗口移到屏幕外并 `SW_HIDE`，不激活窗口）中通过 CDP `Runtime.evaluate` 与真实 Tauri 事件完成——**测试绝不调用 `SetCursorPos`/`mouse_event`/`SendInput` 或置顶切换用户桌面窗口**。

## 关键实现备忘

- **独立进度小窗**：`tauri.conf.json` 预声明隐藏窗口 `progress`（`url=progress.html`，560×620，透明无边框置顶，`visible=false`）。`progress_open` 保存 init、隐藏主窗、显示小窗；`progress_finish` 回传结果；`progress_close` 关闭小窗恢复主窗；`progress_show_main` / `progress_resume` 用于中途密码弹窗时切换窗口。不要改成运行命令里动态 `WebviewWindowBuilder::build()`，在 Tauri 2 里会卡死。
- **进度计算**：7z 的 `SetCompleted` 回调是累计已处理字节数，`sevenz.rs` 里用 `cb_done`（取 max）驱动，避免压缩卡 0%/1%、解压提前 100%。
- **同名冲突**：`extract_conflicts` 预扫描 + `#conflictOverlay` 弹窗（覆盖 / 保留两者 / 跳过 / 取消）；`Conflict::Rename` 走 `unique_path` 生成 `name (2).ext`。
- **密码管理器**：`pwmgr.rs` 用 DPAPI（当前用户）加密后写 `%APPDATA%\com.rin75.bunnyzip\passwords.dat`；菜单 `pwmgr` 打开管理弹窗。
- **文件关联**：18 个支持的格式（含 `.001` 分卷，图标用 `generic.ico`）各有独立 ProgID（`BunnyZip.<ext>`）与图标（`<安装目录>\icons\<ext>.ico`，`BunnyZip.Archive` 为通用兜底），图标由 `assets/icons-src` 的 PNG 用 Pillow 转多尺寸 ICO（16–256）。
- **分卷**：压缩时先写同目录隐藏临时文件 `*.bunnypart.<ext>` 再原子改名/切分为 `*.001/.002…`；打开 `.001` 时合并到 `%TEMP%\BunnyZip\volumes\<hash>.<ext>` 缓存后交给 7z.dll（`Archive.path` 仍为原 `.001` 路径），分卷包限制修改类操作。
- **系统图标**：压缩包内条目图标由 `sysicons.rs`（SHGetFileInfoW + SHGetImageList JUMBO → 128px PNG data URL，进程内缓存）按扩展名动态提供；`file_icons` 命令。
- **主题**：设置里 `#themeSeg` 分段按钮切换 `light / dark / system`，跟随系统用 `matchMedia('(prefers-color-scheme: dark)')`；进度小窗按 `init.theme` 同步。
- 更多细节见 `.workbuddy/memory/2026-12-23.md`。


## 1.3.6 Windows 11 ISO 走 UDF、密码徽标修正、密码管理器行内编辑

> 安装包 `BunnyZip/BunnyZip-Setup-1.3.6-inno.exe`（Inno Setup 6 自绘四屏，约 30.6 MB，随仓库提交；`BunnyZip.exe` 为构建产物不入库）。

- **版本号**：各端统一 `1.3.5 → 1.3.6`（`archiver/src-tauri/Cargo.toml`、`tauri.conf.json`、`archiver/dist/index.html` 的 `APP_VERSION`、`installer/BunnyZip.nsi`、`installer/inno/BunnyZipInno.iss`、`installer/webinstaller/*`、`docs/index.html` 与安装界面位图）。
- **Windows 11 ISO 只认 ISO9660**：Win11 ISO 是 ISO9660/UDF 混合盘，旧逻辑按 `0xE7 Iso` 打开成功即停，只列出 3 项；`sevenz.rs` 的 `FORMAT_NAMES` 在 Iso 前加入 `(0xE0, "udf")`，`ext_to_id("iso" | "img" | "udf")` 先走 `0xE0` Udf（失败仍回退 `0xE7` Iso，纯 ISO9660 盘不受影响）。实测 25H2 ISO 列出 1168 项、`sources/install.wim` 7,600,386,608 字节，`boot/bcd`、`autorun.inf` 解出正确。
- **密码管理器类型徽标**：`pwmExt` 不再限 4 位后缀（`/\.([a-z0-9]+)$/i` 取后缀前 3 位大写），无后缀时取名称去空白前 2 字符（`asda`→`AS`、`ddd`→`DD`、`设计稿`→`设计`、空→`PW`）；`pwmHue` 按徽标查色表。预览稿同步。
- **格式徽标 / 密码管理器行内编辑**：点铅笔不再把名称/密码填到底部脚栏，而是该行直接变成编辑行（行高保持 34px 与普通行一致、输入框 24px，名称输入框 + 密码输入框带眼睛 + ✓ 保存 / ✕ 取消两个小按钮；输入框聚焦蓝边，密码默认圆点掩码可点眼睛明文）。编辑时不显示顶部「正在编辑 · 名称 / 取消编辑」提示行，弹窗尺寸与排版编辑前后完全一致（实测 342px 不变）。Enter / ✓ 保存（`pw_save` 带原 `id`，`toast('已更新密码')`），Esc / ✕ 取消（`toast('已取消编辑')`，弹窗不关）；空名称/空密码拦截并聚焦对应输入框；底部脚栏固定为新增表单（名称 / 密码 / + 添加），编辑中仍可新增。`renderPwMgr` 对编辑行复用 `enhancePasswordInputs()` 自动包裹眼睛按钮，`syncPwmRow` 跳过无 `.pwm-pw` 的编辑行。
- **验证**：Playwright（msedge + mock `__TAURI__`）跑通 20 项断言：行内编辑进入/聚焦/掩码/眼睛显隐、Enter 保存带原 id、Esc 与 ✕ 取消、空密码拦截、✓ 保存、编辑中新增，无页面报错；截图 `_tmp/inline_dark_edit.png` / `inline_light_edit.png`。
- **安装界面标题栏 X 无反应**：自定义四屏界面存在时标准向导 `WizardForm` 被隐藏并移到屏幕外，调用 `WizardForm.Close` 时 Inno 默认弹「退出安装」确认框并跟随向导定位到屏幕外，表现为 X 点不了。`BunnyZipInno.iss` 增加 `CancelButtonClick`（`Confirm := False`）抑制确认框，标题栏 X / 界面「取消」按钮直接退出（低权限构建实测 WM_CLOSE 后进程正常退出并清理临时目录）。
- **打包**：`cargo build --release --features custom-protocol` → 覆盖 `BunnyZip/BunnyZip.exe`（49,792,000 B）→ 更新安装界面稿版本并 `bake_ui.py` 重烘 `u_welcome.png` 等位图 → `ISCC.exe BunnyZipInno.iss` 生成 `BunnyZip-Setup-1.3.6-inno.exe`（30,566,160 B，VersionInfo 1.3.6.0）。


## 1.3.7 在线更新多级回退（不再受 GitHub API 频率限制）

> 安装包 `BunnyZip/BunnyZip-Setup-1.3.7.exe`（约 30.6 MB；`BunnyZip.exe` 为构建产物不入库）。

- **问题**：未认证的 `api.github.com` 限额为 60 次/小时/IP，共享出口 IP 或短时间内多次检查后会返回 403/429，界面提示「GitHub API 请求过于频繁，请稍后再试」。
- **修复（`update.rs`）**：`check()` 改为多级回退：自定义清单 → GitHub Releases API（信息最全，含资产大小 / SHA-256）→ 仓库内清单镜像（`MANIFEST_MIRRORS`：`cdn.jsdelivr.net/gh/Nimoo27/BunnyZip@main/docs/update/latest.json`，其次 `raw.githubusercontent.com` 同名文件，均不走 API，仍可一键下载校验更新）→ 发布 Atom 订阅 `https://github.com/Nimoo27/BunnyZip/releases.atom`（把 `<content type="html">` 解码为纯文本作为更新说明，无安装包直链时界面显示「前往下载」打开发布页）。
- **清单维护**：新增 `tools/update_manifest.py <版本号> <安装包路径> [说明文本文件]`，生成 `docs/update/latest.json`（版本 / 发布页 / 说明 / 安装包直链与大小 / SHA-256），每次发版后运行并提交；本次 1.3.7 清单已生成（asset_size 30,579,413、sha256 7056d1a4…）。
- **验证**：`cargo test --release --features custom-protocol update::tests` 离线断言全过（版本比较、安装包名校验、清单解析、Atom 解析与 HTML→文本、实体解码、SHA-256）；实网 `live_atom_fallback_check` 通过（解析 v1.3.6 发布，段落与列表换行正确）。
- **打包**：`cargo build --release --features custom-protocol` → `BunnyZip/BunnyZip.exe`（49,810,944 B）；安装界面稿改 1.3.7 后 `bake_ui.py` 重烘 `u_welcome.png` 等位图；`ISCC.exe BunnyZipInno.iss` → `BunnyZip/BunnyZip-Setup-1.3.7.exe`（30,579,413 B，VersionInfo 1.3.7.0）。
- **版本号**：1.3.6 → 1.3.7（Cargo / tauri.conf / `APP_VERSION` / nsi / iss / webinstaller / docs 官网 / README / 安装界面设计稿）。


## 1.3.8 压缩包内右键菜单修复、右键「智能解压」置顶、去掉打开提示

> 安装包 `BunnyZip/BunnyZip-Setup-1.3.8.exe`（约 30.6 MB；`BunnyZip.exe` 为构建产物不入库）。

- **压缩包内右键菜单**：`#ctx` 所有项此前只是静态标记、仅绑定“关闭菜单”，没有任何动作处理，所以点了没反应。现改为 `data-act` 驱动：右键某行先选中它（已在多选中的行保持多选），右键空白处清空选中并禁用条目级动作（用默认程序打开 / 重命名 / 复制 / 复制路径 / 删除）。`解压到当前文件夹` / `解压到 “<包名>/”` 有选中项时只解压选中项（`runExtract` 传选中路径 → `extract_selected`），无选中时解压全部；`用默认程序打开`（文件夹显示「打开文件夹」并进入目录）、`添加到压缩包…`、`重命名`（F2 行内）、`新建文件夹`、`复制`、`复制路径`、`删除`、`属性` 均接入对应动作；菜单标题「解压到 “xxx/”」按当前压缩包名用 `archiveStem` 动态生成；`Esc` / 窗口失焦 / 缩放关闭菜单。
- **新建文件夹**：新增后端命令 `archive_mkdir(dir, name, password)`（`main.rs`）：校验名称、逐级父目录与同名冲突后，把临时空目录经 `update_ext(add_mapped)` 写成目录条目（7z / zip 均可用），失败走 `restore_archive`；前端 `newFolderInArchive()` 走进度小窗（`kind:'update'`）并支持加密包重试密码，完成后选中新目录。临时单测验证 7z/zip 写入空目录后原有文件保留，验证后已删除。
- **属性**：`showEntryProps()` 复用 `infoOverlay`：单选显示选中条目（名称/位置/类型/原始与压缩后大小/压缩率/压缩方式/加密算法/CRC/属性/修改时间/备注/附加信息/所在压缩包），多选显示合计，未选中显示压缩包属性。
- **右键压缩包顺序**：Win11 稀疏包 `AppxManifest.xml`（`archiver/shell` 与 `BunnyZip/shell`）的 `*` 项把 `BunnyZipExtractSmart` 提到首位，清单版本 `1.2.2.0`；`ctxmenu.rs` 传统 verb 同步为 智能解压 / 用 BunnyZip 打开 / 解压到当前文件夹 / 解压到同名文件夹。
- **去掉底部提示**：删除打开压缩包成功后的 `已打开 <名称> · <格式>` toast（`openPath`）与打开包内文件后的 `已用默认程序打开 …` toast（`openEntry`）；失败提示、进度小窗的「已打开」标题保留。
- **验证**：`cargo check` 通过；临时单测（7z / zip 空目录写入 + 根目录再建）通过后已删；`ctxmenu::tests::legacy_flat_shape` 通过；Playwright（msedge + mock `__TAURI__`）45 项断言全过、无控制台错误：菜单 10 项顺序与动态标签、各动作 IPC 参数、空白右键禁用规则、Esc 关闭、重命名 / 删除 / 添加 / 新建文件夹 / 属性 / 复制路径。
- **版本与打包**：1.3.7 → 1.3.8（Cargo / tauri.conf / `APP_VERSION` / nsi / iss / webinstaller / docs 官网 / README / 安装界面稿）；`bake_ui.py` 重烘安装位图；`cargo build --release --features custom-protocol` → `BunnyZip/BunnyZip.exe`（49,757,696 B）；`ISCC.exe BunnyZipInno.iss` → `BunnyZip-Setup-1.3.8.exe`（30,571,894 B，sha256 c4b30188…）。

### 未发布修复（第 43 轮：自动更新可取消 + 分段并发提速 + 多开只提示一次；版本号保持 1.3.8，未提交未推送）

> 仅本地源码修改与本地构建（`target/release/bunnyzip.exe`），未改版本号、未生成新安装包、未 commit / push。

- **更新弹窗 X 点不了（根因）**：`infoClose` 点击、遮罩点击与 `Esc` 都被 `if (!updBusy)` 拦住，下载中完全无法关闭。现在统一走 `closeUpdateOverlay()`：下载阶段关闭 = 立即关弹窗 + 调新命令 `cancel_update_download` 中止下载（`updRun` 代次让在途 Promise 结果全部失效，不再弹「更新失败」、不触发安装）；非下载阶段正常关闭。
- **取消后端**：`update.rs` 增加 `CANCEL` / `DOWNLOADING` 静态标志（`cancel_download()`、`DownloadGuard`、`CANCELED="已取消更新"`），`http::download` 单连接与分段循环每块检查取消；取消/出错时清理半成品安装包；下载中重复触发返回「已有更新正在下载，请稍候」。
- **下载提速**：WinHTTP 原本单连接 128KB 顺序读，慢速线路下 30MB 安装包只有几十 KB/s。现先 `Range: bytes=0-0` 探测（解析 `Content-Range` 用 `WINHTTP_QUERY_CUSTOM` 查头），支持则 8 路分段并发（每段独立 WinHTTP 会话，`FileExt::seek_write` 写同一文件偏移，主线程每 60ms 汇总进度），不支持/异常（如重定向丢失 Range）自动回退原单连接。
- **多开只提示一次**：`AppState` 记录 `primary_instance`（沿用 `another_instance_running()` 命名互斥体判定），新命令 `is_primary_instance`；`autoCheckUpdate()` 在多开产生的次级实例上静默跳过 `check_update`，手动「检查更新」不受影响。
- **「已打开 xxx」类提示**：1.3.8 源码已移除 `openPath` 成功 toast 与 `openEntry`「已用默认程序打开」toast，本轮复测确认无残留（用户此前看到的应是仍在本机运行的 1.3.7 旧安装版）。
- **验证**：`cargo test --release --features custom-protocol update::tests` 8 项离线全过（新增本地 HTTP Range + 302 服务器测试 `download_parallel_with_range_redirect` 校验 8 段并发完整性与校验和；`download_cancel_midway` 校验 250ms 中途取消 <1.5s 返回「已取消更新」且删除半成品）；Playwright（msedge + mock `__TAURI__`）18 项断言全过（`_tmp/test_autoupdate.py`：主实例弹更新、X/Esc/遮罩取消、取消不触发安装与失败弹窗、次级实例不自动检查、打开压缩包与包内文件无 toast），上一轮右键菜单 45 项回归全过；`cargo build --release --features custom-protocol` 通过（target/release/bunnyzip.exe 49,973,760 B）。
- **工具栏新增蓝色「智能解压」主按钮（本地 13:36 重打包）**：`archiver/dist/index.html` 工具栏在「打开」后插入 `#btnSmartExtract`（`tb primary tb-smart`，托盘箭头 + 右上星光图标，hover 复用 `tbSink` 并新增 `sparkTwinkle`），点击调用已有 `startSmartExtract()`（自动选择位置：单根项目解到压缩包所在目录，多根解到同名文件夹，不改选中逻辑）；原「解压到」`#btnExtract` 去掉 `primary` 改为普通白色按钮，行为不变（弹目录选择框）。窄屏（≤820px）沿用 `.tb span{display:none}` 仅显示图标，1120px 与 800px 均无横向溢出。
- **验证**：`cargo build --release --features custom-protocol` 通过（13:35，49,973,760 B，sha256 24cd4d85…；用 Node brotli 解压本轮 `tauri-codegen-assets` 确认新 `btnSmartExtract` 页面已内嵌）；Playwright `_tmp/test_smart_btn.py` 16 项全过（按钮顺序 打开→智能解压→解压到→新建、智能解压为 `rgb(10,132,255)`、解压到透明底、同行对齐、无溢出、单根解到 `D:\data`、多根解到 `D:\data\多根包`、解压到仍弹框并解到所选目录、无控制台错误），截图在 `_tmp/smartbtn_shots/`；ISCC 重打 `BunnyZip/BunnyZip-Setup-1.3.8.exe`（30,598,150 B，sha256 88fdc709…），未 commit / push、版本号仍 1.3.8。

## 1.3.9 自动更新提速可取消、多开仅提示一次、工具栏新增「智能解压」

- **自动更新提速并支持取消**：`update.rs` 先 `Range: bytes=0-0` 探测，支持时 8 路并发分段下载（失败自动回退单连接）；新增 `CANCEL` / `DOWNLOADING`、`cancel_download()`、`DownloadGuard` 与 `cancel_update_download` 命令，取消或出错时清理半成品；`index.html` 统一 `closeUpdateOverlay()`，下载阶段点 X / 遮罩 / Esc 立即关弹窗并中止下载（`updRun` 代次防止取消后弹失败或触发安装）。
- **多开仅提示一次**：`AppState.primary_instance` 记录首实例，新命令 `is_primary_instance`；`autoCheckUpdate()` 仅在首个实例自动检查并弹出更新提示，后开的窗口静默跳过，手动检查更新不受影响。
- **工具栏「智能解压」主按钮**：`index.html` 在「打开」后新增 `#btnSmartExtract`（`tb primary tb-smart`，托盘箭头 + 星光图标，鼠标悬停星光闪烁），点击调用 `startSmartExtract()`（单根项目解到压缩包所在目录，多根解到同名文件夹）；原「解压到」`#btnExtract` 去掉 `primary` 改为普通白色按钮，行为不变。
- **验证**：`cargo test --release --features custom-protocol update::tests` 8 项通过；Playwright `_tmp/test_autoupdate.py` 18 项、`_tmp/test_smart_btn.py` 16 项、`_tmp/test_ctx_menu.py` 45 项（回归）全部通过。
- **版本与打包**：1.3.8 → 1.3.9（Cargo / tauri.conf / `APP_VERSION` / nsi / iss / webinstaller / 安装界面稿 / docs 官网 / README / update_manifest 示例）；`bake_ui.py` 重烘安装位图（版本 1.3.9）；`cargo build --release --features custom-protocol` → `BunnyZip/BunnyZip.exe`（49,972,224 B，sha256 15b98002…，内嵌页面已确认为 1.3.9）；ISCC → `BunnyZip/BunnyZip-Setup-1.3.9.exe`（30,591,110 B，sha256 dd6704fb…，ProductVersion 1.3.9）；旧 `BunnyZip-Setup-1.3.8.exe` 移出仓库；`docs/update/latest.json` 更新为 1.3.9。


### 本地修复（不推 Git、版本号保持 1.3.9）：压缩“卡住”排查、进度窗停滞保活、任务栏图标

- **压缩“卡住”根因**：不是死锁。7z 固实压缩在大块压完前 `SetCompleted` 不回调，`out_bytes` 长时间停在 32 B（446MB 字体样本首次回调在 88.6s），16 核默认 `mt=16` 还会把私有内存推到 ~5GB，界面看起来像卡住。`sevenz.rs` 在 `ISetProperties` 后对 7z 限制 `mt=8`（内存减半，446MB 样本 85.5s vs 88.8s；试过 `s=64m` 会更慢 189.9s 未采用）。
- **进度窗保活**：`progress.html` 字节数超过 1.6s 不增长时进入 `stalled` 态（百分比呼吸 + 流光加快 + 速度点脉动，不伪造百分比）；无速度时耗时显示「已用 m:ss」；绘制改用绝对时间 + 120ms 定时器兜底，rAF 被遮挡暂停时也能刷新。`_tmp/test_progress_stall.py` 28 项断言全过。
- **任务栏图标修复**：进度窗/主窗的图标此前只设了 `ICON_SMALL`（Tauri `set_icon` 仅写小图标），任务栏取不到 `ICON_BIG` 显示空白占位。`main.rs` 新增 `taskbar_big_icon()`（`LoadImageW(GetModuleHandleW(NULL), 32512, ...)`，已确认 exe 内嵌 RT_ICON 7 个 / RT_GROUP_ICON[32512]）与 `apply_window_icon()`（`set_icon` + `WM_SETICON ICON_BIG`），在 setup 对 main/progress、每次 `progress_open` 时调用。
- **构建与打包**：`cargo build --release --features custom-protocol` → `target/release/bunnyzip.exe` 49,869,824 B（sha256 e675c489…）；覆盖 `BunnyZip/BunnyZip.exe`；`ISCC.exe BunnyZipInno.iss` → `BunnyZip/BunnyZip-Setup-1.3.9.exe` 30,589,945 B（sha256 7214dbc0…）；旧产物备份 `_tmp/archive/old_installers/*.released-10ec151.exe`。工作区改动：`progress.html`、`main.rs`、`sevenz.rs`、`update.rs` 及安装包；未 commit / push。

### 本地修复（不推 Git、版本号保持 1.3.9）：进度窗方案 A 重做 + 主窗/进度窗磨砂 + 暂停/继续 + 取消清理半成品 + 图标

- **进度窗 `progress.html` 重写（方案 A 定稿）**：整窗玻璃卡片（深 rgba(22,24,29,.56) / 浅 rgba(252,253,255,.76)，`backdrop-filter: blur(26px) saturate(155%)`，圆角 10）；左上角应用图标 `icon.png`；右上是小化/关闭；左侧大百分比+进度条、右侧速率或「正在压缩 7z 固实块…」+ 36px 旋转圆环；固实块停滞判定 `channel=compress && !done && total>0 && done>0 && idle>1600ms`，停滞期百分比/主条微推进最多 +3% 封顶 96.5%，恢复后 ~1s（`GLIDE_TAU=0.28`）平滑追平且只进不退；`out_bytes>=4096` 才显示「压缩后」，估算阶段字节显示 `≈ x / total`；波形等待态流动虚线/扫掠光带/呼吸光点；文件详情收纳默认收起（条高 36px，右侧 `.ft-cur` 显示当前文件名/「全部完成」，展开行 active/done/unknown/fail 与 0% 不确定条）；去掉底部关闭按钮，操作区左「取消」右「暂停/继续」，完成后右侧变绿色「打开文件夹」；`fitWindow` 按卡片实际尺寸调 `setSize` 并把窗口限制在屏幕内；支持整窗拖拽与 `minimize`；`cancel` 置灰文案「正在取消…」；`closeWindow` 在 active 时先调 `cancel_compress/cancel_extract`。
- **主窗 `index.html` 磨砂**：主题变量改半透明（深 `--win: rgba(22,24,29,.56)`、浅 `--win: rgba(252,253,255,.76)`），`.window` 加 `backdrop-filter`，弹层/对话框改 `--pop`/`--menu-bg`，`.win-resize` 热区移到可见边缘内侧；`applyTheme` 末尾 `window.__TAURI__.core.invoke('set_window_theme',{theme})` 同步两窗玻璃明暗（注意用 `window.__TAURI__` 不能引用后面才声明的 `invoke`，否则 TDZ 报错）。
- **Rust 毛玻璃/圆角**：`main.rs` 新增 `apply_window_glass_to`（`RtlGetVersion` 判定 build≥22621 走 `DwmExtendFrameIntoClientArea(-1)` + `DwmSetWindowAttribute` 20 暗色 / 38 Acrylic(3) / 33 DONOTROUND；旧系统走 `SetWindowCompositionAttribute(WCA_ACCENT_POLICY, ACCENT_ENABLE_ACRYLICBLURBEHIND, tint)`；圆角用 `CreateRoundRectRgn + SetWindowRgn`：主窗未最大化内缩 16*scale 半径 12*scale，进度窗半径 10*scale，最大化清除 region）；`dwmapi` 改为 `LoadLibraryW("dwmapi.dll")+GetProcAddress` 动态解析（mingw self-contained 无 `libdwmapi.a`，否则 `lld: unable to find library -ldwmapi`）；`set_window_theme` 命令；`Resized / ScaleFactorChanged` 重算 region 与玻璃；setup 与 `progress_open` 应用。
- **暂停/继续**：`AppState.worker_tid/paused`；`pause_compress(paused)` 用 `OpenThread+SuspendThread/ResumeThread` 挂起压缩工作线程，`compress_start/archive_update/encrypt_archive` 重置状态；取消/关闭/结束前先恢复线程；前端暂停冻结 elapsed（`pausedTotal`）、波形与所有 CSS 动画（`.prog-card.paused *{animation-play-state:paused}`）。
- **取消后清理半成品（ZIP/7Z）**：`compress_tmp_path` 公开（`{base}.bunnypart.{ext}` / `{name}.bunnypart`），压缩临时文件以 `FILE_SHARE_DELETE` 打开；`compress_start` 登记临时路径到 `cancel_paths`；`cancel_compress` 立即 `set_worker_paused(false)` + 置取消标志 + `purge_cancel_paths`（`sevenz::try_remove_file` 清隐藏属性后删除，失败则后台 `force_remove_file` 最多 40×50ms 重试），线程收尾再 `force_remove_file` 兜底；`sevenz.rs` 新增 `try_remove_file/force_remove_file` 并在取消/失败/分卷失败/rename 失败路径统一使用；`archive_update`/`encrypt_archive` 同样登记与清理。
- **图标**：`apply_window_icon` 后调 `refresh_taskbar_button(hwnd)`（`ITaskbarList` `DeleteTab`+`AddTab` 迫使任务栏重建按钮取新图标）；Win11 右键菜单图标 `ctxdll` 的 `IExplorerCommand::GetIcon` 改为 `"{exe},-32512"`（exe GROUP_ICON 32512）；`ctxdll` 重编覆盖 `BunnyZip/bunnyzip_ctx.dll`（330,752 B）。
- **配置/验证/打包**：`tauri.conf.json` progress 初始 392×330；`cargo build --release --features custom-protocol` 通过 → `BunnyZip/BunnyZip.exe` 50,014,208 B（sha256 bebfba8a…，启动冒烟存活 4s 正常）；`ISCC.exe` 重打 `BunnyZip/BunnyZip-Setup-1.3.9.exe` 30,609,655 B（sha256 1d4a930e…，旧包备份 `_tmp/archive/old_installers/BunnyZip-Setup-1.3.9-20261226.exe`）；Playwright `_tmp/test_progress_v2.py` 全过（RESULT: 0 failed）、`_tmp/test_smart_btn.py` 16 项、`_tmp/test_autoupdate.py` 全过（回归）；预览图 `_tmp/prog_shots/v2_*.png`、`_tmp/shoot_main_glass.py`。真机待验：Acrylic/圆角观感、暂停挂起、取消后无 `.bunnypart` 残留、任务栏图标、Win11 右键菜单图标（可能需重启资源管理器）。未 commit / push。
- **本轮 UI/交互修复（本地，版本仍 1.3.9）**：
  - **消除系统标题栏 + 真毛玻璃**：`apply_window_glass_to` 彻底去掉 DWM 分支（`DwmSetWindowAttribute` 38/33/20、`DwmExtendFrameIntoClientArea`），统一 `SetWindowCompositionAttribute(WCA_ACCENT_POLICY, ACCENT_ENABLE_ACRYLICBLURBEHIND=4, flags=2, tint 0x66_18_16_15 / 0x66_FB_FC_FD)` + `SetWindowRgn`（主窗未最大化内缩 16·scale、半径 10·scale；进度窗半径 10·scale）。crosstest 探针（`_tmp/glass_cap_probe6.py`）确认：tao 建窗（带 WS_CAPTION 样式但 WM_NCCALCSIZE 返回 0）+ tao transparent 的 `DwmEnableBlurBehindWindow` + WCA Acrylic + `SetWindowRgn(10px)` 可真实模糊桌面且无原生标题栏/按钮；`DWMWA_SYSTEMBACKDROP_TYPE` 是近乎不透明系统色、不可用。
  - **单实例转发（右键压缩/解压必弹进度小窗）**：新增 `ipc.rs`——主实例 `main()` 早期在 `127.0.0.1:0` 监听，端口写入 `%LOCALAPPDATA%\BunnyZip\ipc.port`；后启动实例 `forward_to_primary` 发送 `BUNNYZIP/1\t<json args>\n` 并立即退出；主实例 `deliver` 对 open/compress/assoc-setup 先恢复并显示主窗，再把动作入队并 `emit_to("main","launch-request")`；前端 `scheduleLaunch/handleLaunch` 改为循环消费。实测二次启动 0.03s 退出、主实例存活。
  - **进度小窗**：暂停时文案「已暂停」+ 圆环内两条竖线暂停图标（`.ring-pause`）；深色 `--glass-bg: rgba(0,0,0,.72)`；`fitWindow` 先 `maxHeight='none'` 量真实内容高度再决定封顶，修掉展开文件详情时整窗滚动/抖动；`.prog-card` 改 flex column + `overflow:hidden`，展开只让 `.files-list` 自己滚（屏幕放不下时列表收缩内部滚动、底栏仍可见）。
  - **主窗**：深色 `--win: rgba(0,0,0,.72)`、`--pop/--menu-bg` 更黑；`--radius-win: 10px` 并批量收缩全局圆角；删掉 `max-width:1020px` 隐藏 inspector 的媒体查询（窄窗始终保留右侧信息面板）；默认尺寸 1080×772；浅色主题 `--accent-2:#0a66c9`、`--selected: rgba(10,110,220,.24)`，`.crumb.arc` 文字 `#0a5fc0`/底 `rgba(10,110,220,.17)`、网格选中描边 `rgba(10,102,201,.58)`。
  - **快捷键一览小窗适配**：`#infoOverlay .dialog` 限高 `max-height:100%` + flex 列布局，`#infoBody` 内部 `overflow-y:auto`；小窗时标题不被裁、列表出现滚动条并随窗口实时收缩（Playwright 900×600 / 520 验证）。
  - **智能解压另建目录**：`smartExtractPlan()` 先用 `extract_conflicts(dest, stripRoot)` 探测；无冲突保持原逻辑；有冲突则顺延 `<原文件夹名>_智能解压`、`… (2)…`（多根/单文件用压缩包名）；单根文件夹场景后端 `extract_all_strip/extract_selected_strip` 按 `strip_root` 剥离根文件夹前缀（`extract_conflicts` 同步支持）避免双层嵌套，不再弹覆盖询问。前端 `runExtract(dest, password, entries, { stripRoot })`。
  - **验证/打包**：`cargo build --release --features custom-protocol` → `BunnyZip/BunnyZip.exe` 50,044,928 B（sha256 7ccf29b9…）；`cargo test` 新增 `extract_strip_root_prefix` 通过；Playwright：`test_smart_fallback.py`（新增，11 项）、`test_progress_files_scroll.py`（新增，10 项）、`test_info_small.py`、`test_smart_btn.py`、`test_progress_v2.py`（深色玻璃底色期望更新为 rgba(0,0,0,.72)）、`test_autoupdate.py` 全过；`ISCC.exe` → `BunnyZip/BunnyZip-Setup-1.3.9.exe` 30,610,627 B（sha256 938b5485…，旧包备份 `_tmp/archive/old_installers/BunnyZip-Setup-1.3.9-20261227.exe`）。未 commit / push，版本仍 1.3.9。


## 1.3.9-beta 设计稿全量实装 + 版本号统一加 beta（2026-12-27 本地打包，未推 Git）

- **设计稿实装**（`archiver/dist/index.html`，约 10.4k 行 / 487 KB）：密码管理器（新增/搜索/显示隐藏/行内编辑/删除、计数栏、自绘滚动条）、设置界面（毛玻璃开关 `glass`、自定义下拉、搜索/行过滤、行结构改为 div）、快捷键一览（3 组 21 条 + 搜索）、更新弹窗与 GitHub 发布页按钮、文件关联分组与常用/全选/清空（`5/5 · 0/7 · 1/5`、`已选 n / 17`）、弹窗拖动 + 双击复位、点击遮罩不关闭、通用自绘滚动条 `.pv-sb`、排序（文件夹恒置顶、数值/日期/文本）、剪贴板激活态 `pv-clip-active`、空白处取消选中、Esc 补全、查看按钮 title。设计稿 `pv-*` 类名审计：仅余预览舞台专用项，无功能遗漏。
- **版本号统一 `1.3.9-beta`**：`archiver/src-tauri/Cargo.toml`、`tauri.conf.json`、`archiver/dist/index.html`（`APP_VERSION`）、`installer/BunnyZip.nsi`、`installer/inno/BunnyZipInno.iss`（`AppVersion`、`UIForm.Caption`；`VersionInfoVersion`/`VersionInfoProductVersion` 因 Inno 要求纯数字保持 `1.3.9.0`）、`installer/webinstaller/*`、`docs/index.html`、`README.md`、`tools/update_manifest.py` 示例、安装界面预览稿（`2026-12-24-10-03-56/installer-ui-preview/index.html`）并 `bake_ui.py` 重烘位图（`u_welcome.png` 显示 `1.3.9-beta`）。**后续版本一律带 beta 后缀。**
- **更新比较支持预发布**（`update.rs`）：`parse_version` 只取 `-`/`+` 前的核心数字段；新增 `parse_prerelease`/`cmp_prerelease`（无预发布 > 有预发布，`beta.N` 递增，数字段低于字母段）；`compares_versions` 增补 8 条 beta 断言通过（`cargo test --release --features custom-protocol update::tests::compares_versions`）。
- **构建与打包**：`cargo build --release --features custom-protocol`（1m08s）→ `BunnyZip/BunnyZip.exe` 50,045,440 B（sha256 e5a3dda6…，FileVersion/ProductVersion 均 `1.3.9-beta`，内嵌前端已确认含 `APP_VERSION = '1.3.9-beta'` 与 `pv-pwm-dialog`）；启动冒烟存活 6s 正常。ISCC 路径 `C:/Users/Rin75/AppData/Local/Programs/Inno Setup 6/ISCC.exe` → `BunnyZip/BunnyZip-Setup-1.3.9-beta.exe` 30,641,823 B（sha256 b5a22eb3…，VersionInfo 1.3.9.0）。旧 `BunnyZip-Setup-1.3.9.exe` 已移出仓库并备份到 `_tmp/archive/old_installers/`。`docs/update/latest.json` 由 `tools/update_manifest.py 1.3.9-beta …` 生成指向 `v1.3.9-beta`。
- **未做**：全面 Playwright 回归与测试审计（留待明天）；未 commit / push。


## 1.3.10-beta 弹出菜单改用原生亚克力宿主窗口（2026-12-28 推送 GitHub）

- **根因**：主窗/设置窗为透明根背景 + 系统亚克力（WCA）+ `.window{backdrop-filter}` 的合成路径下，Chromium 中页面内元素的 CSS `backdrop-filter` 完全不采样下层 DOM（多组对照实验：blur 0 与 40px 的图像均值/标准差/边缘密度一致），只能叠半透明色；关闭毛玻璃后 `.window` 变不透明，CSS 模糊才恢复。故改为复用设置/关联弹窗的方式——独立原生亚克力小窗显示菜单。
- **原生宿主窗口**（`main.rs`、`dist/menupop.html`、`capabilities/default.json`）：新增 `menupop`（一级菜单）/`menupop2`（二级子菜单）两扇 `WebviewWindow`，透明 + 无边框 + 不抢焦点（`WS_EX_NOACTIVATE` + `SW_SHOWNOACTIVATE`）+ `apply_window_glass_to` 系统亚克力；宿主页加载 `index.html` 的样式并只放克隆出来的菜单 HTML（无 backdrop-filter/背景/边框/阴影）。新命令 `menu_pop_present` / `menu_pop_warm`（启动后预热两扇窗口）/ `menu_pop_hide` / `menu_pop_state` / `menu_pop_event`；`menu_host_show_clean` 在主线程完成 fix→套亚克力→显示；`set_window_theme` 同步宿主亚克力主题；`menu_lab_windows` 排除宿主窗口。
- **统一接入**（`dist/index.html`）：菜单栏根菜单/二级子菜单、更多「…」、右键菜单 `ctxPop`、查看按钮 `#viewColPop`、设置下拉 `pv-select-pop`、预览浮层统一调用 `window.__bzMenuHost.present/hideFor`；原页面内菜单加 `.__host-hidden` 占位；宿主事件 `menu-pop-event`（click/hover/activity/leave/escape）回传主窗执行对应 `.click()` 或展开子菜单（`window.__bzHostSub`），载荷带 `slot` 过滤避免两扇宿主窗串内容；`collect()` 先给 `.mi/.ctx-item` 打 `data-pop-idx` 再序列化 `outerHTML`。
- **显示时序**：隐藏时清空宿主页旧内容；新弹出先空白显示并套亚克力，显示后 ~18ms 补套一次，~85ms 后才注入菜单文字，避免“先出文字后模糊”。
- **毛玻璃开关联动**：`menu_pop_present` 增加 `glass` 参数（`MenuHostPayload.glass`，默认 true）；关闭毛玻璃时宿主页切不透明实色（深色 `#1e1f23` / 浅色 `#f8f9fc`）并淡边框。
- **空闲收起**：`present` 增加触发按钮矩形参数（`anchor`），按钮矩形与菜单矩形都算活跃范围；主窗指针移动同步刷新活跃状态；宿主页“进入过才响应 mouseleave”，避免窗口刚显示时误启动 1 秒倒计时。
- **右键菜单失效修复**：宿主窗口点击时 WebView2 抢焦点触发主窗 `blur` → `closeCtx()`；`blur` 处理改为宿主菜单打开时延迟 180ms 确认（期间有宿主交互或主窗仍有焦点则保留）。
- **关联弹窗被顶掉修复**：自动更新发现新版本时若已有弹窗（关联/设置等）打开，更新提示排队等待，其他弹窗关闭后再显示。
- **版本与打包**：1.3.9-beta → 1.3.10-beta（Cargo / Cargo.lock / tauri.conf / `APP_VERSION` / nsi / iss（`VersionInfoVersion=1.3.10.0`）/ webinstaller / 安装界面预览稿 / docs 官网 / README / `tools/update_manifest.py` 示例）；`bake_ui.py` 重烘 `u_*.png`（欢迎页显示 `1.3.10-beta`）；`cargo build --release --features custom-protocol` → `BunnyZip/BunnyZip.exe` 50,624,000 B（sha256 559b0bfa…，FileVersion/ProductVersion 均 `1.3.10-beta`）；ISCC → `BunnyZip/BunnyZip-Setup-1.3.10-beta.exe` 30,732,633 B（sha256 7603a8fa…，VersionInfo 1.3.10.0）；旧 `BunnyZip-Setup-1.3.9-beta.exe` 备份至 `_tmp/archive/old_installers/`；`docs/update/latest.json` 由 `tools/update_manifest.py 1.3.10-beta …` 生成。
- **验证（隔离实例）**：`probe_unified.py` 视图→状态栏、更多→选择全部（0→41）、查看→文件类型列开关均通过；`probe_fix2.py` 毛玻璃开关、按钮停留不收起/移开收起通过；`probe_assoc_update.py` 关联弹窗不被更新提示顶掉通过。
- **未做**：F9 调参台（`menulab.html`）与相关调试代码仍在构建内（对宿主菜单已不起作用），待后续清理。


## 1.3.10-beta 窗口/弹窗/菜单“出现即完整”（本地打包，未推 Git）

- **现象**：打开主窗、设置等弹窗、右键/下拉菜单时“跳一下”，先露空白/透明框再蹦出内容，偶发重排。
- **根因**：
  1. `ShowWindow` 后 WebView2/Chromium 要 30~250ms 才出第一帧；隐藏窗口、DWM cloak、`WS_EX_LAYERED alpha=0` 都会被 Chromium 当成“被遮挡”而不绘制（试过并放弃）；`WS_EX_LAYERED alpha=1` 虽能绘制但只影响系统亚克力底、不影响 WebView2 画面（藏不住内容）；tao 的 `show()` 会把 `GWL_EXSTYLE` 写回缓存值抹掉 `WS_EX_LAYERED`。
  2. 网页字体（HarmonyOS Sans）`font-display: swap`：首帧用回退字体，字体加载完再重排 → 位置跳变。
  3. 弹窗/菜单旧窗口直接改尺寸位置、`dlgFit` 用 rAF（隐藏窗口 rAF 不触发）、桥接 `invoke` 乱序。
- **方案（离屏预渲染）**：
  - 新增 `park_window_offscreen/unpark_window`：窗口先停在“当前显示器外侧紧邻位置”（不跨屏，避免 DPI 变化重排），以正常可见状态让 WebView2 画完首帧，前端回报 `window_painted` 后再一次性挪回目标位置；主窗由 `main_ready` 触发，弹窗创建即 `dialog_presence_show` 离屏预热、排版完成（`dialog_ready`/`dialog_resize`）后 `dialog_show_now` 挪回，菜单宿主在 `menu_pop_rendered` + `window_painted` 后挪回。
  - 亚克力（WCA）在窗口显示后约 240ms 才真正生效：主窗/弹窗挪回前至少等 240ms（`SHOWN_AT`），避免“先透明透出主窗再磨砂”。
  - 前端：`document.fonts.ready` 后再回报；主窗等 FCP（PerformanceObserver）+ rAF×2；`dlgFit` 去 rAF；桥接 `inv` 串行化；`refresh` 补传 `glass`。
  - 弹窗窗口复用分支：`dialog_open` 先隐藏并清 `dlg_revealed/parked_pos`，`place_dialog_window` 对已停靠窗口只改目标位置（`retarget_parked`），不提前挪回屏幕。
- **验证**：隔离实例逐帧抓屏 `_tmp/probe_timeline.py`/`probe_main3.py`/`probe_dlg3.py`：主窗首帧即完整界面（含亚克力）；弹窗首帧内容/布局/磨砂齐全（点击→出现约 0.45s）；菜单首帧内容完整（亚克力最多晚 1 帧 ~18ms）。回归：`probe_unified.py`、`probe_realclick2.py`、`probe_fix2.py`、`probe_assoc_update.py` 全过。
- **产物**：`cargo build --release --features custom-protocol` → `BunnyZip/BunnyZip.exe` 50,750,464 B（sha256 604d5600…）；`ISCC.exe BunnyZipInno.iss` → `BunnyZip/BunnyZip-Setup-1.3.10-beta.exe` 30,756,775 B（sha256 62596143…）；旧包备份 `_tmp/archive/old_installers/BunnyZip-Setup-1.3.10-beta-20261228-1802.exe`。未 commit / push。
- **已知待办**：空闲内存偏高（约 650MB：启动即预建 2 个隐藏菜单宿主 WebView2，可改懒创建省 150~250MB）；F9 调参台等调试代码仍在内。


## 开发者模式（原 F9 磨砂实时调参）· 覆盖全部窗口 · 关闭修复 · 发布包剔除（2026-12-29）

- **改名**：F9 调参台对外统一叫「开发者模式」：页面/window 标题、面板标题栏、更多菜单入口（`开发者模式… F9`）；内部窗口 label / 命令名仍保留 `menulab` / `menu_lab_*`，已有本地调参数据（localStorage）不丢。
- **目标窗口列表覆盖大窗 + 小窗**（`main.rs: menu_lab_windows`）：固定列出 `main 主窗口`、`dlg 弹窗（设置/提示等）`、`dlg-sub 二级弹窗（文件关联等）`、`progress 进度小窗（progress-N）`、`menupop 菜单小窗1（主菜单/右键）`、`menupop2 菜单小窗2（子菜单）`，并附带 `exists / visible` 状态（未打开/待弹出/未打开）；`menu_lab_focus_window` 返回是否成功（菜单小窗只做弹出宿主、不参与置前；`progress` 解析到第一扇进度窗）。
- **各小窗接入调参**：`progress.html`、`menupop.html` 增加开发者模式接收端（受 `devmode_enabled` 门控）：
  - 进度小窗：单独选中 `progress` 时把磨砂参数套到 `.prog-card`（背景/模糊/饱和/边框/圆角/阴影），不跟随“全部窗口”联动，避免旧保存值改动默认外观；
  - 菜单小窗：单独选中 `menupop/menupop2` 时把参数套到 `#hostframe`（底色叠加/边框/圆角/阴影）；
  - 两者都每 0.6s 回传 `probeBack`（带时间戳），面板底部实时状态框按 3.5s 超时剔除已关闭窗口并高亮 `progress-*`。
  - ④ 窗口亚克力底色联动范围补上 `menupop/menupop2`。
- **关闭按钮无效修复**：根因是 Tauri v2 JS `onCloseRequested` 包装在未 preventDefault 时会调用 `window.destroy()`，而 `capabilities/default.json` 只给了 `allow-close` 没给 `allow-destroy`（报 “Command plugin:window|destroy not allowed by ACL” 被静默吞掉）。已加 `core:window:allow-destroy`，关闭按钮改为 `curWin.destroy()`（失败回退 `close()`）；实测点击后窗口即销毁，Destroyed 事件照常广播 `state inactive/closeMenus`。
- **主题跟随**：软件内切深/浅主题时（`set_window_theme` 额外 `emit_to("menulab","app-theme")`），开发者模式默认目标页签自动切到对应主题（深色/浅色参数）；打开面板时也读取 `bunnyzip.settings.v1`（含 `system` 解析）决定初始页签。
- **发布包剔除开发者模式（源码仓库保留）**：
  - `Cargo.toml` 新增默认特性 `devmode`（`default = ["devmode"]`），本地 `cargo build --release --features custom-protocol` 仍带开发者模式；所有开发者模式命令加 `cfg!(feature="devmode")` 守卫，新增命令 `devmode_enabled` 供前端判断。
  - 前端：menu 入口 / 接收端用 `<!-- BZ_DEV_START -->…<!-- BZ_DEV_END -->` 包裹；`devmode_enabled=false` 时隐藏入口、不加载接收端、F9 失效。
  - 新增 `tools/build_release.py`：把 dist 复制到临时目录（去掉 `menulab.html` 并剔除所有 `BZ_DEV` 区块），通过 `TAURI_CONFIG` 把 `frontendDist` 指到临时目录（必须是相对路径，绝对 `C:/…` 会被当成 URL scheme 导致不嵌入），以 `--no-default-features --features custom-protocol` 编译，默认复制到 `BunnyZip/BunnyZip.exe`，可加 `--inno` 直接 ISCC 打包。**以后推 GitHub Release 的包一律用此脚本构建**。
- **验证**：`_tmp/probe_devmode.py`：入口文案/标题/页签、7 项窗口列表及状态、主题切换页签跟随、关闭按钮销毁窗口、菜单小窗置前失败提示、menupop 单独调参与清除、设置弹窗加入后实时状态出现 dlg、进度小窗单独调 `progCard` 与清除恢复；发布构建验证 `devmode_enabled=false`、菜单入口 0 个、接收端未安装、F9 无反应、`menu_lab_open_window` 返回“开发者模式未启用”。回归 `probe_unified.py`、`probe_realclick2.py`、`probe_fix2.py`、`probe_assoc_update.py` 全过。

## 安装程序关闭/取消修复 · 开发者模式选窗即弹出（2026-12-29 第二轮）

- **安装程序取消 / X 无效（根因 + 修复）**：
  - 根因：Inno Setup 的 `TMainForm.Close` 只有在向导窗口 `IsWindowVisible(WizardForm.Handle) && IsWindowEnabled && CancelButton.CanFocus` 时才执行取消流程；自定义 UI 用 `WizardForm.Visible := False` + `HideWizardWindow`（ShowWindow 0）把向导藏起来了，且 Inno 在 `InitializeWizard` 之后会自己再 Show 一次（VCL 的 Visible 其实是 True，只是 Win32 隐藏着，所以脚本里再设 `Visible := True` 是空操作），因此 `WizardForm.Close` 变成静默空操作 —— 点取消 / 标题栏 X 都进不了取消流程。日志里只见 `UIFormCloseQuery page=0`，进程不退出。
  - 修复（`BunnyZipInno.iss: CloseSetupNow`）：先 `ShowWindow(WizardForm.Handle, SW_SHOWNA)`（向导一直在屏幕外 -30000 且去掉了 `WS_EX_APPWINDOW`，不会闪出/进任务栏）再 `WizardForm.Close`，走原生取消流程（`CancelButtonClick` 里 `Confirm := False` 不弹确认框 → `TerminateApp`）；未退出则恢复隐藏。同时 `UIFormCloseQuery` 在完成页（PAGE_FINISH）改走「完成」流程（勾选时先 `RunAssocSetup` 再 `NextButton.OnClick`）。
  - 验证 `_tmp/inno_cancel_test3.py`（`/DLOWMODE` 非提权变体，5 项）：欢迎页 X / 欢迎页取消 / 目录页取消 / 目录页 X / 完整安装后在完成页点 X，全部正常退出（exit code 2/2/2/2/0）。
- **开发者模式：下拉框选中哪个窗口就默认弹出哪个**（`menulab.html: popupTarget`）：
  - 切换目标时先 `closeMenus` 收起已弹出的菜单预览，再按目标弹出：`main` 聚焦主窗；`dlg` → `dialog_open(kind=settings, 900×640, label=dlg)`；`dlg-sub` → `dialog_open(kind=assoc, 680×560, label=dlg-sub, payload={title:'文件关联'})`；`progress` → 新命令 `menu_lab_demo_progress`（已有可见 progress-* 窗口则置前，否则用 `progress_open` 建一个示例压缩任务进度窗并由后台线程每 260ms 发 `compress-progress` 推进到 88% 停住；取消时回 `progress-result{ok:false,title:'已取消'}`，关闭走原有 `progress_close` 清理）；`menupop` → 主窗弹「编辑」菜单（slot 1）；`menupop2` → 主窗弹「视图」菜单并展开「列设置」子菜单（`handleAction` 新增 `menuKind: 'viewSub'`，slot 1 + slot 2）。
  - 「把选中窗口提到前面」按钮：聚焦失败时（菜单小窗 / 窗口未打开）改为重新弹出对应窗口。
  - 验证 `_tmp/probe_popup.py`：dlg（设置窗）、dlg-sub（文件关联窗）、progress-1（正在压缩，进度 30%+，单独调参写入 `progCard` 生效）、menupop（slot1 visible，编辑菜单）、menupop2（slot1+slot2 visible，hostframe 8px）全部通过；Tauri 宿主窗口矩形确认菜单预览窗口真实可见、不在屏幕外；回归 `probe_unified.py` 通过。
- **产物**：`BunnyZip/BunnyZip.exe`（50,757,632 B，新开发构建）；`BunnyZip/BunnyZip-Setup-1.3.10-beta-lowtest.exe`（30,726,329 B，非提权测试包）；完整修复包 `_tmp/fixed_setup/BunnyZip-Setup-1.3.10-beta.exe`（30,726,369 B，`BunnyZip/BunnyZip-Setup-1.3.10-beta.exe` 因旧的高权限卡死安装器进程仍在运行被占用，暂不能覆盖）。未 commit / push。

## 系统亚克力透明度修复（accent_flags 0x2 位锁死 alpha）· 2026-12-29 第三轮

- **问题**：开发者模式里把小窗「不透明度」调到 0，观感几乎不变（浅色仍近乎纯白）。
- **根因**：滑块管的是页面卡片 CSS 背景（实测 `#progCard` 已是 `rgba(250,250,251,0)`），其下还有整窗的系统亚克力（WCA `ACCENT_ENABLE_ACRYLICBLURBEHIND`）。`AccentPolicy.accent_flags = 2` 时系统把亚克力 tint 锁成近乎不透明的纯色：实测 `GradientColor` 的 alpha 0x00/0x33/0x66/0xCC/0xFF 完全无效（浅色恒为 ~249 白，改 RGB 只换成另一个近乎不透明的纯色）。浅色主题下进度窗内部块（`--glass-inner-bg .58` / `--glass-soft-bg .46` 等）还自带半透明白底。
- **关键发现**：`accent_flags` 不带 `0x2`（用 0）时，`GradientColor` 的 alpha 真正生效且保留背景模糊：同一背景、白色 tint 下 alpha 0x00→0x33→0x66→0xCC→0xFF 实测像素 `(94,68,80)→(126,104,114)→(158,140,147)→(222,211,215)→(249,240,243)` 近似线性。
- **修改**：`main.rs::apply_window_glass_to` 的 `accent_flags: 2 → 0`（并加注释）；`menulab.html` 第④区 `details` 默认展开、说明文案更新，targetHint 补充「整窗系统亚克力层在第④区调」。
- **验证**（`_tmp/probe_acrylic.py`，进度窗挪到桌面壁纸区，浅色 `a=0`）：改前 `(234,228,230)` → 改后默认 tint `(199,181,174)`；第④区 alpha 0→0.15→0.40→0.70→1.00 实测 `(166,137,127)→(178,153,145)→(199,180,174)→(224,213,209)→(247,241,239)`；深色 `(94,74,67)` 正常。回归：`probe_unified.py`、`probe_popup.py`、`probe_devmode.py` 全过。
- **产物**：`BunnyZip/BunnyZip.exe`（50,757,632 B）、`BunnyZip-Setup-1.3.10-beta.exe`、`BunnyZip-Setup-1.3.10-beta-lowtest.exe` 已用新构建重打。未 commit / push。

## 「全部窗口（统一联动）」拖动不透明度无效修复 · 2026-12-29 第四轮

- **问题**：开发者模式选「全部窗口（统一联动）」拖 ③ 磨砂参数（改用例：不透明度 0.29），任何窗口都没变化。
- **根因**：③ 全局参数 `P`（localStorage `__bzMenuLabParamsV1`，广播 `scope:'all'`）没人消费：
  - `progress.html` / `menupop.html` 接收端只读 `TP[label]`（`scope:'label'`），忽略 `scope:'all'`；
  - `index.html`（主窗 / 弹窗）虽然读 `P`，但只写 `--float-glass` 与 `.menu-pop` 规则——菜单迁到独立宿主窗后主窗里的 `.menu-pop` 已被 `__host-hidden` 隐藏，且 `.window` 页面卡片层用的是固定 `--win-glass: rgba(9,10,14,.06)`，所以 ③ 对主窗/弹窗表面也不可见。
- **修复**：
  - `index.html` 接收端 `applyStyleOnly`：全局参数仅当 `LS_KEY` 有记录（用户调过）才生效，否则清空注入样式保持默认；生效时同时写 `--float-glass`、`--win-glass`（深/浅两套），并给非 `dlg-mode` 的 `.window` 覆盖 `backdrop-filter: blur(bl) saturate(st)`。`TP[myLabel]` 仍优先于全局。
  - `progress.html`：有效参数 = `TP[label] || TP['progress'] || 全局P(有记录)`；`scope:'all'` 时写 `LS_KEY`；支持 `clearTargets`；`reset` 同时清 `TP_KEY` 和 `LS_KEY`。
  - `menupop.html`：有效参数 = `TP[label] || 全局P(有记录)`；同样处理 `all/clearTargets/reset`。
  - `menulab.html`：统一联动提示文案更新（说明管的是各窗口页面卡片层、整窗亚克力在 ④）；`targetExtra` 按窗口类型补充说明；「把此套应用到全部窗口」改为清空所有 `TP` 并广播 `clearTargets` + `scope:'all'`，让所有窗口统一跟随。
- **验证**（`_tmp/probe_all_link.py`）：重置后主窗 `rgba(9,10,14,0.06)`/`blur(26px)`；选「全部窗口」a=0.42 → 主窗 `rgba(34,34,35,0.42)`+`blur(9px) saturate(1.3)`、进度小窗 `rgba(34,34,35,0.42)`、menupop `rgba(34,34,35,0.42) r10px`，liveBox 四窗同步；单独调 progress 0.20 只改进度窗，清除后回 0.42；单独调 main 0.15 后点「应用到全部窗口」→ 进度窗也变 0.15；重置全部回默认。回归 `probe_unified.py`/`probe_popup.py`/`probe_devmode.py`/`probe_acrylic.py` 全过。
- **产物**：`BunnyZip/BunnyZip.exe`（50,758,656 B）、`BunnyZip-Setup-1.3.10-beta.exe`、`BunnyZip-Setup-1.3.10-beta-lowtest.exe` 重打；备份在 `_tmp/backup_globalfix/`。未 commit / push。

## 「统一联动」仍无效的根因：各窗口单独设置(TP)全覆盖 · 2026-12-29 第五轮

- **现场**：安装版 localStorage `__bzMenuLabTargetsV1` 已存有 `main / dlg / progress / menupop / dlg-sub` 全部窗口的单独参数（如 main a=1/bl=3、progress a=0），按「单独优先于全局」规则，选「全部窗口」拖滑块时每个窗口都用自己的 TP，全局 P 无从生效；单选窗口改的是它的 TP 所以正常。
- **修复**（`menulab.html::persistAndBroadcast`）：`editTarget==='all'` 时拖任意滑块先清空 `TP`（写空 `__bzMenuLabTargetsV1`，有覆盖时广播 `scope:'clearTargets'`），再广播 `scope:'all'`；有覆盖时提示「已清除 N 个窗口的单独设置，全部窗口统一跟随当前参数」。`renderTargetHint` 在统一联动下若检测到 TP 会提示当前有 N 个窗口单独设置过、拖滑块会清除它们。
- **验证**（`_tmp/probe_all_override.py`，预置与用户一致的 4~5 份 TP 覆盖）：选 progress 时按 TP 显示 a=0；切「全部窗口」提示「当前有 4 个窗口单独设置过参数」；拖 a=0.37 后主窗/进度窗/菜单宿主窗全部 `rgba(34,34,35,0.37)`、`TP={}`、提示已清除 4 个；`probe_all_link.py` 回归全过。
- **产物**：`BunnyZip/BunnyZip.exe`、正式/ lowtest 安装包重打（10:47）。未 commit / push。

## 纯亚克力外壳（主窗/进度窗）+ 开发者模式第⑤区「内部层」参数化 · 2026-12-29 第六轮

- **删掉外层（外壳）那层 UI 底色**：
  - 主窗 `index.html`：`--win-glass` 深/浅都改为 `rgba(0,0,0,0)`，`.window` 去掉 `backdrop-filter: blur(26px) saturate(155%)`（透明窗里采不到桌面，只多一个合成层）。`.window` 仍保留 `background: var(--win-glass, var(--win))`，第③区对主窗的外壳覆盖仍可用。
  - 进度小窗 `progress.html` 上一轮已做：`--glass-bg: 0`、`.prog-card` 无 backdrop-filter；内部白底（主框 .58 / 文件行 .46 / 按钮白底）保留。
  - 内部白底块保留，层次不变；只是不再有“整窗一层白 + 内部再叠白”的双层叠加。
- **第⑤区「内部层」滑块**（`menulab.html` 新卡片，导出重置改为⑥）：按当前页签（深/浅）与①所选窗口生效，**系数 1.0 = 原始外观，0 = 全透明，>1 更实**（0~1.5；文字对比 0~1，0=原样，向纯黑/浅或纯白/深混合最多 50%）：
  - `ic` 内块白底：主窗 `--panel` / `--pop`；进度窗 `--glass-inner-bg`；菜单窗同主窗。
  - `is` 次级块：主窗 `--panel-2` / `--sidebar` / `--win` / `#settingsOverlay .set-side`；进度窗 `--glass-soft-bg`。
  - `ib` 按钮/输入：主窗 `--hover` / `--tb-hover-bg`、浅色 `.btn` 白底（ib≠1 才注入）；进度窗 `--glass-btn-bg` / `--glass-btn-hover` / `--glass-hover`；菜单窗 `--hover`。
  - `it` 文字对比：覆盖 `--text / --text-2 / --text-3`。
  - 存储 `__bzMenuLabLayersV1` = `{ all: {dark,light}, t: {label: {dark,light}} }`；广播 `kind:'layers'`（scope all/label/clearTargets/remove）；与③区参数并行：选「全部窗口」拖动会清各窗口层单独设置（提示）；「取消此窗单独设置」「应用到全部窗口」「全部恢复默认」同步处理两层；接收端 `index.html / progress.html / menupop.html` 各自注入 `#__bzLayerStyle`（在 `BZ_DEV` 块内，发布剥离）。
  - 有效性：`index.html` 主题深色 `--text-2/3` 实际被设计稿覆盖为 `#c7cdd7/#a1a9b5`，层基准表按实际值。
- **验证**（`_tmp/probe_layers.py`）：默认主窗 `.window` = `rgba(0,0,0,0)` 且 `bf=none`；主窗 ic=.4 → `.main` rgba(255,255,255,.22)、is=.5 → `.sidebar` alpha .18、ib=.5 → `--hover` alpha .028、it=.8 → `--text` rgb(13,14,17)；进度窗 ic=.5/is=.25/ib=.5 → 主框 alpha .29 / 文件行 .114 / 按钮 .26；设置窗 set-side is=.3 → alpha .054；菜单窗 --hover/--text 生效；「全部窗口」ic=.7 清掉 4 个覆盖 → 主窗 .384 / 进度 .408；重置全部回默认且 `#__bzLayerStyle` 清空。回归：`probe_unified.py`、`probe_popup.py`、`probe_devmode.py`、`probe_acrylic.py`、`probe_all_link.py`、`probe_all_override.py` 全过；`tools/build_release.py --no-copy` 剥离 4 处 BZ_DEV 区块正常。
- **产物**：`BunnyZip/BunnyZip.exe`（50,762,752 B，含开发者模式）、`BunnyZip-Setup-1.3.10-beta.exe`、`BunnyZip-Setup-1.3.10-beta-lowtest.exe` 重打（11:16）；改动备份 `_tmp/backup_layers/`。未 commit / push。

## 弹出菜单小窗发灰修复 + 固化「当前设计」为默认外观 · 2026-12-29 第七轮

- **弹出菜单发灰（根因 + 修复）**：
  - 现象：主菜单 / 右键菜单 / 子菜单弹出来整体发灰，深色主题下菜单文字像被蒙了一层灰（几乎看不清），浅色主题下底色灰白、文字发虚。
  - 根因：`menupop.html` 的开发者模式接收端 `apply()` 把 ③ 区参数（底色叠加坡度）写到了 `#hostframe` 上，而 `#hostframe` 原本是 `z-index:2` 盖在 `#hostroot`(z-index:1) 的菜单内容**上方**。用户已在开发者模式里存了全局参数（如深色 a=0.93），这层半透明蒙版直接盖住整份菜单 → 文字、底色一起被冲淡发灰。
  - 修复：`menupop.html` 的 `#hostframe` 改为 `z-index:0`（垫在菜单内容下面，只当“底板”）。底板本身也换成固化设计值（见下），去掉旧的 `border-radius:8px` / `--win-border` 默认；因为没加 `backdrop-filter`、`overflow:hidden` 等，圆角/阴影/边框表现不受影响。
  - 验证 `_tmp/probe_popup_gray.py`：默认（无参数）清空存储 → 菜单 crisp；种入全局/单独参数 → `#hostframe` 背景写上了但 `zIndex=0`，`miColor` 保持 `rgb(236,238,242)`（深）`/ rgb(21,23,28)`（浅），截图 `_tmp/diag_popup/*.png` 文字清晰不发灰。
- **固化设计为默认外观（按用户 2026-12-29 11:3x 在已安装版开发者模式里调定的参数，从 WebView2 localStorage 读出）**：
  - 全局（菜单小窗 menupop / menupop2 用）：深 `rgba(34,34,35,.93)` + `blur(23.5px) saturate(130%)`，浅 `rgba(250,250,250,.35)` + `blur(6px) saturate(130%)`，`border transparent`、`border-radius 10px`、`shadow(sh=1)`。
  - 按窗口 ③ 覆盖：`main` 深 a=.73 / 浅 a=.28；`dlg` 深 .40 / 浅 0；`dlg-sub` 深 .31 / 浅 .11；`progress` 深 .10 / 浅 .24（颜色/模糊/圆角其余同全局）。⑤ 内部层与 ④ 整窗亚克力用户没改，保持默认（ic/is/ib=1, it=0；WG 关）。
  - `index.html`：`<html data-win="main|dlg|dlg-sub">`（body 顶部脚本按 Tauri 窗口 label 写，拿不到时按 `?dlg=` 兜底为 dlg / main）；`html[data-theme][data-win=...]` 覆盖 `--win-glass` 与 `--float-glass`；`.window` 非 dlg-mode 加 `backdrop-filter: blur(23.5px/6px) saturate(130%)`；`.menu-pop/.more-menu/.ctx/.pv-select-pop` 的深色模糊 9px→23.5px（浅色 6px 不变）。
  - `progress.html`：`--glass-bg` 深 `rgba(34,34,35,.10)` / 浅 `rgba(250,250,250,.24)`；新增 `--glass-blur` 深 23.5px / 浅 6px；`--glass-border` 改透明；`--glass-shadow` 改为 sh=1 阴影；`.prog-card` 加 `backdrop-filter: blur(var(--glass-blur)) saturate(130%)` 并启用 `box-shadow: var(--glass-shadow)`。
  - `menupop.html`：`#hostframe` 默认底色/圆角/阴影/边框换成上面全局那套（深 .93 / 浅 .35），仍然垫在菜单下面。
  - 开发者模式三处 `DEFAULTS`（index / progress / menupop / menulab）同步改为全局固化值（.93/.35 + 23.5/6 + 250,250,250）；`menulab.html` 新增 `BAKED_TP` / `bakedFor(t)` / `basePairFor(t)`：选某窗口还没单独设参时，滑块起调值 = 它此刻实际生效的默认（有全局记录→P，否则 bakedFor(t)），`btnResetTab` 也回到该窗口的 baked 默认。接收端旧逻辑不变：有 TP 用 TP，有全局 P 用 P，都没有→回到底层的固化 CSS 默认。
  - 发布剥离不受影响：新增的固化 CSS/脚本都在 `BZ_DEV` 区块之外，`tools/build_release.py` 仍只剔除 4 处 BZ_DEV 区块并移除 menulab.html（已核验 stage 内 `data-win` / `rgba(34,34,35,.73)` / `--glass-blur` / `rgba(34,34,35,.93)` 保留，`__bzMenuLab` / `BZ_DEV` 已无）。
- **验证**：
  - 新增 `_tmp/probe_baked.py`（每个场景重启隔离 dev 构建，避免窗口/主题串味）：把用户 localStorage 里的 `__bzMenuLabParamsV1` + `__bzMenuLabTargetsV1` 种进去（= 用户当前看到的外观）vs 清空（= 发布版固化默认），对主窗 `.window/.more-menu/.ctx/.menu-pop`、dlg、dlg-sub、progress `#progCard`、menupop `#hostframe` 逐项比对计算样式（bg/bf/边框/圆角/阴影/层级）——深色、浅色两套 **全部 DIFF=0**。
  - 回归：`probe_layers`（断言改成固化默认：浅色主窗 `rgba(250,250,250,.28)+blur(6px)`）、`probe_all_link`（重置后 main .28 / progress .24）、`probe_all_override`、`probe_unified`、`probe_popup`、`probe_devmode`、`probe_acrylic` 全过；`probe_pure_acrylic` 输出正常（其截图数值已是固化设计，不再是无外壳纯亚克力）。
- **产物（11:50/11:51 重打）**：`BunnyZip/BunnyZip.exe`（50,763,776 B，开发构建含开发者模式）、`BunnyZip-Setup-1.3.10-beta.exe`（30,730,049 B）、`BunnyZip-Setup-1.3.10-beta-lowtest.exe`（30,730,009 B）；`build_release.py --no-copy` 的发布 exe 为 50,785,280 B（未入 BunnyZip/）。备份 `_tmp/backup_baked/`（固化前的 index/progress/menulab，以及只含 z-index 修复、尚未固化的 menupop）。未 commit / push，版本号未动。

## 菜单勾选后保持打开 + 删除 lowtest 测试包 · 2026-12-29 第八轮

- **问题**：工具栏「查看」列菜单（以及菜单栏「视图」里的勾选类菜单项）点一项后菜单小窗立刻收起，鼠标还没移开就要反复重开才能多选几列。
- **原因**：`index.html` 的 `appendMenuItems` 点击处理对所有菜单项统一 `closeAllMenus(); runAction(it)`，勾选类项（`toggle / toggleCol / toggleView`）也走了收起分支。
- **修复**：
  - `index.html`：勾选类菜单项（列显示 / 树形目录 / 信息面板 / 状态栏 / 列表/网格视图 / 窗口置顶）点击后不收起菜单，只执行动作 + `refreshChecks()` 刷新原菜单里的对勾；普通动作项仍立即收起。宿主小窗靠已有的 50ms 后 `refresh(slot)` 重建克隆 HTML 同步对勾。
  - 宿主刷新避免整块菜单“闪一下”：`refresh()` 调 `menu_pop_present` 时带 `soft: true`；`main.rs` 的 `menu_pop_present` 新增 `soft: Option<bool>`，菜单已可见且为 soft 时不再先隐藏再显形，只原地 emit `menu-pop-render` 并等排版回执（120ms 上限）后返回。
- **验证** `_tmp/probe_menu_toggle2.py`（真实指针事件）：打开查看菜单 → 依次点「压缩方式 / 加密算法 / 文件属性」三项，菜单始终保持打开且主窗与 menupop 克隆里的对勾都正确；点主窗空白处收起；「帮助 → 快捷键一览」这类动作项仍正常收起并弹出对话框。截图 `_tmp/diag_menutoggle/*.png`。回归 `probe_popup.py` 正常。
- **清理**：按用户要求删除 `BunnyZip/BunnyZip-Setup-1.3.10-beta-lowtest.exe`（未跟踪文件，Inno 脚本里的 `/DLOWMODE` 分支保留未动）。
- **产物（13:07）**：`BunnyZip/BunnyZip.exe`（50,762,240 B，开发构建）、`BunnyZip-Setup-1.3.10-beta.exe`（30,735,393 B）；`build_release.py --no-copy` 发布构建验证通过（50,785,280 B）。未 commit / push，版本号未动。

## 窗口圆角统一为系统单层（三档可调）+ 阴影说明 · 2026-12-29 第九轮

- **问题**：开发者模式拖「圆角」会出现两层圆角弧线（窗口外轮廓是 Win11 DWM ROUND ≈ 8px，页面外框又按 rd 写 CSS 圆角，常见 10px 或更大 → 两层错位）；「阴影强度」调了没任何效果。
- **原因**：
  - WCA 亚克力永远铺满整窗矩形、不跟随 SetWindowRgn，窗口外轮廓只能由 DWM `DWMWA_WINDOW_CORNER_PREFERENCE` 裁；Win11 只支持 3 档（1=直角 / 2=ROUND 8px / 3=ROUNDSMALL 4px），没有连续半径。
  - 页面又把圆角写成 `rd`（默认 10px），与系统 8px 不一致 → 角上露出两层弧线。
  - 阴影：DWM 外阴影由系统固定绘制、没有强度/尺寸接口；页面 `box-shadow` 写在满窗容器/卡片上会被窗口边界裁掉（完全不可见）；`DWMWA_NCRENDERING_POLICY=DISABLED` 还会连圆角和阴影一起干掉（且只在窗口可见时生效，导致切主题后部分窗口圆角/阴影间歇丢失）。
- **修复**：
  - `main.rs`：`apply_window_glass_to` 去掉 NCRENDERING_POLICY=DISABLED 分支；新增 `dev_corner_map`（仅 devmode 生效）与 `window_shape_lab(label, rd)` 命令（rd<2→1 直角，<6→3 小圆角 4px，否则 2 标准 8px；主窗最大化强制 1），并注册到 invoke_handler。
  - `index.html`：`--radius-win: 10px → 8px`（与 DWM ROUND 一致，发布版默认外观不再有双层弧线）；dev 接收端新增 `snapRd` / `applyShape`（每窗缓存上次档位，调用 `window_shape_lab`），`--radius-win` 随深/浅 rd 套 0/4/8，并监听 `data-theme` 同步系统档位；reset 走 `applyStyleOnly()` 复位；DEFAULTS rd 10→8。
  - `progress.html`：`.prog-card` 默认圆角 10→8；dev apply 用 `snapRd` 写圆角并调 `window_shape_lab`，无参数/重置回 8。
  - `menupop.html`：`#hostframe` 默认圆角 10→8；dev apply 同上；DEFAULTS rd 8。
  - `menulab.html`：DEFAULTS rd 8；圆角滑块改 `min=0 max=8 step=4`（0/4/8 三档）并在输入时吸附；删除「阴影强度」滑块（系统外阴影不可调）并加说明；`targetExtra` 文案同步；ruleFor 与导出 CSS 用 snapRd。
- **验证**（`_tmp/probe_shape.py` + `DwmGetWindowAttribute(...,33)` 直读）：菜单小窗 / 进度小窗 / 主窗三处 rd=0/4/8 时页面外框 radius 与 hwnd 圆角偏好同步为 0/1、4/3、8/2；重置后回 8/2；切主题后主窗偏好仍为 2（圆角与阴影不再丢失）。截图 `_tmp/diag_shape/*.png`（0 直角 / 4 小圆角 / 8 标准圆角，均单层）。回归：`probe_layers`、`probe_menu_toggle2`、`probe_baked`（6 窗×2 主题种子 vs 固化 DIFF 全 0，rd 均吸附 8）、`probe_popup` 全过；`build_release.py --no-copy` 发布构建通过（50,808,832 B）。
- **阴影结论**：窗口外阴影为 Windows DWM 固定绘制，无强度接口；可调外阴影需要额外透明投影窗口（改动大、易闪），暂不做，已移除无效滑块。
- **产物（13:24）**：`BunnyZip/BunnyZip.exe` 50,886,144 B（开发构建）、`BunnyZip-Setup-1.3.10-beta.exe` 30,763,425 B。未 commit / push，版本号未动。


## 0.3.11-beta 拖出加密文件松手后再输密码直写目标文件夹 + 关于/更新图标调整（2026-12-29 本地打包，未推 Git）

- **拖出加密文件新流程**（`index.html`、`dragout.rs`、`main.rs`）：
  - 有可用密码（本会话已验证 / 密码管理器里保存的）时仍走原 OLE 拖放（`drag_out_entries`，带系统拖影）。
  - 无可用密码或候选密码都不对时不再拖动一开始就弹密码框：`drag_drop_release_target`（`dragout::wait_release_target`）轮询左键等到松手，用 `GetCursorPos + WindowFromPoint + GetAncestor(GA_ROOT)` 判断落点：自己进程窗口 → `cancel`；`CabinetWClass/ExploreWClass` → 通过 `IShellWindows → Item → IWebBrowser2::HWND() → LocationURL()` 解析 `file:///…`（UTF-8 百分号解码）得当前目录；`Progman/WorkerW` → `SHGetKnownFolderPath(FOLDERID_Desktop)`；其他 → `other`。
  - 落点为文件夹/桌面：松手后弹密码框（错密码重问），输对后 `drag_out_to_folder`（`dragout::extract_into_folder`）先解压到临时目录再把顶层项目移动/复制进目标文件夹（重名自动 ` (2)`，不覆盖），成功 toast「已复制 N 个项目到「文件夹名」」；无需二次拖动。落点不是文件夹/桌面 → 提示「请把文件拖到文件夹或桌面」。已删除 `left_button_down` / `check_archive_password` 临时命令及「请再次拖动文件」等提示。
  - 已知密码但解压耗时导致松手时拖放没开始（`drag_out_entries` 返回 `again`）：直接按松手落点走 `finishAfterRelease` 写入目标文件夹。
  - 验证：`_tmp/probe_drag_enc_folder.py`（独立隔离实例 + 真实资源管理器窗口 `拖出 目标_测试`，中文/空格路径）—— 松手后 0.3s 弹密码框（松手前无弹框），错密码重问，PW123 → 目标目录出现 `字体备份/` 9 个文件（大小 40000/5 正确），toast 正确；`probe_drag_run.py single`（非加密拖出）回归通过；`probe_about_upd.py` 通过。
- **关于弹窗**：去掉 `#aboutCheckUpd`「检查更新」按钮及对应监听（设置里的 `#setCheckUpd` 保留）；版本显示 0.3.11-beta。
- **检查更新加载图标**：`updCheckingHtml` 的 `.upd-ic.upd-spin` 改用 `ICON_UP_SPIN`（圆环 `M12 3a9 9 0 1 1-6.4 2.6`，与 7Z 压缩进度 `.spin` 同款），下载/发现新版本仍用下箭头 `ICON_UP_NEW`。
- **版本号统一 0.3.11-beta**：Cargo.toml / Cargo.lock / tauri.conf.json / `APP_VERSION` / BunnyZip.nsi / BunnyZipInno.iss（`AppVersion`、`UIForm.Caption`，`VersionInfoVersion=0.3.11.0`）/ webinstaller（ops.rs、两个 Cargo.toml、ui/index.html）/ docs/index.html / README.md / tools/update_manifest.py 示例；安装界面预览稿 `2026-12-24-10-03-56/installer-ui-preview/index.html` 同步并 `archiver/installer/inno/tools/bake_ui.py` 重烘 `u_*.png`。
- **构建与打包**：`python tools/build_release.py --inno`（剔除开发者模式）→ `BunnyZip/BunnyZip.exe` 50,944,512 B（sha256 0b565ee9…）、`BunnyZip-Setup-0.3.11-beta.exe` 30,769,872 B（sha256 167120ed…）；旧 `BunnyZip-Setup-1.3.10-beta.exe` 备份到 `_tmp/archive/old_installers/BunnyZip-Setup-1.3.10-beta-20261229.exe`；`docs/update/latest.json` 由 `tools/update_manifest.py 0.3.11-beta …` 生成；发布版 exe 隔离冒烟通过（关于显示 0.3.11-beta、无检查更新按钮）。未 commit / push。
- **约定更新**：自 0.3.11-beta 起，每个小版本修改都递增版本号（仍带 `-beta` 后缀）。

### 版本线改号：1.3.11-beta → 0.3.11-beta（2026-12-29）

- 用户要求把所有版本号改成 `0.3.11-beta` 并沿用这条版本线。16 个文件做了字面量替换：`archiver/dist/index.html`（APP_VERSION）、`archiver/[src-tauri/Cargo.toml|Cargo.lock|tauri.conf.json]`、`archiver/installer/BunnyZip.nsi`、`archiver/installer/inno/BunnyZipInno.iss`（`AppVersion`、`UIForm.Caption`、`VersionInfoVersion/ProductVersion=0.3.11.0`）、webinstaller（ops.rs / 两个 Cargo.toml / ui/index.html）、`docs/index.html`、`README.md`、`tools/update_manifest.py`、`docs/update/latest.json`、`BUILD.md`，以及安装界面预览稿并重烘 `archiver/installer/inno/ui/u_*.png`。
- 重新 `python tools/build_release.py --inno` → `BunnyZip/BunnyZip.exe` 50,932,736 B（sha256 d2abbcf5…）+ `BunnyZip-Setup-0.3.11-beta.exe` 30,770,068 B（sha256 4fcd21ac…，VersionInfo 0.3.11.0）；旧 `1.3.11-beta` 安装包备份到 `_tmp/archive/old_installers/BunnyZip-Setup-1.3.11-beta-20261229.exe`；`latest.json` 用 `tools/update_manifest.py 0.3.11-beta` 重新生成。发布版隔离冒烟通过（APP_VERSION=0.3.11-beta，关于页显示 0.3.11-beta、无检查更新按钮）。
- 注意：版本号变小后，已经装了 1.3.10-beta 及更早版本的用户在程序内「检查更新」不会提示 0.3.11-beta（`version_is_newer("0.3.11-beta","1.3.10-beta")` 为 false），需手动下载安装包；后续沿 0.3.12-beta / 0.3.13-beta … 递增。


## 0.3.12-beta / 0.3.13-beta Win11 新式右键菜单分组标题图标修复（2026-12-29 打包并推 Git）

- **现象**：Win11 新式右键菜单里「BunnyZip」分组标题（一级）图标不显示 → 补标准资产后显示但有白边/彩边；浅色主题下还露出底色块。二级子命令图标一直正常。
- **根因（实测定论）**：
  - 分组标题图标取稀疏包 AppList 的 `Assets\Square44x44Logo.png`（Explorer 按清单路径直接读 44px 基底再缩放到 28×28 物理像素），**不走** `IExplorerCommand::GetIcon`（二级图标走 GetIcon，所以无此问题）。
  - 只要该 PNG 里有 alpha < 255 的像素（透明圆角 / 半透明边缘），渲染结果边缘就出现 1px 绿/黄/红异常色（如 (150,236,64)、(236,65,64)，不是图标颜色能混合出来的值）；alpha 全 255 则完全干净。已排除：targetsize/scale 限定符、ICO 帧来源、color bleed、硬边 alpha、只留 unplated 变体、28px 原尺寸、换包家族名。
  - 其它压缩软件没事：NanaZip / Bandizip / WinRAR 都是装在 `C:/Program Files\WindowsApps` 的完整签名 MSIX 包（图标走包内 PRI 正常路径）；我们是 `Add-AppxPackage -Register … -ExternalLocation` 的稀疏包，图标在包外无 PRI，只能现读 PNG，命中该缺陷路径。
- **修复**：`archiver/shell/make_assets.py` 改为 `bleed_flatten`——用最近不透明像素的颜色外扩填满透明/半透明区域，再把 alpha 全置 255，69 个资产全部不透明（图标成为实心蓝色方块，不再依赖菜单底色）；稀疏包清单版本 `1.2.3.0 → 1.2.4.0`（`archiver/shell/AppxManifest.xml` 与 `BunnyZip/shell/AppxManifest.xml`）。深色、浅色主题实测右键菜单图标 28×28、边缘异常像素 0、四角为蓝色无底板。
- **打包**：版本号 0.3.12-beta → **0.3.13-beta**（`0.3.13.0`），安装界面预览稿与 `u_*.png` 重烘；`python tools/build_release.py --inno` → `BunnyZip/BunnyZip.exe` 50,944,512 B、`BunnyZip-Setup-0.3.13-beta.exe` 30,892,324 B；旧 `BunnyZip-Setup-0.3.12-beta.exe` 备份到 `_tmp/archive/old_installers/BunnyZip-Setup-0.3.12-beta-20261229.exe`；`docs/update/latest.json` 用 `tools/update_manifest.py 0.3.13-beta … _tmp/notes_0.3.13.txt` 重新生成。
- **说明**：从 1.3.10-beta 起包含：压缩包内文件可直接拖到外部；加密包拖到文件夹松手后再输密码直接解压复制；密码管理器窗口固定尺寸；加密包解压卡 99%/0 字节空壳修复；关于页去检查更新按钮、检查更新圆环图标；版本线 1.3.11 → 0.3.x。


## 0.3.14-beta 修复加密包取消密码后双击仍能通过旧缓存打开图片（2026-12-30）

- **现象**：打开加密 zip 时缩略图弹「请输入密码以预览图片」→ 取消 → 双击图片直接打开了（不弹密码）。
- **根因**：`open_entry` 的图片/非图片分支都先看 `extracted_file_fresh(temp_root/xxx, entry.size)`，命中就直接 `shell_open`；之前解压成功留在 `%TEMP%\BunnyZip\<stem>-<hash>` 的缓存文件不再校验密码 → 取消密码后仍能看旧缓存；传入错误密码时也会因缓存命中“打开成功”。
- **修复**：`sevenz::Archive::verify_password()`（取最小加密条目 test_mode 试解，不写盘）+ `open_entry` 对 `entry.encrypted` 条目：没密码直接返回「该压缩包已加密，请输入密码」（前端走弹密码框）；本次传入新密码时先 `with_cached_archive(...)` + `verify_password()` 校验通过才允许用缓存/打开（校验通过后 `update_pw` 缓存密码，后续不再重复验证）。
- **验证**：`_tmp/probe_cache_pw_flow.py`（dev 与发布 exe 均通过、旧版对照复现）：预热输密码打开 → 重开取消 → 双击弹密码框且不打开 → 输错重问「密码错误，请重新输入」→ 输对才打开；桌面 `hg.zip`（旧缓存 `hg-011dc457`）同样拦截成功。
- **打包**：0.3.13-beta → **0.3.14-beta**（`0.3.14.0`）；位图重烘；`build_release.py --inno` → `BunnyZip/BunnyZip.exe` 50,967,552 B（sha256 7129915e…）、`BunnyZip-Setup-0.3.14-beta.exe` 30,895,057 B（sha256 c0a63500…）；旧 0.3.13 包备份 `_tmp/archive/old_installers/BunnyZip-Setup-0.3.13-beta-20261230.exe`；`latest.json` 已更新；未推 Git（等确认）。


## 0.3.15-beta 错误提示实装：A 组独立错误弹窗 + B 组进度窗结果页 + 预检与逐文件临时替换（2026-12-30）

- **后端**
  - 新增 `archiver/src-tauri/src/uierr.rs`：`BZERR:` 结构化错误协议（`bz()` / `parse_bz()`，自动补纯文本 `msg` 兜底以兼容旧判断）；`reason_of_io` / `classify_replace_error` 归类 locked / perm / toolong / space / data / other / notfound；Restart Manager 查占用程序（`LoadLibraryW("rstrtmgr.dll")` 动态取 `RmStartSession/RmRegisterResources/RmGetList/RmEndSession`，mingw 无导入库），常见进程映射友好名，查不到返回 None（界面显示「占用程序未识别」）；`preflight()`：最近已存在祖先（否则 nodest）→ 写测试文件（拒绝→noperm）→ FAT32 单文件 >4GB（fat32，文件列表最多 200 项）→ 峰值空间 = 新文件 + 将被覆盖的旧同名文件（space）；`find_missing_volume()` 诊断 `name.partN.rar` / `name.00N` / `name.rNN` 缺号。
  - `sevenz.rs`：逐文件先写同目录临时文件 `.{原名}.{pid}.bztemporary`，`SetOperationResult` 时先关句柄再 `MoveFileExW(REPLACE_EXISTING|WRITE_THROUGH)`；失败/数据错误只删临时文件并记入 `failures`（不致命，其余文件继续）；盘满为致命 `fatal = Some("space")`，停写并清当前临时文件、已完成保留；`extract_indices` 返回 `BZERR`：space(phase mid) / cancel(op extract|test) / corrupt(test) / corrupt(extract，全 data) / failures；flat 预览与 test_mode 不走临时文件。
  - `main.rs`：新命令 `diagnose_open_failure`、`preflight_extract`、`ui_action`（emit 到 main 的 `ui-action`）、`error_open`（`errwin` 独立窗口，加载 `error.html`，485 宽，复用图标/无边框/玻璃/定位）、`error_state`、`error_close`、`window_center_on_main`；`capabilities/default.json` 的 `windows` 加 `errwin`；`set_window_theme` 同步 `errwin` 亚克力与 `app-theme`。
- **前端**
  - `archiver/dist/error.html`（新）：A 组 6 种 kind（space / fat32 / noperm / nodest / missing_volume / openfail），按 `.dialog` 实际尺寸 `setSize` + `window_center_on_main`，字体落定后再量一次（避免首次量到回退字体行高、窗口多出几像素）；按钮 `data-act` → `ui_action` + `error_close`（`open_folder` 不关窗）。
  - `progress.html`：新增 `#pwFail` 渲染 B 组结果页（space / failures(全 locked→占用名单 否则按原因分组) / corrupt(test|extract) / test_ok / cancel(extract|test)），`body.fail-mode` 隐藏进度卡；名单卡 `simple-card scroll-list`（`max-height:128px` 卡片内滚动），占用程序列去边框纯文字；`showResultUi()` 只接管白名单 kind，未知 kind 回退旧失败卡片；`fitWindow()` 在 fail 模式按 `#pwFail .progwin` 定尺寸；按钮 `data-fa`（min/close/retry_extract/continue_extract/repair）→ `ui_action` + 关窗。
  - `index.html`：`parseBzErr / showErrorDialog / onUiAction / lastExtractJob`；`runExtract` 在开进度窗前调 `preflight_extract`（失败→`error_open` 弹 A 组弹窗、不写盘），catch 中 BZERR 透传 `ui` 给进度窗；`testArchive` 成功 → `ui.test_ok`，BZERR → `ui`；`openPath` 失败时 `diagnose_open_failure` → A3/A4 弹窗；主窗监听 `ui-action` 分发 open_folder / reselect / repair / change_dest / recheck / retry_extract / continue_extract。
- **自测**：Rust `cargo test --features custom-protocol -- --skip open_and_extract` → 23 passed / 6 ignored（旧 `open_and_extract` 依赖缺失的 `_tmp/test.7z`，与本轮无关）；Playwright + mock `__TAURI__`（工作区 `_tmp/`）：`test_error_win.py`（error.html 全过）、`test_progress_fail.py`（progress.html 44 项全过）、`test_index_wiring.py`（index.html 30 项全过）。
- **打包**：0.3.14-beta → **0.3.15-beta**（`0.3.15.0`），16 处同步 + 安装界面预览稿并 `bake_ui.py` 重烘；`build_release.py --inno` → `BunnyZip/BunnyZip.exe` 51,329,024 B、`BunnyZip-Setup-0.3.15-beta.exe` 30,964,455 B（sha256 36c39881…）；旧 0.3.14 包备份 `_tmp/archive/old_installers/BunnyZip-Setup-0.3.14-beta-20261230.exe`；`latest.json` 已更新；未推 Git（等确认）。


## 0.3.16-beta 错误弹窗磨砂外观与拖动（2026-12-30）

- **错误弹窗磨砂**（`archiver/dist/error.html`）：`.dialog` 背景深 `rgba(30,31,36,.40)` / 浅 `rgba(250,250,252,.48)`、圆角 4px（对齐 DWM ROUNDSMALL），`backdrop-filter: blur(22px) saturate(140%)`，叠在系统亚克力（`apply_window_glass_to` 含 errwin）上。
- **错误弹窗可拖动**：整窗指针拖动（`outerPosition/setPosition`），排除按钮/链接/输入框/`code` 可划选文字/滚动条；拖动时 `body.err-dragging`。
- **开发者模式错误预览**：`menu_lab_demo_error(kind)` 支持 6 种错误（space/fat32/noperm/nodest/missing_volume/openfail）；`menulab.html` 增「错误类型」chips 行（`#errKindRow`，仅选中 errwin 显示，记住上次类型）；`error.html` 增 BZ_DEV 接收端（`errwin` label、`__bzErrStyle`、内部层、`window_shape_lab`、`probeBack`）；`menulab.html` `BAKED_TP.errwin`。
- **打包**：0.3.15-beta → **0.3.16-beta**（`0.3.16.0`），16 处同步 + 安装界面预览稿并 `bake_ui.py` 重烘；`build_release.py --inno` → `BunnyZip/BunnyZip.exe` 51,405,824 B、`BunnyZip-Setup-0.3.16-beta.exe` 30,966,405 B（sha256 50dc30fd…）；旧 0.3.15 包备份 `_tmp/archive/old_installers/BunnyZip-Setup-0.3.15-beta-20261230.exe`；`latest.json` 已更新。
- **官网截图**：壁纸+亚克力磨砂合成 6 张（screen-dark-grid / light-grid / dark-list / encrypt / progress / result），展示区移除错误弹窗截图，结果页改整宽卡（`shot-wide`/`span12`）；`docs/assets/screen-error.png` 删除。
