# Installs Sidekid for real, checks that everything is where it should be and closed to others, updates it, tries it in a
# standard account and removes it again. Only for a throwaway machine, such as the one GitHub gives us: it also makes an
# account. Run as administrator. See ci.yml for how to make the files.
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$New,   # a newer version
    [Parameter(Mandatory)][string]$Good,  # that one, signed
    [Parameter(Mandatory)][string]$Fake  # that one, signed by someone else
)
$ErrorActionPreference = 'Stop'
$Exe, $New, $Good, $Fake = $Exe, $New, $Good, $Fake | ForEach-Object { (Resolve-Path $_).Path }
$program = Join-Path $env:ProgramFiles 'Sidekid'
$data = Join-Path $program 'data'
$inbox = Join-Path $env:ProgramData 'Sidekid'
$tasks = 'Sidekid', 'Sidekid update', 'Sidekid consent'
$uninstall = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Sidekid'

function Wait-For([string]$What, [scriptblock]$Test, [int]$Seconds = 45) {
    $end = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $end) {
        if (& $Test) { Write-Host "ok: $What"; return }
        Start-Sleep -Milliseconds 500
    }
    foreach ($log in "$data\log.txt", "$program\update-log.txt") { if (Test-Path $log) { Write-Host "-- $log"; Get-Content $log } }
    throw "not ok: $What"
}

function Assert([string]$What, [bool]$Good) { if ($Good) { Write-Host "ok: $What" } else { throw "not ok: $What" } }

function Test-Port { try { $c = [Net.Sockets.TcpClient]::new('127.0.0.1', 47821); $c.Dispose(); $true } catch { $false } }

function Get-Others([string]$Path) {
    (Get-Acl $Path).Access | Where-Object { $_.IdentityReference -notmatch 'SYSTEM$|Administrators$' } | ForEach-Object { "$($_.IdentityReference): $($_.FileSystemRights)" }
}

# The installer ends with a message that waits for a click, so we do not wait for it.
$installer = Start-Process $Exe '--install' -PassThru
Wait-For 'the program is in its place' { Test-Path "$program\sidekid-pc.exe" }
Wait-For 'it is in the list of installed apps' { Test-Path $uninstall }
Wait-For 'the tasks are there' { (Get-ScheduledTask $tasks -ErrorAction SilentlyContinue).Count -eq 3 }
Wait-For 'the installer is done' { Test-Path "$program\tasks.txt" }
Start-Sleep 15
if (-not $installer.HasExited) { Stop-Process $installer }

Assert 'no one else can open the data' (-not (Get-Others $data))
Assert 'the data takes no rights from the folder above' (Get-Acl $data).AreAccessRulesProtected
Assert 'ordinary users can leave an update' ([bool](Get-Others $inbox))
$users = (Get-Acl $program).Access | Where-Object { $_.IdentityReference -match 'Users$' -and $_.FileSystemRights -match 'Write|Modify|FullControl' }
Assert 'ordinary users cannot change the program' (-not $users)
Assert 'the firewall only lets in the home network' ((Get-NetFirewallRule -DisplayName Sidekid | Get-NetFirewallAddressFilter).RemoteAddress -contains 'LocalSubnet')

if (-not (Test-Port)) { Start-Process "$program\sidekid-pc.exe" '--run' }
Wait-For 'it listens' { Test-Port }
$code = "$data\pairing-code.txt"
Wait-For 'there is a pairing code' { Test-Path $code }
Assert 'no one else can read the pairing code' (-not (Get-Others $code))
Assert 'the code looks like a code' ((Get-Content $code -Raw).Trim() -match '^([0-9A-Z]{4}-){4}[0-9A-Z]{4}$')

function Get-Installed { (Get-FileHash "$program\sidekid-pc.exe").Hash }
function Start-Updater { Start-ScheduledTask 'Sidekid update'; Start-Sleep 2; Wait-For 'the updater is done' { (Get-ScheduledTask 'Sidekid update').State -eq 'Ready' } 90 }

# A broken update and a false one change nothing.
$before = Get-Installed
[IO.File]::WriteAllBytes("$inbox\update.bin", [byte[]](1..200))
Start-Updater
Assert 'a broken update is ignored' ((Get-Installed) -eq $before)
Copy-Item $Fake "$inbox\update.bin" -Force
Start-Updater
Assert 'an update signed by someone else is ignored' ((Get-Installed) -eq $before)
Assert 'it still listens' (Test-Port)

# A real one replaces it.
Copy-Item $Good "$inbox\update.bin" -Force
Start-Updater
Get-Content "$program\update-log.txt" -ErrorAction SilentlyContinue | Write-Host
Assert 'the new version is on it' ((Get-Installed) -eq (Get-FileHash $New).Hash)
Wait-For 'the new version listens' { Test-Port }

