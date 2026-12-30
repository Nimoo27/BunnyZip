; =====================================================================
;  BunnyZip 安装器（Inno Setup 6 · 自定义四屏 UI，复刻方案 B 设计稿）
;  编译:  ISCC.exe BunnyZipInno.iss
;  UI 位图:  ..\..\..\..\2026-12-24-10-03-56\installer-ui-preview\index.html
;             重新烘焙:  python tools\bake_ui.py
; =====================================================================

#define AppName "BunnyZip"
#define AppVersion "0.3.16-beta"
#define AppExe "BunnyZip.exe"
#define AppPublisher "BunnyZip"
#define AppGUID "{B7D9A3E1-6C2F-4E8A-9B71-2F5C8D0A1E35}"
#define SrcRoot "..\..\.."
#define OutDir "..\..\..\BunnyZip"

; 开发/测试用最低权限变体：ISCC.exe /DLOWMODE BunnyZipInno.iss
#ifdef LOWMODE
  #define BuildSuffix "-lowtest"
  #define ReqPrivileges "lowest"
#else
  #define BuildSuffix ""
  #define ReqPrivileges "admin"
#endif

[Setup]
AppId={{#AppGUID}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
UninstallDisplayName={#AppName}
UninstallDisplayIcon={app}\icon.ico
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
DisableDirPage=yes
DisableWelcomePage=yes
DisableReadyPage=yes
DisableReadyMemo=yes
DisableStartupPrompt=yes
DisableFinishedPage=no
AllowNoIcons=yes
DirExistsWarning=no
PrivilegesRequired={#ReqPrivileges}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
WizardSizePercent=100
ShowLanguageDialog=no
LanguageDetectionMethod=uilanguage
OutputDir={#OutDir}
OutputBaseFilename={#AppName}-Setup-{#AppVersion}{#BuildSuffix}
SetupIconFile=installer-icon.ico
Compression=lzma2/max
SolidCompression=yes
LZMAUseSeparateProcess=yes
; 不使用 Inno 内置的「正在使用中的文件」准备页：它会被隐藏向导带到屏幕外，导致安装卡在 0%。
; 运行中的 BunnyZip.exe 由自定义流程在开始安装前检测、提示并关闭。
CloseApplications=no
RestartApplications=no
SetupLogging=yes
VersionInfoVersion=0.3.16.0
VersionInfoProductVersion=0.3.16.0
VersionInfoCompany={#AppPublisher}
VersionInfoDescription={#AppName} 安装程序
VersionInfoProductName={#AppName}

[LangOptions]
LanguageName=简体中文
DialogFontName=Microsoft YaHei UI
DialogFontSize=9

[Files]
; ---- UI 位图（临时提取，不进安装目录）----
Source: "ui\*.png"; Flags: dontcopy noencryption

; ---- 安装载荷 ----
Source: "{#SrcRoot}\BunnyZip\BunnyZip.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcRoot}\BunnyZip\7z.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcRoot}\BunnyZip\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcRoot}\BunnyZip\7z-License.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcRoot}\BunnyZip\bunnyzip_ctx.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\src-tauri\icons\icon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcRoot}\BunnyZip\shell\*"; DestDir: "{app}\shell"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#SrcRoot}\BunnyZip\icons\*.ico"; DestDir: "{app}\icons"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\icon.ico"
Name: "{group}\卸载 {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\icon.ico"

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM {#AppExe} /F"; Flags: runhidden; RunOnceId: "KillApp"
Filename: "{app}\{#AppExe}"; Parameters: "--unregister-assoc"; Flags: runhidden skipifdoesntexist; RunOnceId: "UnregAssoc"
Filename: "{app}\{#AppExe}"; Parameters: "--unregister-menu"; Flags: runhidden skipifdoesntexist; RunOnceId: "UnregMenu"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\shell"
Type: filesandordirs; Name: "{app}\icons"
Type: filesandordirs; Name: "{app}"

[Code]
const
  PAGE_WELCOME = 0;
  PAGE_DIR = 1;
  PAGE_INST = 2;
  PAGE_FINISH = 3;

  COLOR_TEXT = $003B291E;      { #1e293b }
  COLOR_PANEL_BG = $00FDFBFA;  { #fafbfd }
  COLOR_BLUE = $00FF840A;      { #0a84ff }
  COLOR_GRAY = $008B7464;      { #64748b }
  COLOR_META = $00B8A394;      { #94a3b8 }
  COLOR_SUB = $00937C6B;       { #6b7c93 }
  COLOR_WHITE = $00FFFFFF;
  GWL_EXSTYLE = -20;
  WS_EX_TOOLWINDOW = $00000080;
  WS_EX_APPWINDOW = $00040000;
  APP_MODEL_KEY = 'SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock';
  APP_MODEL_VAL = 'AllowDevelopmentWithoutDevLicense';

var
  UIForm: TSetupForm;
  Bg: array[0..4] of TBitmapImage;
  DirEdit: TEdit;
  LblPct, LblStatus, LblMetaL, LblMetaR: TNewStaticText;
  ProgFill: TBitmapImage;
  HotCancel, HotMain, HotDone, HotChange, HotChk: TBitmapImage;
  CurPage: Integer;
  Pct: Integer;
  UserDir: String;
  TmpDir: String;
  ChkRun: Boolean;
  SilentCompat: Boolean;
  TimerID: Longword;
  HideTimerID: Longword;
  UIReady: Boolean;

procedure UIFormCloseQuery(Sender: TObject; var CanClose: Boolean); forward;

function SetTimer(hWnd: Longword; nIDEvent, uElapse, lpTimerFunc: Longword): Longword;
  external 'SetTimer@user32.dll stdcall';
function KillTimer(hWnd: Longword; nIDEvent: Longword): Longword;
  external 'KillTimer@user32.dll stdcall';
function ShowWindow(hWnd: Longword; nCmdShow: Integer): Longbool;
  external 'ShowWindow@user32.dll stdcall';
function IsWindowVisible(hWnd: Longword): Longbool;
  external 'IsWindowVisible@user32.dll stdcall';
function GetWindowLong(hWnd: Longword; nIndex: Integer): Longint;
  external 'GetWindowLongW@user32.dll stdcall';
function SetWindowLong(hWnd: Longword; nIndex: Integer; dwNewLong: Longint): Longint;
  external 'SetWindowLongW@user32.dll stdcall';
function GetDpiForSystem: Longword;
  external 'GetDpiForSystem@user32.dll stdcall';

function HasArg(const Arg: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), Arg) = 0 then
      Result := True;
end;

function IsSilentSetup: Boolean;
begin
  Result := SilentCompat or WizardSilent;
end;

function PngPath(const FileName: String): String;
begin
  Result := TmpDir + '\' + FileName;
end;

function ProgFile(P: Integer): String;
var
  S: String;
begin
  S := IntToStr(P);
  while Length(S) < 3 do
    S := '0' + S;
  Result := TmpDir + '\u_p' + S + '.png';
end;

procedure ShowUI(Index: Integer; Visible: Boolean);
begin
  if UIReady then
    Bg[Index].Visible := Visible;
end;

procedure ShowPage(P: Integer);
begin
  CurPage := P;
  if not UIReady then
    Exit;

  ShowUI(0, P = PAGE_WELCOME);
  ShowUI(1, P = PAGE_DIR);
  ShowUI(2, P = PAGE_INST);
  if P = PAGE_FINISH then
  begin
    ShowUI(3, ChkRun);
    ShowUI(4, not ChkRun);
  end
  else
  begin
    ShowUI(3, False);
    ShowUI(4, False);
  end;

  DirEdit.Visible := (P = PAGE_DIR);
  if P = PAGE_DIR then
    DirEdit.Text := UserDir;
  LblPct.Visible := (P = PAGE_INST);
  LblStatus.Visible := (P = PAGE_INST);
  LblMetaL.Visible := (P = PAGE_INST);
  LblMetaR.Visible := (P = PAGE_INST);
  ProgFill.Visible := (P = PAGE_INST);

  HotCancel.Visible := (P = PAGE_WELCOME) or (P = PAGE_DIR) or (P = PAGE_INST);
  HotMain.Visible := (P = PAGE_WELCOME) or (P = PAGE_DIR);
  HotDone.Visible := (P = PAGE_FINISH);
  HotChange.Visible := (P = PAGE_DIR);
  HotChk.Visible := (P = PAGE_FINISH);
end;

procedure LoadProg(P: Integer);
var
  Step: Integer;
begin
  if not UIReady then
    Exit;
  Step := (P div 5) * 5;
  if Step < 0 then Step := 0;
  if Step > 100 then Step := 100;
  try
    ProgFill.PngImage.LoadFromFile(ProgFile(Step));
  except
  end;
end;

procedure RunAssocSetup;
var
  Code: Integer;
begin
  ShellExecAsOriginalUser('', ExpandConstant('{app}\{#AppExe}'), '--assoc-setup',
    ExpandConstant('{app}'), SW_SHOWNORMAL, ewNoWait, Code);
end;

procedure CloseSetupNow;
begin
  { Inno 的 TMainForm.Close 只有在向导窗口可见、可用且取消按钮可聚焦时才会真正退出安装，
    而自定义 UI 把向导隐藏了（WizardForm.Visible := False + ShowWindow(0)），
    直接 WizardForm.Close 会被静默忽略（表现为取消按钮 / 标题栏 X 点了没反应）。
    这里先把向导临时设为可见（始终位于屏幕外 -30000，不会闪出），
    再调用 Close 走 Inno 原生取消流程（CancelButtonClick 已把 Confirm 置 False，不弹确认框），
    若仍未退出（例如安装进行中）则恢复隐藏。 }
  { 注意：Inno 在 InitializeWizard 之后自己会把向导 Show 出来（VCL 的 Visible 为 True），
    我们只是用 Win32 ShowWindow(0) 把它藏起来，所以设 WizardForm.Visible := True 是空操作，
    必须直接 ShowWindow；向导始终在屏幕外，且已去掉 WS_EX_APPWINDOW，不会闪出/进任务栏。 }
  ShowWindow(WizardForm.Handle, 8); { SW_SHOWNA }
  try
    WizardForm.Close;
  finally
    if IsWindowVisible(WizardForm.Handle) then
      ShowWindow(WizardForm.Handle, 0);
  end;
end;

{ 隐藏向导被关闭时 Inno 默认会弹确认框；确认框跟随向导定位到屏幕外，表现为 X 没反应。
  这里关闭确认，让 Close / 取消按钮 / 标题栏 X 都直接退出安装。 }
procedure CancelButtonClick(CurPageID: Integer; var Cancel, Confirm: Boolean);
begin
  Confirm := False;
end;

{ 隐藏标准向导，并从任务栏/Alt+Tab 中移除（仅靠移出屏幕仍会留在任务栏） }
procedure HideWizardWindow;
var
  Style: Longint;
begin
  Style := GetWindowLong(WizardForm.Handle, GWL_EXSTYLE);
  Style := (Style and (not WS_EX_APPWINDOW)) or WS_EX_TOOLWINDOW;
  SetWindowLong(WizardForm.Handle, GWL_EXSTYLE, Style);
  ShowWindow(WizardForm.Handle, 0);
end;

{ 通过 tasklist 判断进程是否在运行（比 FindWindow 更可靠，托盘/无窗口状态也能检测到） }
function IsProcessRunning(const ExeName: String): Boolean;
var
  Cmd, OutFile: String;
  Code, I: Integer;
  Lines: TArrayOfString;
begin
  Result := False;
  OutFile := ExpandConstant('{tmp}\bz_tasklist.txt');
  DeleteFile(OutFile);
  Cmd := '/C tasklist /FI "IMAGENAME eq ' + ExeName + '" /NH > "' + OutFile + '" 2>NUL';
  Exec(ExpandConstant('{cmd}'), Cmd, '', SW_HIDE, ewWaitUntilTerminated, Code);
  if LoadStringsFromFile(OutFile, Lines) then
    for I := 0 to GetArrayLength(Lines) - 1 do
      if Pos(LowerCase(ExeName), LowerCase(Lines[I])) > 0 then
      begin
        Result := True;
        Break;
      end;
  DeleteFile(OutFile);
end;

function WaitAppExit(const ExeName: String; Tries: Integer): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to Tries do
  begin
    if not IsProcessRunning(ExeName) then
    begin
      Result := True;
      Exit;
    end;
    Sleep(150);
  end;
  Result := not IsProcessRunning(ExeName);
end;

{ 安装前处理正在运行的 BunnyZip：GUI 下先弹窗确认并关闭，静默安装直接关闭 }
function EnsureAppClosed: Boolean;
var
  Code: Integer;
begin
  Result := True;
  if not IsProcessRunning('{#AppExe}') then
    Exit;

  if IsSilentSetup then
  begin
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /T /IM {#AppExe}', '',
      SW_HIDE, ewWaitUntilTerminated, Code);
    Result := WaitAppExit('{#AppExe}', 24);
    Exit;
  end;

  if MsgBox('检测到 BunnyZip 正在运行。'#13#10#13#10 +
      '安装前需要先退出 BunnyZip，是否立即关闭并继续安装？'#13#10 +
      '（未保存的压缩任务会被中断）', mbConfirmation, MB_YESNO) <> IDYES then
  begin
    Result := False;
    Exit;
  end;

  { 先尝试正常关闭，超时后强制结束 }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM {#AppExe}', '',
    SW_HIDE, ewWaitUntilTerminated, Code);
  if WaitAppExit('{#AppExe}', 10) then
    Exit;

  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /T /IM {#AppExe}', '',
    SW_HIDE, ewWaitUntilTerminated, Code);
  Result := WaitAppExit('{#AppExe}', 24);
  if not Result then
    MsgBox('无法自动关闭 BunnyZip，请手动退出 BunnyZip 后重试。', mbError, MB_OK);
end;

function IsValidInstallDir(const Dir: String): Boolean;
var
  I: Integer;
  Root: String;
begin
  Result := False;
  if Length(Dir) < 3 then
    Exit;
  if (Dir[2] <> ':') or ((Dir[3] <> '\') and (Dir[3] <> '/')) then
    Exit;
  if not (((Dir[1] >= 'A') and (Dir[1] <= 'Z')) or ((Dir[1] >= 'a') and (Dir[1] <= 'z'))) then
    Exit;
  for I := 1 to Length(Dir) do
  begin
    if Dir[I] < #32 then
      Exit;
    if (Dir[I] = '"') or (Dir[I] = '*') or (Dir[I] = '?') or (Dir[I] = '<') or
       (Dir[I] = '>') or (Dir[I] = '|') then
      Exit;
  end;
  Root := Copy(Dir, 1, 3);
  if not DirExists(Root) then
    Exit;
  Result := True;
end;

procedure HotCancelClick(Sender: TObject);
begin
  if CurPage <= PAGE_DIR then
    CloseSetupNow;
end;

procedure StartInstall;
var
  D: String;
begin
  D := Trim(DirEdit.Text);
  while (Length(D) > 3) and (Copy(D, Length(D), 1) = '\') do
    D := Copy(D, 1, Length(D) - 1);
  if D = '' then
    D := ExpandConstant('{autopf}\{#AppName}');

  if not IsValidInstallDir(D) then
  begin
    MsgBox('安装路径无效。'#13#10#13#10 +
      '请输入完整的文件夹路径，例如：D:/Apps/BunnyZip', mbError, MB_OK);
    UIForm.ActiveControl := DirEdit;
    Exit;
  end;

  UserDir := D;
  DirEdit.Text := UserDir;
  if not EnsureAppClosed then
    Exit;

  WizardForm.DirEdit.Text := UserDir;
  Pct := -1;
  ShowPage(PAGE_INST);
  LblPct.Caption := '0%';
  LblStatus.Caption := '正在安装，请稍候…';
  LoadProg(0);
  WizardForm.NextButton.OnClick(WizardForm.NextButton);
end;

procedure HotMainClick(Sender: TObject);
begin
  if CurPage = PAGE_WELCOME then
    ShowPage(PAGE_DIR)
  else if CurPage = PAGE_DIR then
    StartInstall;
end;

procedure HotChangeClick(Sender: TObject);
var
  NewDir: String;
begin
  if CurPage = PAGE_DIR then
  begin
    NewDir := UserDir;
    if BrowseForFolder('请选择 BunnyZip 的安装位置', NewDir, True) then
    begin
      UserDir := NewDir;
      DirEdit.Text := UserDir;
    end;
  end;
end;

procedure HotChkClick(Sender: TObject);
begin
  if CurPage = PAGE_FINISH then
  begin
    ChkRun := not ChkRun;
    ShowPage(PAGE_FINISH);
  end;
end;

procedure HotDoneClick(Sender: TObject);
begin
  if CurPage = PAGE_FINISH then
  begin
    if ChkRun then
      RunAssocSetup;
    WizardForm.NextButton.OnClick(WizardForm.NextButton);
  end;
end;

function MakeHot(L, T, W, H: Integer; Proc: TNotifyEvent): TBitmapImage;
begin
  Result := TBitmapImage.Create(UIForm);
  Result.Parent := UIForm;
  Result.Left := ScaleX(L);
  Result.Top := ScaleY(T);
  Result.Width := ScaleX(W);
  Result.Height := ScaleY(H);
  Result.Stretch := True;
  Result.BackColor := clNone;
  Result.PngImage.LoadFromFile(PngPath('u_stub.png'));
  Result.Cursor := crHandPoint;
  Result.OnClick := Proc;
end;

procedure MakeBg(Index: Integer; const FileName: String);
begin
  Bg[Index] := TBitmapImage.Create(UIForm);
  Bg[Index].Parent := UIForm;
  Bg[Index].Left := 0;
  Bg[Index].Top := 0;
  Bg[Index].Width := UIForm.ClientWidth;
  Bg[Index].Height := UIForm.ClientHeight;
  Bg[Index].Stretch := True;
  Bg[Index].BackColor := COLOR_WHITE;
  Bg[Index].PngImage.LoadFromFile(PngPath(FileName));
  Bg[Index].Visible := False;
end;

procedure InitUI;
begin
  TmpDir := ExpandConstant('{tmp}');
  ExtractTemporaryFile('u_welcome.png');
  ExtractTemporaryFile('u_dir.png');
  ExtractTemporaryFile('u_inst.png');
  ExtractTemporaryFile('u_finish.png');
  ExtractTemporaryFile('u_finish_off.png');
  ExtractTemporaryFile('u_stub.png');
  ExtractTemporaryFile('u_p000.png');
  ExtractTemporaryFile('u_p005.png');
  ExtractTemporaryFile('u_p010.png');
  ExtractTemporaryFile('u_p015.png');
  ExtractTemporaryFile('u_p020.png');
  ExtractTemporaryFile('u_p025.png');
  ExtractTemporaryFile('u_p030.png');
  ExtractTemporaryFile('u_p035.png');
  ExtractTemporaryFile('u_p040.png');
  ExtractTemporaryFile('u_p045.png');
  ExtractTemporaryFile('u_p050.png');
  ExtractTemporaryFile('u_p055.png');
  ExtractTemporaryFile('u_p060.png');
  ExtractTemporaryFile('u_p065.png');
  ExtractTemporaryFile('u_p070.png');
  ExtractTemporaryFile('u_p075.png');
  ExtractTemporaryFile('u_p080.png');
  ExtractTemporaryFile('u_p085.png');
  ExtractTemporaryFile('u_p090.png');
  ExtractTemporaryFile('u_p095.png');
  ExtractTemporaryFile('u_p100.png');

  UIForm := CreateCustomForm(600, 323, False, False);
  UIForm.Caption := 'BunnyZip 0.3.16-beta 安装';
  UIForm.Color := COLOR_WHITE;
  UIForm.BorderStyle := bsSingle;
  UIForm.BorderIcons := [biSystemMenu, biMinimize];
  UIForm.Position := poScreenCenter;
  UIForm.OnCloseQuery := @UIFormCloseQuery;

  MakeBg(0, 'u_welcome.png');
  MakeBg(1, 'u_dir.png');
  MakeBg(2, 'u_inst.png');
  MakeBg(3, 'u_finish.png');
  MakeBg(4, 'u_finish_off.png');

  { --- editable install path on dir page (direct typing + browse) --- }
  DirEdit := TEdit.Create(UIForm);
  DirEdit.Parent := UIForm;
  DirEdit.Left := ScaleX(149);
  DirEdit.Top := ScaleY(201);
  DirEdit.Width := ScaleX(268);
  DirEdit.Height := ScaleY(20);
  DirEdit.BorderStyle := bsNone;
  DirEdit.Color := COLOR_WHITE;
  DirEdit.Font.Name := 'Microsoft YaHei UI';
  DirEdit.Font.Size := 9;
  DirEdit.Font.Color := COLOR_TEXT;
  DirEdit.Text := UserDir;
  DirEdit.Visible := False;

  { --- dynamic percent / status / file line on installing page --- }
  LblPct := TNewStaticText.Create(UIForm);
  LblPct.Parent := UIForm;
  LblPct.Left := ScaleX(117);
  LblPct.Top := ScaleY(172);
  LblPct.Width := ScaleX(96);
  LblPct.Height := ScaleY(32);
  LblPct.AutoSize := False;
  LblPct.Color := COLOR_PANEL_BG;
  LblPct.Font.Name := 'Microsoft YaHei UI';
  LblPct.Font.Size := 19;
  LblPct.Font.Style := [fsBold];
  LblPct.Font.Color := COLOR_BLUE;
  LblPct.Caption := '0%';
  LblPct.Visible := False;

  LblStatus := TNewStaticText.Create(UIForm);
  LblStatus.Parent := UIForm;
  LblStatus.Left := ScaleX(273);
  LblStatus.Top := ScaleY(185);
  LblStatus.Width := ScaleX(210);
  LblStatus.Height := ScaleY(18);
  LblStatus.AutoSize := False;
  LblStatus.Alignment := taRightJustify;
  LblStatus.Color := COLOR_PANEL_BG;
  LblStatus.Font.Name := 'Microsoft YaHei UI';
  LblStatus.Font.Size := 8;
  LblStatus.Font.Color := COLOR_SUB;
  LblStatus.Caption := '正在安装，请稍候…';
  LblStatus.Visible := False;

  LblMetaL := TNewStaticText.Create(UIForm);
  LblMetaL.Parent := UIForm;
  LblMetaL.Left := ScaleX(117);
  LblMetaL.Top := ScaleY(224);
  LblMetaL.Width := ScaleX(210);
  LblMetaL.Height := ScaleY(16);
  LblMetaL.AutoSize := False;
  LblMetaL.Color := COLOR_PANEL_BG;
  LblMetaL.Font.Name := 'Microsoft YaHei UI';
  LblMetaL.Font.Size := 8;
  LblMetaL.Font.Color := COLOR_META;
  LblMetaL.Caption := '正在写入 BunnyZip.exe';
  LblMetaL.Visible := False;

  LblMetaR := TNewStaticText.Create(UIForm);
  LblMetaR.Parent := UIForm;
  LblMetaR.Left := ScaleX(313);
  LblMetaR.Top := ScaleY(224);
  LblMetaR.Width := ScaleX(170);
  LblMetaR.Height := ScaleY(16);
  LblMetaR.AutoSize := False;
  LblMetaR.Alignment := taRightJustify;
  LblMetaR.Color := COLOR_PANEL_BG;
  LblMetaR.Font.Name := 'Microsoft YaHei UI';
  LblMetaR.Font.Size := 8;
  LblMetaR.Font.Color := COLOR_META;
  LblMetaR.Caption := '总大小 58.4 MB';
  LblMetaR.Visible := False;

  ProgFill := TBitmapImage.Create(UIForm);
  ProgFill.Parent := UIForm;
  ProgFill.Left := ScaleX(117);
  ProgFill.Top := ScaleY(211);
  ProgFill.Width := ScaleX(366);
  ProgFill.Height := ScaleY(6);
  ProgFill.Stretch := True;
  ProgFill.BackColor := clNone;
  ProgFill.PngImage.LoadFromFile(ProgFile(0));
  ProgFill.Visible := False;

  { --- invisible click hotspots (transparent png) --- }
  HotCancel := MakeHot(14, 268, 104, 44, @HotCancelClick);
  HotMain := MakeHot(478, 268, 108, 44, @HotMainClick);
  HotDone := MakeHot(246, 268, 108, 44, @HotDoneClick);
  HotChange := MakeHot(420, 195, 62, 34, @HotChangeClick);
  HotChk := MakeHot(150, 188, 300, 48, @HotChkClick);

  UIReady := True;
  ChkRun := True;
  CurPage := PAGE_WELCOME;
  ShowPage(PAGE_WELCOME);
end;

procedure UIFormCloseQuery(Sender: TObject; var CanClose: Boolean);
begin
  CanClose := False;
  if CurPage <= PAGE_DIR then
    CloseSetupNow
  else if CurPage = PAGE_FINISH then
  begin
    { 完成页没有取消按钮，标题栏 X 等同于点「完成」 }
    if ChkRun then
      RunAssocSetup;
    WizardForm.NextButton.OnClick(WizardForm.NextButton);
  end;
end;

procedure HideWizTick(Arg1, Arg2, Arg3, Arg4: Longword);
begin
  { 标准向导保持在屏幕外并隐藏；再持续从任务栏/Alt+Tab 移除，避免出现第二个窗口 }
  if not IsSilentSetup then
  begin
    if IsWindowVisible(WizardForm.Handle) then
      ShowWindow(WizardForm.Handle, 0);
    if WizardForm.Left > -20000 then
      WizardForm.Left := -30000;
  end;
end;

function InitializeSetup: Boolean;
begin
  Result := True;
  SilentCompat := HasArg('/S');
  UIReady := False;
  CurPage := PAGE_WELCOME;
  ChkRun := True;
  Pct := -1;
end;

procedure SilentTick(Arg1, Arg2, Arg3, Arg4: Longword);
begin
  KillTimer(0, TimerID);
  TimerID := 0;
  EnsureAppClosed;
  WizardForm.NextButton.OnClick(WizardForm.NextButton);
end;

procedure SilentFinish;
var
  Code: Integer;
begin
  if HasArg('/AUTOUPDATE=1') then
    Exec('explorer.exe', '"' + ExpandConstant('{app}\{#AppExe}') + '"', '',
      SW_SHOWNORMAL, ewNoWait, Code);
  WizardForm.NextButton.OnClick(WizardForm.NextButton);
end;

procedure InitializeWizard;
var
  Page: TWizardPage;
begin
  { keep a placeholder page so the hidden wizard waits for a "Next" click }
  Page := CreateCustomPage(wpWelcome, '', '');
  UserDir := WizardDirValue;

  if IsSilentSetup then
  begin
    WizardForm.Visible := False;
    { /S 兼容写法：Inno 不把它当静默，这里用定时器自动推进向导 }
    if not WizardSilent then
      TimerID := SetTimer(0, 0, 400, CreateCallback(@SilentTick));
  end
  else
  begin
    InitUI;
    WizardForm.Visible := False;
    HideWizardWindow;
    HideTimerID := SetTimer(0, 0, 40, CreateCallback(@HideWizTick));
    UIForm.Show;
  end;
end;

{ --- 复刻 NSIS 后端：右键菜单（Win11 稀疏包需临时打开开发者模式） --- }
procedure RegisterContextMenu;
var
  Restore, ResCode: Integer;
  HadVal: Cardinal;
  NeedRestore, WasMissing: Boolean;
  AppExe: String;
begin
  AppExe := ExpandConstant('{app}\{#AppExe}');
  NeedRestore := False;
  WasMissing := False;
  Restore := 0;

  if RegQueryDWordValue(HKLM, APP_MODEL_KEY, APP_MODEL_VAL, HadVal) then
  begin
    if HadVal <> 1 then
    begin
      NeedRestore := True;
      Restore := Integer(HadVal);
      RegWriteDWordValue(HKLM, APP_MODEL_KEY, APP_MODEL_VAL, 1);
    end;
  end
  else
  begin
    NeedRestore := True;
    WasMissing := True;
    RegWriteDWordValue(HKLM, APP_MODEL_KEY, APP_MODEL_VAL, 1);
  end;

  Exec(AppExe, '--register-menu', ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ResCode);

  if NeedRestore then
  begin
    if WasMissing then
      RegDeleteValue(HKLM, APP_MODEL_KEY, APP_MODEL_VAL)
    else
      RegWriteDWordValue(HKLM, APP_MODEL_KEY, APP_MODEL_VAL, Cardinal(Restore));
  end;

  if (ResCode <> 0) and (not IsSilentSetup) then
    MsgBox('右键菜单集成未完成。'#13#10#13#10 +
      '安装完成后可打开 BunnyZip「设置 → 集成到右键菜单」重试。', mbInformation, mb_Ok);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep = ssPostInstall then
  begin
#ifndef LOWMODE
    RegisterContextMenu;
    if IsSilentSetup then
    begin
      Exec(ExpandConstant('{app}\{#AppExe}'), '--register-assoc', ExpandConstant('{app}'),
        SW_HIDE, ewWaitUntilTerminated, Code);
      if HasArg('/AUTOUPDATE=1') then
        Exec('explorer.exe', '"' + ExpandConstant('{app}\{#AppExe}') + '"', '',
          SW_SHOWNORMAL, ewNoWait, Code);
    end;
#endif
  end;
end;

procedure CurInstallProgressChanged(CurProgress, MaxProgress: Integer);
var
  NewPct: Integer;
begin
  if not UIReady then
    Exit;
  if MaxProgress > 0 then
    NewPct := (CurProgress * 100) div MaxProgress
  else
    NewPct := 0;
  if NewPct > 100 then
    NewPct := 100;
  if NewPct = Pct then
    Exit;
  Pct := NewPct;
  if CurPage = PAGE_INST then
  begin
    LblPct.Caption := IntToStr(NewPct) + '%';
    LoadProg(NewPct);
    LblPct.Refresh;
    ProgFill.Refresh;
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpFinished then
  begin
    if IsSilentSetup then
    begin
      if not WizardSilent then
        SilentFinish;
    end
    else
    begin
      ChkRun := True;
      ShowPage(PAGE_FINISH);
    end;
  end;
end;
