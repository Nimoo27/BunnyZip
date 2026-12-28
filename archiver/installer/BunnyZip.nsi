Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "WinMessages.nsh"
!include "StrFunc.nsh"
${Using:StrFunc} StrStr

!define APP_NAME "BunnyZip"
!define APP_VERSION "1.3.10-beta"
!define APP_EXE "BunnyZip.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\BunnyZip"
!define SRC "..\..\BunnyZip"
!define ICON "..\src-tauri\icons\icon.ico"
!define ASSETS "assets"

ManifestDPIAwareness PerMonitorV2

!macro PrepOverwrite NAME
  ${If} ${FileExists} "$INSTDIR\${NAME}"
    ClearErrors
    Delete "$INSTDIR\${NAME}"
    ${If} ${Errors}
      ; 仍被占用：改名，旧文件留给 BunnyZip 下次启动清理
      Delete "$INSTDIR\${NAME}.old"
      ClearErrors
      Rename "$INSTDIR\${NAME}" "$INSTDIR\${NAME}.old"
      ${If} ${Errors}
        Delete "$INSTDIR\${NAME}.old2"
        ClearErrors
        Rename "$INSTDIR\${NAME}" "$INSTDIR\${NAME}.old2"
        ${IfNot} ${Errors}
          ; 不设置重启标志：旧文件由 BunnyZip 下次启动时清理，避免安装结束强制提示重启
          Delete "$INSTDIR\${NAME}.old2"
        ${EndIf}
      ${Else}
        Delete "$INSTDIR\${NAME}.old"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

Name "${APP_NAME} ${APP_VERSION}"
!ifndef OUTFILE_NAME
!define OUTFILE_NAME "..\..\BunnyZip\BunnyZip-Setup-${APP_VERSION}.exe"
!endif
OutFile "${OUTFILE_NAME}"
InstallDir "$PROGRAMFILES64\BunnyZip"
InstallDirRegKey HKLM "${UNINST_KEY}" "InstallLocation"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
SetCompressorDictSize 32

; --- Modern BunnyZip installer appearance ---
Caption "BunnyZip ${APP_VERSION} 安装"
UninstallCaption "卸载 BunnyZip"
BrandingText "BunnyZip ${APP_VERSION}"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
; 不显示老式黄色感叹号退出确认框，点 X 直接关闭
!define MUI_BGCOLOR "FFFFFF"
!define MUI_TEXTCOLOR "1F2937"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP "${ASSETS}\header_r.bmp"
!define MUI_HEADERIMAGE_BITMAP_STRETCH "FitControl"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${ASSETS}\wizard.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP_STRETCH "FitControl"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "${ASSETS}\wizard.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP_STRETCH "FitControl"

Var HFontRegular
Var HFontBold
Var HFontHeaderTitle
Var HFontPageTitle

; Recursively set HarmonyOS Sans SC on a window and all its child HWNDs
Var StyleTreeRoot
Var StyleTreeCur
Var StyleTreeFont

!macro STYLE_FONT_TREE UNP FULL
Function ${UNP}Style_FontTree
  Pop $StyleTreeFont
  Pop $StyleTreeRoot
  Push $0
  Push $1
  System::Call 'user32::GetWindow(p $StyleTreeRoot, i 5) p .r0'
  StrCpy $StyleTreeCur $0
  ${While} $StyleTreeCur <> 0
    ; apply font to current child
    System::Call 'user32::SendMessageW(p $StyleTreeCur, i 0x30, p $StyleTreeFont, i 0)'
    System::Call 'user32::GetClassNameW(p $StyleTreeCur, t .r4, i 32)'
    ${If} $4 == "Static"
      SetCtlColors $StyleTreeCur "1F2937" "${MUI_BGCOLOR}"
    ${ElseIf} $4 == "Button"
      System::Call 'user32::GetWindowLongW(p $StyleTreeCur, i -16) i .r5'
      IntOp $5 $5 & 7
      ${If} $5 == 7
        SetCtlColors $StyleTreeCur "1F2937" "${MUI_BGCOLOR}"
      ${EndIf}
    ${EndIf}
    ; descend into first child if exists
    System::Call 'user32::GetWindow(p $StyleTreeCur, i 5) p .r1'
    ${If} $1 <> 0
      StrCpy $StyleTreeCur $1
    ${Else}
      ; climb until next sibling found or back at root
      ${Do}
        System::Call 'user32::GetWindow(p $StyleTreeCur, i 2) p .r0'
        ${If} $0 <> 0
          StrCpy $StyleTreeCur $0
          ${Break}
        ${EndIf}
        System::Call 'user32::GetParent(p $StyleTreeCur) p .r0'
        StrCpy $StyleTreeCur $0
        ${If} $StyleTreeCur = $StyleTreeRoot
          StrCpy $StyleTreeCur 0
          ${ExitDo}
        ${EndIf}
      ${Loop}
    ${EndIf}
  ${EndWhile}
  Pop $1
  Pop $0
