; Compiled by packaging/v2/build.py with Inno Setup 7.
#define ProjectRoot ExtractFileDir(ExtractFileDir(ExtractFileDir(SourcePath)))
#define Payload ProjectRoot + "\build\release\windows-x64"
#define Artwork ProjectRoot + "\build\windows"

[Setup]
; The same identifier as 1.0.0, so this installs over it.
AppId={{DD00B52D-B952-49DB-91EC-27C32DC3DA30}
AppName=VideoDownloader
AppVersion=2.0.0
AppPublisher=jotadev27
AppPublisherURL=https://github.com/jotadev27/Video-Downloader
AppSupportURL=https://github.com/jotadev27/Video-Downloader/issues
DefaultDirName={localappdata}\Programs\VideoDownloader
DefaultGroupName=VideoDownloader
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupArchitecture=x64
MinVersion=10.0
DisableWelcomePage=no
DisableProgramGroupPage=yes
WizardStyle=modern
WizardImageFile={#Artwork}\wizard-banner.bmp
WizardSmallImageFile={#Artwork}\wizard-logo.bmp
SetupIconFile={#ProjectRoot}\src\video_downloader\assets\VideoDownloader.ico
UninstallDisplayIcon={app}\VideoDownloader\VideoDownloader.exe
LicenseFile={#ProjectRoot}\LICENSE
OutputDir={#ProjectRoot}\installer
OutputBaseFilename=VideoDownloader-2.0.0-windows-x64-setup
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[InstallDelete]
; Program files of 1.0.0 that 2.0.0 no longer uses. Settings in data\ are kept.
Type: filesandordirs; Name: "{app}\VideoDownloader"
Type: filesandordirs; Name: "{app}\tools"
Type: filesandordirs; Name: "{app}\licenses"

[Files]
Source: "{#Payload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\VideoDownloader"; Filename: "{app}\VideoDownloader\VideoDownloader.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\VideoDownloader"; Filename: "{app}\VideoDownloader\VideoDownloader.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\VideoDownloader\VideoDownloader.exe"; Description: "Launch VideoDownloader"; Flags: nowait postinstall skipifsilent
