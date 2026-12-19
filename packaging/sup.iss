; Per-user installer for Sup. Build it with scripts/package.ps1, which
; passes the defines below. Needs Inno Setup 6.4 or later.
;
;   iscc /DAppVersion=0.1.0 /DNumericVersion=0.1.0.0 /DFlavor=live
;        /DSourceExe=..\dist\stage\live\sup.exe /DIconFile=..\dist\stage\sup.ico
;        /DNotices=..\THIRD_PARTY_NOTICES.html /O..\dist packaging\sup.iss
;
; Sup installs its own updates with
;
;   /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /LOG=<file>
;
; and adds /RELAUNCH=<mode> after "Restart to update", so Sup starts again
; in the mode it ran in: demo, mock or live. A bare /RELAUNCH uses the main
; shortcut's mode. See crates/sup-update/src/install.rs.

#ifndef AppVersion
  #error Pass /DAppVersion, for example /DAppVersion=0.1.0
#endif
#ifndef NumericVersion
  #define NumericVersion AppVersion + ".0"
#endif
#ifndef Flavor
  #define Flavor "offline"
#endif
#if Flavor != "offline" && Flavor != "live"
  #error Flavor must be offline or live
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\sup.exe"
#endif
#ifndef Notices
  #define Notices "..\THIRD_PARTY_NOTICES.html"
#endif

; The main shortcut opens the mode the flavor is for. The live build opens
; the warning screen first and connects nothing until the owner accepts it.
#if Flavor == "live"
  #define MainArgs "--live"
  #define MainComment "Open Sup with your WhatsApp account"
#else
  #define MainArgs ""
  #define MainComment "Open the offline Sup demo"
#endif

; /DTestId builds a separate "Sup test" app for install tests: its own ID,
; folder, shortcuts and uninstall entry, so it never touches a real Sup
; install. It leaves Sup's registry values alone and deletes a data folder
; only when SUP_DATA_DIR names one.
#ifdef TestId
  #define AppTitle "Sup test"
  #define AppGuid "{{3B8C51D2-9A4E-4F07-8C61-2D7E0A9F5B13}"
  #define FileSuffix "-test"
#else
  #define AppTitle "Sup"
  #define AppGuid "{{D09635F6-43F8-4C79-A646-8FA875900C24}"
  #define FileSuffix ""
#endif

