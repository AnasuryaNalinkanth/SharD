; SharD setup wizard (Inno Setup 6.3+). Build it with build.ps1, which passes
; the defines below; the output is dist\SharD-Setup.exe.
;
; - Installs per user to %LOCALAPPDATA%\Programs\SharD: no admin prompt, and
;   the auto-updater can replace files there without one.
; - Start Menu entry always, desktop shortcut optional.
; - Registers an uninstaller in Settings > Apps (HKCU).
; - Installs the Microsoft Edge WebView2 Runtime only if it is missing (the
;   Microsoft bootstrapper bundled here, signature checked by build.ps1).
; - Optionally fetches yt-dlp, FFmpeg and Deno for YouTube import through
;   SharD itself (GitHub releases, SHA-256 checked, see media/ytdlp.rs).
; - Never touches the data folder (%LOCALAPPDATA%\SharD), not even on uninstall.
; - Waits for (or asks you to quit) a running SharD: every SharD process
;   holds the Local\SharD-running mutex.
; - /UPDATE (the auto-updater adds it): wait up to 60 s for SharD to exit,
;   skip the one-time steps, and start SharD again when done.

#ifndef AppVersion
  #error Pass /DAppVersion=x.y.z (build.ps1 does)
#endif
#ifndef SourceExe
  #define SourceExe "..\dist\SharD.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
AppId={{7D219350-F18C-4544-B21D-8458A06F3EEE}
AppName=SharD
AppVersion={#AppVersion}
AppVerName=SharD {#AppVersion}
AppPublisher=SharD
AppPublisherURL=https://github.com/AnasuryaNalinkanth/SharD
AppSupportURL=https://github.com/AnasuryaNalinkanth/SharD/issues
AppUpdatesURL=https://github.com/AnasuryaNalinkanth/SharD/releases
VersionInfoVersion={#AppVersion}
VersionInfoDescription=SharD Setup
PrivilegesRequired=lowest
DefaultDirName={autopf}\SharD
DisableDirPage=yes
UsePreviousAppDir=yes
DisableProgramGroupPage=yes
DisableReadyPage=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir={#OutputDir}
OutputBaseFilename=SharD-Setup
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
UninstallDisplayIcon={app}\SharD.exe
UninstallDisplayName=SharD
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; SharD is closed through its own mutex below, not Restart Manager
CloseApplications=no
RestartApplications=no
SetupMutex=SharD-Setup
ShowLanguageDialog=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "mediatools"; Description: "Download the YouTube import tools now: yt-dlp, FFmpeg and Deno, about 200 MB from their own GitHub releases, checked against GitHub's SHA-256 (SharD can also get them later, in Import)"; GroupDescription: "Optional:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "SharD.exe"; Flags: ignoreversion
#ifdef WebView2Setup
Source: "{#WebView2Setup}"; DestDir: "{tmp}"; DestName: "MicrosoftEdgeWebview2Setup.exe"; Flags: deleteafterinstall; Check: NeedsWebView2
#endif

[Icons]
Name: "{autoprograms}\SharD"; Filename: "{app}\SharD.exe"; Comment: "Your digital life. Piece by piece."
Name: "{autodesktop}\SharD"; Filename: "{app}\SharD.exe"; Tasks: desktopicon; Check: not IsUpdate

[Run]
#ifdef WebView2Setup
Filename: "{tmp}\MicrosoftEdgeWebview2Setup.exe"; Parameters: "/silent /install"; StatusMsg: "Installing the Microsoft Edge WebView2 Runtime..."; Check: NeedsWebView2; Flags: waituntilterminated
#endif
Filename: "{app}\SharD.exe"; Parameters: "--get-media-tools"; StatusMsg: "Downloading yt-dlp, FFmpeg and Deno from GitHub..."; Tasks: mediatools; Check: not IsUpdate; Flags: runhidden waituntilterminated
Filename: "{app}\SharD.exe"; Description: "{cm:LaunchProgram,SharD}"; Flags: nowait postinstall skipifsilent
; an update started by SharD's own updater: bring SharD back
Filename: "{app}\SharD.exe"; Check: IsUpdate and WizardSilent; Flags: nowait

[UninstallDelete]
Type: files; Name: "{app}\SharD.old.exe"
Type: files; Name: "{app}\SharD-update-setup.exe"
Type: files; Name: "{app}\.SharD-update.part"
Type: dirifempty; Name: "{app}"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunName = 'SharD';
  RunningMutex = 'Local\SharD-running';
  WebView2Client = 'Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  QuitText = 'SharD is running. Quit it first: right-click the SharD icon near the clock and choose Quit SharD, then click OK.';

function IsUpdate: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/UPDATE') = 0 then
      Result := True;
end;

function HasWebView2(Root: Integer; Key: String): Boolean;
var
  V: String;
begin
  Result := RegQueryStringValue(Root, Key, 'pv', V) and (V <> '') and (V <> '0.0.0.0');
end;

function NeedsWebView2: Boolean;
begin
  Result := not (HasWebView2(HKLM32, 'SOFTWARE\' + WebView2Client) or
                 HasWebView2(HKLM64, 'SOFTWARE\' + WebView2Client) or
                 HasWebView2(HKCU, 'Software\' + WebView2Client));
end;

{ Wait up to Seconds for every SharD process to exit. }
function WaitForSharD(Seconds: Integer): Boolean;
var
  I: Integer;
begin
  I := 0;
  while CheckForMutexes(RunningMutex) and (I < Seconds * 4) do
  begin
    Sleep(250);
    I := I + 1;
  end;
  Result := not CheckForMutexes(RunningMutex);
end;

{ True once SharD is closed; asks the person (or waits, when silent). }
function SharDClosed(Silent: Boolean): Boolean;
begin
  Result := True;
  if IsUpdate or Silent then
  begin
    Result := WaitForSharD(60);
    if not Result then
      Log('SharD is still running; stopping');
    Exit;
  end;
  while CheckForMutexes(RunningMutex) do
    if MsgBox(QuitText, mbInformation, MB_OKCANCEL) = IDCANCEL then
    begin
      Result := False;
      Exit;
    end;
end;

function InitializeSetup: Boolean;
begin
  Result := SharDClosed(WizardSilent);
end;

function InitializeUninstall: Boolean;
begin
  Result := SharDClosed(UninstallSilent);
end;

function AppExe: String;
begin
  Result := ExpandConstant('{app}\SharD.exe');
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  V: String;
begin
  { Start with Windows: if it is on for an earlier copy (a portable
    SharD.exe), point it here. SharD turns it on itself on its very first
    start, and an "off" choice is left alone. }
  if (CurStep = ssPostInstall) and RegQueryStringValue(HKCU, RunKey, RunName, V) and (Pos('shard', Lowercase(V)) > 0) then
    RegWriteStringValue(HKCU, RunKey, RunName, '"' + AppExe + '" --tray');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  V: String;
begin
  if (CurUninstallStep = usUninstall) and RegQueryStringValue(HKCU, RunKey, RunName, V) and (Pos(Lowercase(AppExe), Lowercase(V)) > 0) then
  begin
    RegDeleteValue(HKCU, RunKey, RunName);
    RegDeleteValue(HKCU, ApprovedKey, RunName);
  end;
  if (CurUninstallStep = usDone) and not UninstallSilent then
    MsgBox('SharD was removed. Your files, keys and settings were kept in ' + ExpandConstant('{localappdata}\SharD') +
           ', so installing SharD again picks up where you left off. Delete that folder yourself only if you are sure you no longer need it.',
           mbInformation, MB_OK);
end;
