# The app of the parent on a real Windows, together with the real program for the child on the same machine: installs both,
# pairs them and takes pictures of every tab. Only for a throwaway machine. Run as administrator:
#   pwsh tools/try-parent.ps1 -Parent Sidekid.exe -Child sidekid-pc.exe -Shots folder
# With -Download for the ready-made downloads. Those fetch the codec for the picture, and cannot be told what to do.
param([Parameter(Mandatory)][string]$Parent, [Parameter(Mandatory)][string]$Child, [Parameter(Mandatory)][string]$Shots, [switch]$Download)
$ErrorActionPreference = 'Stop'
$Parent, $Child = $Parent, $Child | ForEach-Object { (Resolve-Path $_).Path }
New-Item -ItemType Directory -Force $Shots | Out-Null
$Shots = (Resolve-Path $Shots).Path

function Wait-For([string]$What, [scriptblock]$Test, [int]$Seconds = 40) {
    $end = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $end) { if (& $Test) { Write-Host "ok: $What"; return }; Start-Sleep -Milliseconds 400 }
    if (Get-Command Save-Screen -ErrorAction SilentlyContinue) { Save-Screen '99-not-ok' }
    throw "not ok: $What"
}
# `Start-Process -Wait` would also wait for the app that the installation starts, and that one never stops.
function Install-App { $p = Start-Process $Parent '--install' -PassThru; if (-not $p.WaitForExit(60000)) { throw 'not ok: installing takes too long' } }
function Get-App { Get-Process Sidekid -ErrorAction SilentlyContinue }