[Setup]
; One AppId for both flavors. Installing either one upgrades the other in
; place and keeps the data folder.
AppId={#AppGuid}
AppName={#AppTitle}
AppVersion={#AppVersion}
AppVerName={#AppTitle} {#AppVersion} ({#Flavor})
AppPublisher=Sup
AppCopyright=Copyright 2026 the Sup authors
VersionInfoVersion={#NumericVersion}
VersionInfoProductVersion={#NumericVersion}
VersionInfoProductTextVersion={#AppVersion} {#Flavor}
VersionInfoDescription=Sup {#Flavor} setup
; Per user, no administrator rights.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\{#AppTitle}
DisableDirPage=auto
DisableProgramGroupPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputBaseFilename=Sup-{#AppVersion}-{#Flavor}{#FileSuffix}-setup
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
UninstallDisplayIcon={app}\sup.exe
UninstallDisplayName={#AppTitle}
#if Flavor == "live"
InfoBeforeFile=live-notice.txt
#endif
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running Sup before replacing it. Restart Manager asks first.
CloseApplications=yes
RestartApplications=no
SetupLogging=yes
ShowLanguageDialog=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Notices}"; DestDir: "{app}"; DestName: "THIRD_PARTY_NOTICES.html"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#AppTitle}"; Filename: "{app}\sup.exe"; Parameters: "{#MainArgs}"; WorkingDir: "{app}"; Comment: "{#MainComment}"
Name: "{userprograms}\{#AppTitle} (mock)"; Filename: "{app}\sup.exe"; Parameters: "--mock"; WorkingDir: "{app}"; Comment: "Open Sup against its built-in mock server"
Name: "{userdesktop}\{#AppTitle}"; Filename: "{app}\sup.exe"; Parameters: "{#MainArgs}"; WorkingDir: "{app}"; Comment: "{#MainComment}"; Tasks: desktopicon

#ifndef TestId
[Registry]
; Sup writes these at runtime. Uninstall removes them so nothing points at
; a missing program: the start-with-Windows entry and the toast app ID.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Sup"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\Sup.Desktop"; Flags: uninsdeletekey dontcreatekey

[UninstallDelete]
; The toast logo Sup renders for Windows notifications, in the data folder.
Type: files; Name: "{code:DataDirFor}\sup-icon.png"
; Decrypted copies of files Sup opened in another app. Sup empties this
; folder at each start; uninstall removes what the last run left.
Type: filesandordirs; Name: "{%TEMP}\Sup\open"
#endif

[Run]
Filename: "{app}\sup.exe"; Parameters: "{#MainArgs}"; Description: "Open Sup"; Flags: nowait postinstall skipifsilent
; After "Restart to update": start Sup again, even though the install is silent.
Filename: "{app}\sup.exe"; Parameters: "{code:RelaunchArgs}"; Flags: nowait; Check: ShouldRelaunch

[Code]
var
  RemoveData: Boolean;

{ The same folder the app uses: SUP_DATA_DIR, or %LOCALAPPDATA%\Sup. }
function DataDir(): String;
begin
  Result := GetEnv('SUP_DATA_DIR');
#ifndef TestId
  if Result = '' then
    Result := ExpandConstant('{localappdata}\Sup');
#endif
end;

{ DataDir for code constants, which pass a parameter. }
function DataDirFor(Param: String): String;
begin
  Result := DataDir();
end;

function HasParam(const Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), Name) = 0 then
      Result := True;
end;

{ /RELAUNCH or /RELAUNCH=<mode>: Sup asked to be started again after the
  install. Mode is demo, mock, live or empty. }
function RelaunchParam(var Mode: String): Boolean;
var
  I: Integer;
  P: String;
begin
  Result := False;
  Mode := '';
  for I := 1 to ParamCount do
  begin
    P := ParamStr(I);
    if CompareText(P, '/RELAUNCH') = 0 then
    begin
      Result := True;
      Mode := '';
    end
    else if CompareText(Copy(P, 1, 10), '/RELAUNCH=') = 0 then
    begin
      Result := True;
      Mode := Lowercase(Copy(P, 11, Length(P) - 10));
    end;
  end;
end;

function ShouldRelaunch(): Boolean;
var
  Mode: String;
begin
  Result := RelaunchParam(Mode);
end;

{ The arguments for the relaunched Sup: the mode it ran in before. }
function RelaunchArgs(Param: String): String;
var
  Mode: String;
begin
  RelaunchParam(Mode);
  if Mode = 'mock' then
    Result := '--mock'
  else if Mode = 'live' then
    Result := '--live'
  else if Mode = 'demo' then
    Result := ''
  else
    Result := '{#MainArgs}';
end;

{ Asks whether to delete the data folder too. The box starts unchecked. }
function AskRemoveData(): Boolean;
var
  Form: TSetupForm;
  Text: TNewStaticText;
  Box: TNewCheckBox;
  OkButton, CancelButton: TNewButton;
  W: Integer;
begin
  Form := CreateCustomForm(ScaleX(440), ScaleY(150), False, True);
  try
    Form.Caption := 'Uninstall Sup';

    Text := TNewStaticText.Create(Form);
    Text.Parent := Form;
    Text.Left := ScaleX(12);
    Text.Top := ScaleY(12);
    Text.Width := Form.ClientWidth - ScaleX(24);
    Text.Height := ScaleY(48);
    Text.AutoSize := False;
    Text.WordWrap := True;
    Text.Caption := 'This removes the Sup app. Your messages, keys and logs stay in ' +
      DataDir() + ' unless you delete them too.';

    Box := TNewCheckBox.Create(Form);
    Box.Parent := Form;
    Box.Left := ScaleX(12);
    Box.Top := ScaleY(66);
    Box.Width := Form.ClientWidth - ScaleX(24);
    Box.Height := ScaleY(20);
    Box.Caption := 'Also delete my messages, keys and logs';
    Box.Checked := False;

    OkButton := TNewButton.Create(Form);
    OkButton.Parent := Form;
    OkButton.Caption := 'Uninstall';
    OkButton.ModalResult := mrOk;
    OkButton.Default := True;

    CancelButton := TNewButton.Create(Form);
    CancelButton.Parent := Form;
    CancelButton.Caption := 'Cancel';
    CancelButton.ModalResult := mrCancel;
    CancelButton.Cancel := True;

    W := Form.CalculateButtonWidth([OkButton.Caption, CancelButton.Caption]);
    OkButton.Width := W;
    CancelButton.Width := W;
    OkButton.Height := ScaleY(23);
    CancelButton.Height := ScaleY(23);
    CancelButton.Left := Form.ClientWidth - ScaleX(12) - W;
    OkButton.Left := CancelButton.Left - ScaleX(6) - W;
    OkButton.Top := Form.ClientHeight - ScaleY(23 + 12);
    CancelButton.Top := OkButton.Top;

    Form.ActiveControl := CancelButton;
    Result := Form.ShowModal() = mrOk;
    RemoveData := Result and Box.Checked;
  finally
    Form.Free();
  end;
end;

function InitializeUninstall(): Boolean;
begin
  { A silent uninstall keeps data unless /REMOVEDATA is passed. }
  if UninstallSilent() then
  begin
    RemoveData := HasParam('/REMOVEDATA');
    Result := True;
  end
  else
    Result := AskRemoveData();
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Dir: String;
begin
  if (CurUninstallStep <> usPostUninstall) or not RemoveData then
    Exit;
  Dir := RemoveBackslashUnlessRoot(DataDir());
  { Never delete a drive root. }
  if (Length(Dir) <= 3) or not DirExists(Dir) then
    Exit;
  Log('Deleting data folder ' + Dir);
  if not DelTree(Dir, True, True, True) then
  begin
    Log('Could not delete ' + Dir);
    if not UninstallSilent() then
      MsgBox('Sup could not delete ' + Dir + '. Close any program using it and delete it yourself.',
        mbError, MB_OK);
  end;
end;