FunctionEnd

Function ${UNP}Style_Common
  ; Set outer + inner dialog class background to pure white brush (stock object 0 = WHITE_BRUSH)
  System::Call 'gdi32::GetStockObject(i 0) p .r3'
  System::Call 'user32::SetClassLongPtrW(p $HWNDPARENT, i -10, p r3)' ; GCLP_HBRBACKGROUND = -10
  FindWindow $0 "#32770" "" $HWNDPARENT
  ${If} $0 <> 0
    System::Call 'user32::SetClassLongPtrW(p $0, i -10, p r3)'
    SetCtlColors $0 "" "${MUI_BGCOLOR}"
  ${EndIf}
  Push $HWNDPARENT
  Push $HFontRegular
  Call "${UNP}Style_FontTree"
  SendMessage $mui.Header.Text ${WM_SETFONT} $HFontHeaderTitle 0
  SetCtlColors $HWNDPARENT "" "${MUI_BGCOLOR}"
  SetCtlColors $mui.Header.Text "111827" "${MUI_BGCOLOR}"
  SendMessage $mui.Header.SubText ${WM_SETFONT} $HFontRegular 0
  SetCtlColors $mui.Header.SubText "64748B" "${MUI_BGCOLOR}"
  SetCtlColors $mui.Branding.Text "94A3B8" "${MUI_BGCOLOR}"
  SendMessage $mui.Button.Next ${WM_SETFONT} $HFontBold 0
  System::Call 'user32::RedrawWindow(p $HWNDPARENT, p 0, p 0, i 0x185)'
FunctionEnd

!if "${FULL}" == "1"
Function ${UNP}Style_WelcomeShow
  Call "${UNP}Style_Common"
  SendMessage $mui.WelcomePage.Title ${WM_SETFONT} $HFontPageTitle 0
  SetCtlColors $mui.WelcomePage.Title "0A84FF" "${MUI_BGCOLOR}"
  SendMessage $mui.WelcomePage.Text ${WM_SETFONT} $HFontRegular 0
  SetCtlColors $mui.WelcomePage.Text "475569" "${MUI_BGCOLOR}"
  System::Call 'user32::RedrawWindow(p $HWNDPARENT, p 0, p 0, i 0x185)'
FunctionEnd

Function ${UNP}Style_FinishShow
  Call "${UNP}Style_Common"
  SendMessage $mui.FinishPage.Title ${WM_SETFONT} $HFontPageTitle 0
  SetCtlColors $mui.FinishPage.Title "0A84FF" "${MUI_BGCOLOR}"
  SendMessage $mui.FinishPage.Text ${WM_SETFONT} $HFontRegular 0
  SetCtlColors $mui.FinishPage.Text "475569" "${MUI_BGCOLOR}"
  System::Call 'user32::RedrawWindow(p $HWNDPARENT, p 0, p 0, i 0x185)'
FunctionEnd
!endif

Function ${UNP}Style_PageShow
  Call "${UNP}Style_Common"
FunctionEnd
!macroend