# First the installation, in the account of the parent.
$there = Join-Path $env:LOCALAPPDATA 'Programs\Sidekid\Sidekid.exe'
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Sidekid.lnk'
Install-App
Wait-For 'the app is in its place' { Test-Path $there }
Wait-For 'it is in the Start menu' { Test-Path $link }
Wait-For 'it starts with Windows' { (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run').Sidekid -match '--quiet' }
Wait-For 'it is in the list of installed apps' { Test-Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Sidekid' }
Wait-For 'it runs' { (Get-App).Path -contains $there }
Start-Sleep 3
if (-not (Get-App)) { throw 'not ok: it keeps running' }
$first = (Get-App).Id
Start-Process $there; Start-Sleep 3
if (@(Get-App).Count -ne 1 -or (Get-App).Id -ne $first) { throw 'not ok: starting it again only shows the open one' }
Write-Host 'ok: starting it again only shows the open one'
Install-App
Wait-For 'installing again replaces the open one' { @(Get-App).Count -eq 1 -and (Get-App).Id -ne $first }
Get-App | Stop-Process -Force

# Then the program of the child, and the two together.
$installer = Start-Process $Child '--install' -PassThru
$code = Join-Path $env:ProgramFiles 'Sidekid\data\pairing-code.txt'
Wait-For 'the program of the child has a code' { Test-Path $code }
Start-Sleep 12
if (-not $installer.HasExited) { Stop-Process $installer }
if (-not (Get-Process sidekid-pc -ErrorAction SilentlyContinue)) { Start-Process "$env:ProgramFiles\Sidekid\sidekid-pc.exe" '--run' }
$settings = Join-Path $env:RUNNER_TEMP 'parent'; $camera = Join-Path $env:RUNNER_TEMP 'camera'
New-Item -ItemType Directory -Force $settings, $camera | Out-Null
@{ code = (Get-Content $code -Raw).Trim(); child = 'Sam'; address = '127.0.0.1'; language = 'en' } | ConvertTo-Json | Set-Content "$settings\pairing.json"
$env:SIDEKID_DIR = $settings; $env:SIDEKID_SHOTS = $camera
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$area = [Windows.Forms.Screen]::PrimaryScreen.Bounds
function Save-Screen([string]$Name) {
    $picture = [Drawing.Bitmap]::new($area.Width, $area.Height)
    [Drawing.Graphics]::FromImage($picture).CopyFromScreen($area.Location, [Drawing.Point]::Empty, $area.Size)
    $picture.Save("$Shots\$Name.png"); $picture.Dispose()
}
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Hand {
    [StructLayout(LayoutKind.Sequential)] public struct Box { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindow(string kind, string title);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Box box);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint what, int x, int y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint what, UIntPtr extra);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, IntPtr a, IntPtr b);
    public static bool Sees(string kind) { return IsWindowVisible(FindWindow(kind, null)); }
    public static Box Where(string kind) { Box b; GetWindowRect(FindWindow(kind, null), out b); return b; }
    public static void Move(int x, int y) { SetCursorPos(x, y); mouse_event(1, 1, 0, 0, UIntPtr.Zero); }
    public static void Click(int x, int y) { Move(x, y); mouse_event(2, 0, 0, 0, UIntPtr.Zero); mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
    // Windows only lets a program do this right after a key.
    public static void Front(IntPtr window) { keybd_event(18, 0, 0, UIntPtr.Zero); SetForegroundWindow(window); keybd_event(18, 0, 2, UIntPtr.Zero); }
    public static void Escape() { keybd_event(27, 0, 0, UIntPtr.Zero); keybd_event(27, 0, 2, UIntPtr.Zero); }
    // A right click on the eye next to the clock, as Windows reports it.
    public static void Eye() { PostMessage(FindWindow("SidekidMessage", null), 0x8001, IntPtr.Zero, (IntPtr)0x205); }
}
'@
if ($Download) {
    $codec = 'openh264-2.7.0-win64.dll'
    Wait-For 'the program of the child has the codec' { Test-Path "$env:ProgramFiles\Sidekid\data\$codec" } 90
    $app = Start-Process $there -PassThru
    Wait-For 'the app of the parent has the codec' { Test-Path "$settings\$codec" } 90
    Start-Sleep 12
} else {
    $app = Start-Process $Parent -PassThru -RedirectStandardError "$Shots\parent-errors.txt" -RedirectStandardOutput "$Shots\parent-output.txt"
    function Do-It([string]$Command, [int]$Seconds = 3) { Set-Content "$camera\do" $Command -NoNewline; Start-Sleep $Seconds }
    function Save-Picture([string]$Name, [string]$From = 'window') { if (Test-Path "$camera\$From.png") { Copy-Item "$camera\$From.png" "$Shots\$Name.png" -Force } }
    Wait-For 'the app takes pictures of itself' { Test-Path "$camera\window.png" }
    Do-It 'tab 0' 6; Save-Picture '1-screen'
    # The window has to fit on the screen, and the one here is as low as that of a small laptop.
    $picture = [Drawing.Image]::FromFile("$Shots\1-screen.png"); $height = $picture.Height; $picture.Dispose()
    if ($height -ge $area.Height) { throw "not ok: the window is $height high on a screen of $($area.Height)" }
    Write-Host "ok: the window is $height high and fits on a screen of $($area.Height)"
    Do-It 'tab 1' 5; Save-Picture '2-processes'
    Do-It 'tab 6' 5; Save-Picture '3-sound'
    Do-It 'tab 5' 5; Save-Picture '4-files'
    Do-It 'tab 4' 4; Save-Picture '5-pc'
    Do-It 'log' 3; Save-Picture '6-log'
    Do-It 'tab 0' 2; Do-It 'control' 6; Save-Picture '7-control'
    Do-It 'shell 1' 4; Save-Picture '8-start-menu'
    Do-It 'control' 3; Do-It 'panel' 4; Save-Picture '9-panel' 'panel'; Do-It 'panel' 2

    # The child asks for more time, with the real mouse. First from the warning that the time is nearly over.
    $asked = { Test-Path "$camera\more.png" }
    # Something has to be open, otherwise the play time stands still.
    [Hand]::Escape(); Start-Sleep 1; Start-Process notepad; Start-Sleep 4
    function Play { $n = Get-Process notepad | Where-Object MainWindowHandle | Select-Object -First 1; if ($n) { [Hand]::Front($n.MainWindowHandle) }; [Hand]::Move(300, 400) }
    Play
    Do-It 'minutes -112' 1
    Wait-For 'the child gets a warning' { Play; [Hand]::Sees('SidekidMessage') } 20
    Start-Sleep 1; Save-Screen '10-warning'
    $b = [Hand]::Where('SidekidMessage'); [Hand]::Click(($b.Left + $b.Right) / 2, $b.Bottom - 50)
    Wait-For 'the question reaches the parent' $asked 15
    Save-Picture '11-question' 'more'; Save-Screen '12-asked'
    Do-It 'answer 15' 4
    if (& $asked) { throw 'not ok: the question goes away after an answer' }
    Save-Screen '13-yes'
    # Then when the time is up.
    # Time goes by whole minutes, so up to half a minute can be left.
    $covered = { if ([Hand]::Sees('SidekidCover')) { $true } else { Play; $false } }
    Do-It 'minutes -60' 1
    Wait-For 'the screen is covered when the time is up' $covered 50
    # Someone who is still clicking in a game must not ask by accident.
    $x, $y = ($area.Width / 2), ($area.Height / 2 + 172); [Hand]::Click($x, $y); Start-Sleep 3
    if (& $asked) { throw 'not ok: a click right away does not count' }
    Write-Host 'ok: a click right away does not count'
    Save-Screen '14-time-is-up'
    [Hand]::Click($x, $y)
    Wait-For 'the question reaches the parent from there too' $asked 15
    Start-Sleep 1; Save-Screen '15-waiting'
    Do-It 'answer 15' 3
    Wait-For 'after a yes the screen is free again' { -not [Hand]::Sees('SidekidCover') } 15
    # And after a no there is some peace.
    [Hand]::Move(900, 600); [Hand]::Eye(); Start-Sleep 2; Save-Screen '16-menu'; [Hand]::Escape(); Start-Sleep 1
    Do-It 'minutes -60' 1
    Wait-For 'the screen is covered again' $covered 50
    Start-Sleep 3; [Hand]::Click($x, $y)
    Wait-For 'the child can ask again after a yes' $asked 15
    Do-It 'answer 0' 14; Save-Screen '17-no'; [Hand]::Click($x, $y); Start-Sleep 3
    if (& $asked) { throw 'not ok: after a no the child has to wait' }
    Write-Host 'ok: after a no the child has to wait'
    Do-It 'minutes 60' 3
    Get-Process notepad -ErrorAction SilentlyContinue | Stop-Process
}
# And one of the real screen, with the taskbar and the red eye.
Save-Screen '0-whole-screen'
if ($app.HasExited) { Get-Content "$Shots\parent-errors.txt" -ErrorAction SilentlyContinue; throw "not ok: the app stopped by itself with $($app.ExitCode)" }
Write-Host 'ok: the app is still running'
Copy-Item "$env:ProgramFiles\Sidekid\data\log.txt" "$Shots\child-log.txt"
Stop-Process $app
if (-not $Download -and -not (Test-Path "$Shots\1-screen.png")) { throw 'not ok: no pictures' }
Write-Host 'Everything is fine.'
