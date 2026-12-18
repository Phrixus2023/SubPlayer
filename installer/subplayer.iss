; SubPlayer Windows 安装程序（Inno Setup 6）
; 目标：免管理员安装到 %LOCALAPPDATA%\Programs\SubPlayer，带标准卸载项。
; 用户下载的模型（models\）不是安装文件，卸载时不会被删。
;
; 打包流程（在仓库根执行）：
;   python 脚本先把发布目录铺到 dist\SubPlayer\，再
;   .tools\inno6\ISCC.exe installer\subplayer.iss
; 路径都相对本脚本，换一台机器也能直接编。

#define AppName "SubPlayer"
#define AppVer "0.9.11"
#define SrcDir "..\dist\SubPlayer"
#define IconFile "..\rust\player\assets\icon.ico"

[Setup]
AppId={{EDFC88F5-732B-4D24-B95F-DD43366F6ECB}
AppName={#AppName}
AppVersion={#AppVer}
AppVerName={#AppName} {#AppVer}
AppPublisher=Phrixus
AppPublisherURL=https://github.com/Phrixus2023/SubPlayer
DefaultDirName={localappdata}\Programs\SubPlayer
; 不要记住上一次的 /DIR（做干净机测试时会指到临时目录，下一次手动安装就跟过去了）
UsePreviousAppDir=no
DefaultGroupName=SubPlayer
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\subplayer.exe
UninstallDisplayName=SubPlayer
OutputDir=..\dist\installer
OutputBaseFilename=SubPlayer-{#AppVer}-Setup
CloseApplications=no
RestartApplications=no
AllowNoIcons=yes
MinVersion=10.0

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加快捷方式："; Flags: unchecked

[Files]
; 安装包只带程序本体：运行产物（logs、会话态、临时波形、已选模型）一律不带，
; 装完就是全新状态，界面上模型显示「未下载」。
Source: "{#SrcDir}\*"; DestDir: "{app}"; Excludes: "logs\*,work\*"; Flags: ignoreversion recursesubdirs createallsubdirs
; 覆盖安装前用来收掉旧进程（只在安装期解到 temp）
Source: "stop_under_app.ps1"; DestDir: "{tmp}"; Flags: dontcopy

[InstallDelete]
; 覆盖安装时先清掉旧版整套二进制目录：Inno 不会删掉「新包里已经没有」的旧文件，
; 从 CUDA 版升上来会白留 740 MB 的 cublas 残骸。models\ 是用户权重，不在此列。
Type: filesandordirs; Name: "{app}\vendor"
Type: filesandordirs; Name: "{app}\app"
Type: filesandordirs; Name: "{app}\docs"
; 0.8.0 起运行时搬进 vendor\python，旧版的 .venv（uv 的 trampoline，换机器起不来）不再用
Type: filesandordirs; Name: "{app}\.venv"

[Icons]
Name: "{autoprograms}\SubPlayer"; Filename: "{app}\subplayer.exe"
Name: "{autodesktop}\SubPlayer"; Filename: "{app}\subplayer.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\subplayer.exe"; Description: "启动 SubPlayer"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; 程序自己的运行产物（日志、会话态、已选模型）随卸载清掉；
; models\ 是用户下载的权重，卸载不动它。
Type: filesandordirs; Name: "{app}\logs"
Type: filesandordirs; Name: "{app}\work"

[Code]
// 覆盖安装时最致命的一步：旧进程还活着，vendor\python 里的文件被锁住，Inno 的
// InstallDelete 删不掉，安装半途失败；用户看到的就是一堆「python 相关」的报错。
// 这里在复制文件之前，按安装目录路径把旧进程连同侧车全部收掉（只杀本目录下的，
// 不碰用户别的 Python 工程）。
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  // 覆盖安装会先关掉旧版：交互模式下问一声，别让人丢了没保存的字幕修改
  if FileExists(ExpandConstant('{app}\subplayer.exe')) and not WizardSilent() then
  begin
    if MsgBox('安装程序会先关闭正在运行的 SubPlayer（未保存的字幕修改会丢失）。继续安装吗？',
              mbConfirmation, MB_YESNO) = IDNO then
    begin
      Result := '安装已取消。';
      exit;
    end;
  end;
  ExtractTemporaryFile('stop_under_app.ps1');
  Exec('powershell.exe',
    '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' +
    ExpandConstant('{tmp}\stop_under_app.ps1') + '" -Root "' + ExpandConstant('{app}') + '"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;