; Create DPI-scaled GDI font (pixel height at 96dpi in $_PX, weight in $_W, dest var in $_V)
!macro STYLE_MAKE_FONT _V _PX _W
  System::Call 'user32::GetDpiForWindow(p $HWNDPARENT) i .r0'
  ${If} $0 <= 0
    StrCpy $0 96
  ${EndIf}
  System::Call 'kernel32::MulDiv(i -${_PX}, i r0, i 96) i .r1'
  System::Call 'gdi32::CreateFontW(i r1, i 0, i 0, i 0, i ${_W}, i 0, i 0, i 0, i 1, i 0, i 0, i 0, i 0, t "HarmonyOS Sans SC") p .r2'
  StrCpy ${_V} $2
!macroend

!macro STYLE_INIT_FONTS UNP
  !insertmacro STYLE_MAKE_FONT $HFontRegular 12 400
  !insertmacro STYLE_MAKE_FONT $HFontBold 12 700
  !insertmacro STYLE_MAKE_FONT $HFontHeaderTitle 16 700
  !insertmacro STYLE_MAKE_FONT $HFontPageTitle 21 700
!macroend

!macro STYLE_LOAD_FONTS
  InitPluginsDir
  CreateDirectory "$PLUGINSDIR\fonts"
  SetOutPath "$PLUGINSDIR\fonts"
  File "${ASSETS}\HarmonyOS_SansSC_Regular.ttf"
  File "${ASSETS}\HarmonyOS_SansSC_Bold.ttf"
  ; FR_PRIVATE (0x10): load only for this installer process, no system-wide install
  System::Call 'gdi32::AddFontResourceExW(t "$PLUGINSDIR\fonts\HarmonyOS_SansSC_Regular.ttf", i 0x10, i 0) i .r0'
  System::Call 'gdi32::AddFontResourceExW(t "$PLUGINSDIR\fonts\HarmonyOS_SansSC_Bold.ttf", i 0x10, i 0) i .r0'
!macroend

!define MUI_PAGE_CUSTOMFUNCTION_SHOW Style_WelcomeShow
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_SHOW Style_PageShow
!insertmacro MUI_PAGE_DIRECTORY
!define MUI_PAGE_CUSTOMFUNCTION_SHOW Style_PageShow
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_PARAMETERS "--assoc-setup"
!define MUI_FINISHPAGE_RUN_TEXT "立即运行 ${APP_NAME} 并设置文件关联"
!define MUI_PAGE_CUSTOMFUNCTION_SHOW Style_FinishShow
!insertmacro MUI_PAGE_FINISH

!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.Style_PageShow
!insertmacro MUI_UNPAGE_CONFIRM
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.Style_PageShow
!insertmacro MUI_UNPAGE_INSTFILES

!define MUI_CUSTOMFUNCTION_GUIINIT Style_GUIInit
!define MUI_CUSTOMFUNCTION_UNGUIINIT un.Style_GUIInit
!insertmacro MUI_LANGUAGE "SimpChinese"
LangString ^Font ${LANG_SIMPCHINESE} "HarmonyOS Sans SC"
LangString ^FontSize ${LANG_SIMPCHINESE} "9"
LangString MUI_TEXT_WELCOME_INFO_TITLE ${LANG_SIMPCHINESE} "欢迎使用 ${APP_NAME} ${APP_VERSION}"
LangString MUI_TEXT_WELCOME_INFO_TEXT ${LANG_SIMPCHINESE} "简洁、轻快的压缩与解压工具。$\r$\n支持 ZIP、7Z、RAR 等主流格式。$\r$\n$\r$\n点击「下一步」开始安装。"
LangString ^DirText ${LANG_SIMPCHINESE} "安装到以下文件夹。点击「安装」开始，或点击「浏览」选择其他位置。"
LangString MUI_TEXT_DIRECTORY_SUBTITLE ${LANG_SIMPCHINESE} "选择 ${APP_NAME} 的安装位置，保持默认即可快速安装。"
LangString MUI_TEXT_INSTALLING_SUBTITLE ${LANG_SIMPCHINESE} "正在安装 ${APP_NAME}，请稍候…"
LangString MUI_TEXT_FINISH_INFO_TITLE ${LANG_SIMPCHINESE} "安装完成"
LangString MUI_TEXT_FINISH_INFO_TEXT ${LANG_SIMPCHINESE} "${APP_NAME} 已成功安装到本机。$\r$\n$\r$\n可勾选下方选项立即运行并设置文件关联，$\r$\n或点击「完成」退出安装程序。"
LangString MUI_UNTEXT_WELCOME_INFO_TITLE ${LANG_SIMPCHINESE} "卸载 ${APP_NAME}"
LangString MUI_UNTEXT_CONFIRM_SUBTITLE ${LANG_SIMPCHINESE} "将从本机移除 ${APP_NAME} 及其文件关联。"

