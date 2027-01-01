; ---------------------------------------------------------------------------
; 桌面 GUI 安装包脚本
;
; 源码目录默认是仓库根的 target\release（相对本脚本所在目录解析）。
; 可用命令行覆盖下面的 define，例如：
;   ISCC.exe /dMyAppVersion=1.2.3 scripts\installer\llt-gui.iss
; 常规用法见同目录的 build.ps1。
; ---------------------------------------------------------------------------

; ---- 可用 /d 覆盖的配置 ---------------------------------------------------
#ifndef MyAppName
  #define MyAppName "LLT"
#endif
#ifndef MyAppVersion
  #define MyAppVersion "0.5.1"
#endif
#ifndef MyAppPublisher
  #define MyAppPublisher "llt"
#endif
#ifndef MyAppExeName
  #define MyAppExeName "llt-gui.exe"
#endif
#ifndef MySourceDir
  #define MySourceDir "..\..\target\release"
#endif
#ifndef MyOutputDir
  #define MyOutputDir "..\..\out\installer"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "llt-gui-setup-" + MyAppVersion
#endif
; 设为 1 时把数据库一起打包（默认 0：应用内自行下载/导入）
#ifndef BundleDb
  #define BundleDb "0"
#endif
#ifndef MyDbSource
  #define MyDbSource "..\..\out\timetable\llt-timetable.sqlite"
#endif

#define MyAppId "{{F040745E-7E01-4815-8224-16C24F46A389}"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
; GUI 把 llt-gui.json 写在 exe 旁（绿色版语义）。装到 {userpf}（当前用户的
; AppData\Local\Programs）而不是 {pf}，这样配置/数据库始终可写，也不需要管理员权限。
DefaultDirName={userpf}\llt
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir={#MyOutputDir}
OutputBaseFilename={#MyOutputBaseFilename}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName={#MyAppName} {#MyAppVersion}
; 不设 SetupIconFile：llt-gui.exe 体积很大，无法内嵌为安装程序图标资源。
; 程序菜单/桌面快捷方式仍以 exe 自身为图标（见 [Icons]）。

[Languages]
Name: "cn"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "其他快捷方式："; Flags: unchecked

[Files]
Source: "{#MySourceDir}\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
#if BundleDb == "1"
; 数据库由卸载程序按用户选择删除（见 [Code]），不随安装日志自动删。
Source: "{#MyDbSource}"; DestDir: "{app}"; Flags: ignoreversion uninsneveruninstall skipifsourcedoesntexist
#endif

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\卸载 {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "立即运行 {#MyAppName}"; Flags: nowait postinstall skipifsilent

; 卸载前询问是否一并删除应用写在 exe 旁的配置、缓存与本地数据。
; 静默卸载（/SILENT、/VERYSILENT）不询问，保留文件。
[Code]
var
  DeleteUserData: Boolean;

function FindAnyFile(const Dir, Pattern: String): Boolean;
var
  FindRec: TFindRec;
begin
  Result := False;
  if FindFirst(Dir + '\' + Pattern, FindRec) then
  begin
    Result := True;
    FindClose(FindRec);
  end;
end;

procedure DeleteFilesMatching(const Dir, Pattern: String);
var
  FindRec: TFindRec;
begin
  if FindFirst(Dir + '\' + Pattern, FindRec) then
  begin
    repeat
      DeleteFile(Dir + '\' + FindRec.Name);
    until not FindNext(FindRec);
    FindClose(FindRec);
  end;
end;

function HasUserData(const Dir: String): Boolean;
begin
  Result :=
    FileExists(Dir + '\llt-gui.json') or
    FileExists(Dir + '\llt-gui.json.tmp') or
    FileExists(Dir + '\llt-gui.json.bad') or
    FileExists(Dir + '\llt-fares.json') or
    FileExists(Dir + '\llt-timetable.sqlite') or
    FileExists(Dir + '\llt-timetable.sqlite.tmp') or
    FindAnyFile(Dir, 'llt-fares.json.*.tmp') or
    FindAnyFile(Dir, 'llt-timetable-*.sqlite') or
    FindAnyFile(Dir, 'llt-timetable-*.sqlite.tmp') or
    FindAnyFile(Dir, '.llt-timetable.sqlite.*.tmp');
end;

procedure DeleteUserDataFiles(const Dir: String);
begin
  DeleteFile(Dir + '\llt-gui.json');
  DeleteFile(Dir + '\llt-gui.json.tmp');
  DeleteFile(Dir + '\llt-gui.json.bad');
  DeleteFile(Dir + '\llt-fares.json');
  DeleteFilesMatching(Dir, 'llt-fares.json.*.tmp');
  DeleteFile(Dir + '\llt-timetable.sqlite');
  DeleteFile(Dir + '\llt-timetable.sqlite.tmp');
  DeleteFilesMatching(Dir, 'llt-timetable-*.sqlite');
  DeleteFilesMatching(Dir, 'llt-timetable-*.sqlite.tmp');
  DeleteFilesMatching(Dir, '.llt-timetable.sqlite.*.tmp');
  RemoveDir(Dir);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Dir: String;
begin
  Dir := ExpandConstant('{app}');
  if CurUninstallStep = usUninstall then
  begin
    DeleteUserData := False;
    if (not UninstallSilent) and HasUserData(Dir) then
      DeleteUserData :=
        SuppressibleMsgBox(
          '是否同时删除 LLT 生成的配置文件与本地数据？' + #13#10 + #13#10 +
          '将删除安装目录下的：' + #13#10 +
          '  llt-gui.json、llt-fares.json' + #13#10 +
          '  llt-timetable.sqlite 及同目录下的备份 / 临时文件' + #13#10 + #13#10 +
          '选择「否」将保留它们，重新安装后可继续使用。',
          mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES;
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    if DeleteUserData then
      DeleteUserDataFiles(Dir);
  end;
end;
