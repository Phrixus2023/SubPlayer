; SubPlayer Windows 安装程序（Inno Setup 6）
; 目标：免管理员安装到 %LOCALAPPDATA%\Programs\SubPlayer，带标准卸载项。
; 用户下载的模型（models\）不是安装文件，卸载时不会被删。
;
; 打包流程（在仓库根执行）：
;   python 脚本先把发布目录铺到 dist\SubPlayer\，再
;   .tools\inno6\ISCC.exe installer\subplayer.iss
; 路径都相对本脚本，换一台机器也能直接编。

#define AppName "SubPlayer"
#define AppVer "0.8.0"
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
CloseApplications=yes
RestartApplications=no
AllowNoIcons=yes
MinVersion=10.0

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加快捷方式："; Flags: unchecked

[Files]
; 安装包只带程序本体：运行产物（logs、会话态、临时波形、已选模型）一律不带，
; 装完就是全新状态，界面上模型显示「未下载」。
Source: "{#SrcDir}\*"; DestDir: "{app}"; Excludes: "logs\*,work\*"; Flags: ignoreversion recursesubdirs createallsubdirs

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