!insertmacro STYLE_FONT_TREE "" 1
!insertmacro STYLE_FONT_TREE "un." 0

Function Style_GUIInit
  !insertmacro STYLE_INIT_FONTS ""
FunctionEnd
Function un.Style_GUIInit
  !insertmacro STYLE_INIT_FONTS "un."
FunctionEnd

Function .onInit
  !insertmacro STYLE_LOAD_FONTS
FunctionEnd

Function un.onInit
  !insertmacro STYLE_LOAD_FONTS
FunctionEnd


Section "Install"
  ; 覆盖安装前先结束正在运行的 BunnyZip，释放 exe 和 7z.dll
  nsExec::ExecToStack 'taskkill /IM ${APP_EXE} /F'
  Pop $0
  SetOutPath "$INSTDIR"
  SetOverwrite on
  !insertmacro PrepOverwrite "${APP_EXE}"
  File "${SRC}\${APP_EXE}"
  !insertmacro PrepOverwrite "7z.dll"
  File "${SRC}\7z.dll"
  !insertmacro PrepOverwrite "WebView2Loader.dll"
  File "${SRC}\WebView2Loader.dll"
  File "${SRC}\7z-License.txt"
  !insertmacro PrepOverwrite "bunnyzip_ctx.dll"
  File "${SRC}\bunnyzip_ctx.dll"
  File "${ICON}"
  SetOutPath "$INSTDIR\shell"
  File "${SRC}\shell\AppxManifest.xml"
  File "${SRC}\shell\install.ps1"
  File "${SRC}\shell\uninstall.ps1"
  SetOutPath "$INSTDIR\shell\Assets"
  File "${SRC}\shell\Assets\logo.png"
  CreateDirectory "$INSTDIR\shell\microsoft.system.package.metadata"
  SetOutPath "$INSTDIR\icons"
  File "${SRC}\icons\zip.ico"
  File "${SRC}\icons\7z.ico"
  File "${SRC}\icons\rar.ico"
  File "${SRC}\icons\gz.ico"
  File "${SRC}\icons\tar.ico"
  File "${SRC}\icons\tgz.ico"
  File "${SRC}\icons\xz.ico"
  File "${SRC}\icons\txz.ico"
  File "${SRC}\icons\bz2.ico"
  File "${SRC}\icons\tbz2.ico"
  File "${SRC}\icons\zst.ico"
  File "${SRC}\icons\iso.ico"
  File "${SRC}\icons\cab.ico"
  File "${SRC}\icons\wim.ico"
  File "${SRC}\icons\lzma.ico"
  File "${SRC}\icons\apk.ico"
  File "${SRC}\icons\jar.ico"
  File "${SRC}\icons\generic.ico"
  SetOutPath "$INSTDIR"

  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\BunnyZip"
  CreateShortcut "$SMPROGRAMS\BunnyZip\BunnyZip.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0
  CreateShortcut "$SMPROGRAMS\BunnyZip\卸载 BunnyZip.lnk" "$INSTDIR\uninstall.exe"
  CreateShortcut "$DESKTOP\BunnyZip.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0

  WriteRegStr HKLM "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKLM "${UNINST_KEY}" "Publisher" "BunnyZip"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\icon.ico"
  WriteRegStr HKLM "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKLM "${UNINST_KEY}" "EstimatedSize" "$0"

  ; 右键菜单（Win11 稀疏包）需要开发者模式，临时打开，注册完立即还原
  StrCpy $R5 "keep"
  ReadRegDWORD $R0 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" "AllowDevelopmentWithoutDevLicense"
  ${If} $R0 != 1
    ReadRegDWORD $R1 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" "AllowDevelopmentWithoutDevLicense"
    ${If} ${Errors}
      StrCpy $R5 "missing"
    ${EndIf}
    WriteRegDWORD HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" "AllowDevelopmentWithoutDevLicense" 1
  ${EndIf}

  nsExec::ExecToStack '"$INSTDIR\${APP_EXE}" --register-menu'
  Pop $0
  Pop $1
  DetailPrint "右键菜单注册结果（$0）：$1"
  ${If} $0 != "0"
    ${IfNot} ${Silent}
      MessageBox MB_ICONEXCLAMATION|MB_OK "右键菜单集成未完成：$\r$\n$1$\r$\n$\r$\n安装完成后可打开 BunnyZip「设置 → 集成到右键菜单」重试。"
    ${EndIf}
  ${EndIf}
  ; 交互安装时文件关联留到完成页由 --assoc-setup 弹窗让用户勾选；静默安装直接全部注册
  ${If} ${Silent}
    nsExec::ExecToStack '"$INSTDIR\${APP_EXE}" --register-assoc'
    Pop $0
  ${EndIf}

  ${If} $R0 != 1
    ${If} $R5 == "missing"
      DeleteRegValue HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" "AllowDevelopmentWithoutDevLicense"
    ${Else}
      WriteRegDWORD HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" "AllowDevelopmentWithoutDevLicense" $R1
    ${EndIf}
  ${EndIf}

  ; 自动更新：BunnyZip 以 /S /AUTOUPDATE=1 启动安装程序，静默安装完成后以普通用户权限重新启动新版
  ${GetParameters} $R6
  ${StrStr} $R7 $R6 "/AUTOUPDATE=1"
  ${If} $R7 != ""
    DetailPrint "自动更新完成，正在重新启动 ${APP_NAME}…"
    Exec 'explorer.exe "$INSTDIR\${APP_EXE}"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  nsExec::ExecToStack 'taskkill /IM ${APP_EXE} /F'
  Pop $0
  nsExec::ExecToStack '"$INSTDIR\${APP_EXE}" --unregister-assoc'
  Pop $0
  nsExec::ExecToStack '"$INSTDIR\${APP_EXE}" --unregister-menu'
  Pop $0

  Delete "$DESKTOP\BunnyZip.lnk"
  Delete "$SMPROGRAMS\BunnyZip\BunnyZip.lnk"
  Delete "$SMPROGRAMS\BunnyZip\卸载 BunnyZip.lnk"
  RMDir "$SMPROGRAMS\BunnyZip"
  DeleteRegKey HKLM "${UNINST_KEY}"

  ; 被占用的 DLL 先改名；不在安装阶段设置重启标志，旧文件由下次启动清理
  ${If} ${FileExists} "$INSTDIR\bunnyzip_ctx.dll"
    Delete "$INSTDIR\bunnyzip_ctx.old.dll"
    ClearErrors
    Rename "$INSTDIR\bunnyzip_ctx.dll" "$INSTDIR\bunnyzip_ctx.old.dll"
  ${EndIf}
  Delete "$INSTDIR\bunnyzip_ctx.old.dll"
  Delete "$INSTDIR\${APP_EXE}.old"
  Delete "$INSTDIR\7z.dll.old"
  Delete "$INSTDIR\WebView2Loader.dll.old"
  RMDir /r "$INSTDIR"
  ; 若仍有被当前会话占用的 .old 残留，下次登录时由 RunOnce 清掉安装目录（不强制重启）
  ${If} ${FileExists} "$INSTDIR\bunnyzip_ctx.old.dll"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\RunOnce" "BunnyZipCleanup" `cmd /c timeout /t 3 /nobreak >nul & rd /s /q "$INSTDIR"`
  ${EndIf}
SectionEnd