# The helper for the consent question: as Windows itself, but in the session at the screen. It waits for us for 15 seconds.
Add-Type -Namespace Win -Name Session -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint WTSGetActiveConsoleSessionId();'
$screen = [Win.Session]::WTSGetActiveConsoleSessionId()
Start-ScheduledTask 'Sidekid consent'
Wait-For 'the helper runs as Windows itself, at the screen' {
    Get-CimInstance Win32_Process -Filter "Name='sidekid-pc.exe'" | Where-Object {
        $_.CommandLine -match '--guard-session' -and $_.SessionId -eq $screen -and (Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User -eq 'SYSTEM'
    }
} 12
Wait-For 'and it stops when no one comes' { -not (Get-CimInstance Win32_Process -Filter "Name='sidekid-pc.exe'" | Where-Object CommandLine -match '--guard-session') } 30

# A child with a standard account.
$password = ConvertTo-SecureString ([guid]::NewGuid().ToString() + 'aA1!') -AsPlainText -Force
New-LocalUser 'kid' -Password $password | Out-Null
Add-LocalGroupMember -SID 'S-1-5-32-545' -Member 'kid'
$kid = [pscredential]::new("$env:COMPUTERNAME\kid", $password)
function Test-AsKid([string]$Command) {
    $p = Start-Process cmd.exe "/c $Command" -Credential $kid -LoadUserProfile -WorkingDirectory C:\ -PassThru -Wait -WindowStyle Hidden
    $p.ExitCode -eq 0
}
Assert 'the child can run commands' (Test-AsKid 'exit 0')
Assert 'the child cannot read the pairing code of the administrator' (-not (Test-AsKid "type `"$code`""))
Assert 'the child cannot change the program' (-not (Test-AsKid "echo x> `"$program\x.txt`""))
Assert 'the child cannot stop the updates' (-not (Test-AsKid 'schtasks /Delete /F /TN "Sidekid update"'))
Stop-ScheduledTask 'Sidekid' -ErrorAction SilentlyContinue
Get-Process sidekid-pc -ErrorAction SilentlyContinue | Stop-Process -Force
Wait-For 'the one of the administrator has stopped' { -not (Test-Port) }
# Started like this, a program inherits our environment, so it would look for its folders with us. Signing in for real gives
# it these.
$home1 = (Get-CimInstance Win32_UserProfile | Where-Object LocalPath -match '\\kid(\.|$)' | Select-Object -First 1).LocalPath
Assert 'the child has a profile' ([bool]$home1)
$run = "/c set USERPROFILE=$home1&& set LOCALAPPDATA=$home1\AppData\Local&& set APPDATA=$home1\AppData\Roaming&& `"$program\sidekid-pc.exe`" --run"
Start-Process cmd.exe $run -Credential $kid -LoadUserProfile -WorkingDirectory C:\ -WindowStyle Hidden
Wait-For 'it listens in the account of the child' { Test-Port }
function Get-KidCode { Get-ChildItem C:\Users -Directory -Filter 'kid*' | Get-ChildItem -Recurse -Force -Filter pairing-code.txt -ErrorAction SilentlyContinue | Select-Object -First 1 }
$running = Get-CimInstance Win32_Process -Filter "Name='sidekid-pc.exe'" | ForEach-Object { "$($_.ProcessId) $((Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User) $($_.CommandLine)" }
Write-Host "running: $($running -join ' | ')"
Assert 'it runs as the child' ([bool]($running -match ' kid '))
Wait-For 'the child has a pairing code' { Get-KidCode }
$kidCode = (Get-KidCode).FullName
Write-Host "in $kidCode"
Assert 'and it is not where everyone can read it' (-not (Test-Path "$inbox\pairing-code.txt"))
Assert 'and it is another one' ((Get-Content $kidCode -Raw) -ne (Get-Content $code -Raw))
Get-Process sidekid-pc -ErrorAction SilentlyContinue | Stop-Process -Force

# Installing again keeps the code.
$old = Get-Content $code -Raw
$installer = Start-Process $New '--install' -PassThru
Start-Sleep 20
if (-not $installer.HasExited) { Stop-Process $installer }
Assert 'a second installation keeps the pairing code' ((Get-Content $code -Raw) -eq $old)

# From the folder of the program itself, as the list of installed apps does it. It ends with a message, and only after
# that it erases itself, so here that last bit has to wait.
$remover = Start-Process "$program\sidekid-pc.exe" '--uninstall' -PassThru
Wait-For 'the data is gone' { -not (Test-Path $data) }
Wait-For 'the tasks are gone' { -not (Get-ScheduledTask $tasks -ErrorAction SilentlyContinue) }
Assert 'the inbox is gone' (-not (Test-Path $inbox))
Assert 'it is out of the list of installed apps' (-not (Test-Path $uninstall))
Assert 'the firewall rule is gone' (-not (Get-NetFirewallRule -DisplayName Sidekid -ErrorAction SilentlyContinue))
Assert 'it no longer listens' (-not (Test-Port))
if (-not $remover.HasExited) { Stop-Process $remover }
Remove-LocalUser 'kid'
Write-Host 'Everything is fine.'
