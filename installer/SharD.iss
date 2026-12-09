; SharD setup wizard (Inno Setup 6.3+). Build it with build.ps1, which passes
; the defines below; the output is dist\SharD-Setup.exe.
;
; - Installs per user to %LOCALAPPDATA%\Programs\SharD: no admin prompt, and
;   the auto-updater can replace files there without one.
; - Start Menu entry always, desktop shortcut optional.
; - Registers an uninstaller in Settings > Apps (HKCU).
; - "Select Components" page lists what SharD needs and can use:
;   - SharD itself (fixed). It needs no Visual C++ Redistributable: the C
;     runtime is linked in (rust/.cargo/config.toml).
;   - Microsoft Edge WebView2 Runtime (fixed, the only requirement): installed
;     only if missing, from the Microsoft bootstrapper bundled here
;     (signature checked by build.ps1); the label says which.
;   - YouTube import tools, each one optional: yt-dlp, FFmpeg, Deno, fetched
;     through SharD itself (GitHub releases, SHA-256 checked, media/ytdlp.rs).
;   Types: Full (default, with the tools), SharD only, Custom.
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

[Types]
Name: "full"; Description: "Full: SharD, what it needs, and the YouTube import tools"
Name: "compact"; Description: "SharD only (the YouTube tools can be added later, in Import)"
Name: "custom"; Description: "Custom"; Flags: iscustom

[Components]
Name: "main"; Description: "SharD"; Types: full compact custom; Flags: fixed
Name: "webview2"; Description: "{code:WebView2Label}"; Types: full compact custom; Flags: fixed
Name: "youtube"; Description: "YouTube import tools (downloaded from their own GitHub releases, SHA-256 checked)"; Types: full
Name: "youtube\ytdlp"; Description: "yt-dlp: downloads the videos and songs (about 24 MB)"; Types: full; ExtraDiskSpaceRequired: 25165824
Name: "youtube\ffmpeg"; Description: "FFmpeg: best video quality, MP3 and Opus, embedded tags (about 150 MB download)"; Types: full; ExtraDiskSpaceRequired: 262144000
Name: "youtube\deno"; Description: "Deno: needed by newer yt-dlp for YouTube (about 45 MB download)"; Types: full; ExtraDiskSpaceRequired: 125829120

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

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
Filename: "{app}\SharD.exe"; Parameters: "--get-media-tools {code:MediaTools}"; StatusMsg: "Downloading the YouTube import tools from GitHub..."; Check: WantsMediaTools and not IsUpdate; Flags: runhidden waituntilterminated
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

{ The tools ticked under YouTube import tools, as SharD's list (ytdlp,ffmpeg,deno). }
function MediaTools(Param: String): String;
begin
  Result := '';
  if WizardIsComponentSelected('youtube\ytdlp') then Result := Result + ',ytdlp';
  if WizardIsComponentSelected('youtube\ffmpeg') then Result := Result + ',ffmpeg';
  if WizardIsComponentSelected('youtube\deno') then Result := Result + ',deno';
  if Result <> '' then Delete(Result, 1, 1);
end;

function WantsMediaTools: Boolean;
begin
  Result := MediaTools('') <> '';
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

function WebView2Label(Param: String): String;
begin
  if NeedsWebView2 then
    Result := 'Microsoft Edge WebView2 Runtime: required, not on this PC yet, will be installed'
  else
    Result := 'Microsoft Edge WebView2 Runtime: required, already on this PC';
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
