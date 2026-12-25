; Copyright (C) 2026 EvanMa1 and texpeek contributors
; SPDX-License-Identifier: AGPL-3.0-or-later
;
; The installer, for Inno Setup 6.7. CI makes it from the files in dist\:
;
;     ISCC /DVersion=0.1.0 installer\texpeek.iss
;
; It installs for the current user, without administrator rights, and never
; changes which program opens PDF files.

#ifndef Version
  #error Give the version: /DVersion=0.1.0
#endif

[Setup]
; What Windows knows the program by: it must stay the same.
AppId={{EFCCBEE6-4E8C-42B9-81D1-BD91D39F2169}
AppName=texpeek
AppVersion={#Version}
AppVerName=texpeek {#Version}
AppPublisher=EvanMa1
UninstallDisplayName=texpeek
UninstallDisplayIcon={app}\texpeek.exe
SetupIconFile=..\assets\texpeek.ico
PrivilegesRequired=lowest
DefaultDirName={autopf}\texpeek
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; Folders of the user may have been moved to another drive with a junction.
; Without administrator rights there is nothing here to guard against.
RedirectionGuard=no
ChangesAssociations=yes
RestartApplications=no
ShowLanguageDialog=auto
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
VersionInfoVersion={#Version}
OutputDir=..\dist
OutputBaseFilename=texpeek-windows-x64-setup

[Languages]
Name: en; MessagesFile: compiler:Default.isl
Name: zh; MessagesFile: ChineseSimplified.isl

[CustomMessages]
en.ShowSettings=Show the settings for VS Code
zh.ShowSettings=查看 VS Code 的设置
en.CloseFirst=texpeek is still open.%n%nClose its windows, then choose Retry.
zh.CloseFirst=texpeek 还开着。%n%n请关闭它的窗口，再点「重试」。

[Tasks]
Name: desktopicon; Description: {cm:CreateDesktopIcon}; GroupDescription: {cm:AdditionalIcons}; Flags: unchecked

[Files]
Source: ..\dist\texpeek.exe; DestDir: {app}; Flags: ignoreversion
Source: ..\dist\LICENSE.txt; DestDir: {app}; Flags: ignoreversion
Source: ..\dist\THIRD-PARTY.txt; DestDir: {app}; Flags: ignoreversion
Source: vscode-settings.en.txt; DestDir: {app}; DestName: vscode-settings.txt; Languages: en; Flags: ignoreversion; AfterInstall: FillInPath
Source: vscode-settings.zh.txt; DestDir: {app}; DestName: vscode-settings.txt; Languages: zh; Flags: ignoreversion; AfterInstall: FillInPath

[Icons]
Name: {autoprograms}\texpeek; Filename: {app}\texpeek.exe
Name: {autodesktop}\texpeek; Filename: {app}\texpeek.exe; Tasks: desktopicon

; Offers texpeek under "Open with" and in the settings for default apps.
[Registry]
Root: HKA; Subkey: Software\Classes\texpeek.pdf; ValueType: string; ValueData: PDF; Flags: uninsdeletekey
Root: HKA; Subkey: Software\Classes\texpeek.pdf\DefaultIcon; ValueType: string; ValueData: """{app}\texpeek.exe"",0"
Root: HKA; Subkey: Software\Classes\texpeek.pdf\Application; ValueType: string; ValueName: ApplicationName; ValueData: texpeek
Root: HKA; Subkey: Software\Classes\texpeek.pdf\shell\open\command; ValueType: string; ValueData: """{app}\texpeek.exe"" ""%1"""
Root: HKA; Subkey: Software\Classes\.pdf\OpenWithProgids; ValueType: none; ValueName: texpeek.pdf; Flags: uninsdeletevalue
Root: HKA; Subkey: Software\texpeek; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: Software\texpeek\Capabilities; ValueType: string; ValueName: ApplicationName; ValueData: texpeek; Flags: uninsdeletekey
Root: HKA; Subkey: Software\texpeek\Capabilities; ValueType: string; ValueName: ApplicationDescription; ValueData: PDF viewer for LaTeX
Root: HKA; Subkey: Software\texpeek\Capabilities\FileAssociations; ValueType: string; ValueName: .pdf; ValueData: texpeek.pdf
Root: HKA; Subkey: Software\RegisteredApplications; ValueType: string; ValueName: texpeek; ValueData: Software\texpeek\Capabilities; Flags: uninsdeletevalue

[Run]
Filename: {app}\vscode-settings.txt; Description: {cm:ShowSettings}; Flags: postinstall shellexec nowait skipifsilent; Check: AreSettingsNew
Filename: {app}\texpeek.exe; Description: {cm:LaunchProgram,texpeek}; Flags: postinstall nowait skipifsilent unchecked

[Code]
var
  Before: String;

function InitializeSetup: Boolean;
begin
  if not RegQueryStringValue(HKA, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{EFCCBEE6-4E8C-42B9-81D1-BD91D39F2169}_is1', 'DisplayVersion', Before) then
    Before := '';
  Result := True;
end;

{ Whether no texpeek was installed before: the settings are only offered
  then. }
function AreSettingsNew: Boolean;
begin
  Result := Before = '';
end;

{ Writes where texpeek.exe is into the settings for VS Code. }
procedure FillInPath;
var
  Name, Line, Exe: String;
  Lines: TArrayOfString;
  I: Integer;
begin
  Name := ExpandConstant(CurrentFileName);
  Exe := ExpandConstant('{app}\texpeek.exe');
  StringChangeEx(Exe, '\', '/', True);
  if not LoadStringsFromFile(Name, Lines) then
    RaiseException('Cannot read ' + Name);
  for I := 0 to GetArrayLength(Lines) - 1 do begin
    Line := Lines[I];
    StringChangeEx(Line, '@@EXE@@', Exe, True);
    Lines[I] := Line;
  end;
  if not SaveStringsToUTF8File(Name, Lines, False) then
    RaiseException('Cannot write ' + Name);
end;

{ Windows does not let anyone write to a program that runs. }
function IsRunning(const Exe: String): Boolean;
var
  F: TFileStream;
begin
  Result := False;
  if FileExists(Exe) then
    try
      F := TFileStream.Create(Exe, fmOpenReadWrite or fmShareExclusive);
      F.Free;
    except
      Result := True;
    end;
end;

function InitializeUninstall: Boolean;
begin
  Result := True;
  while Result and IsRunning(ExpandConstant('{app}\texpeek.exe')) do
    Result := SuppressibleMsgBox(CustomMessage('CloseFirst'), mbError, MB_RETRYCANCEL, IDCANCEL) = IDRETRY;
end;
