Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "StrFunc.nsh"
${Using:StrFunc} StrStr

!define APP_NAME "BunnyZip"
!define APP_VERSION "1.3.5"
!define APP_EXE "BunnyZip.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\BunnyZip"
!define SRC "..\..\BunnyZip"
!define ICON "..\src-tauri\icons\icon.ico"

; 覆盖安装/卸载时，被资源管理器或缩略图宿主占用的 DLL 无法直接删除；
; 先尝试删除，失败则改名（Windows 允许重命名已加载的 DLL），旧文件由下次启动清理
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

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_PARAMETERS "--assoc-setup"
!define MUI_FINISHPAGE_RUN_TEXT "运行 ${APP_NAME} 并设置文件关联"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"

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
  File "${SRC}\icons\iso.ico"
  File "${SRC}\icons\wim.ico"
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
