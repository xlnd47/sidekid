# Tries the box for the part from outside on a real Windows: what it may do, and above all what it may not.
#   powershell -ExecutionPolicy Bypass -File try-door.ps1 <the test program of sidekid-pc> <sidekid-pc.exe>
# In a PowerShell of an administrator it also tries the real program, and the wall in the firewall.
param([Parameter(Mandatory)][string]$Program, [string]$Real)
$ErrorActionPreference = 'Stop'
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Administrators')
"Windows $([Environment]::OSVersion.Version), $env:PROCESSOR_ARCHITECTURE, administrator: $admin"
if ($Real -and $admin) { $env:SIDEKID_EXE = (Resolve-Path $Real).Path }
# Not `Stop` here: what the program writes to its error output is not a mistake of this script.
$ErrorActionPreference = 'Continue'
& $Program doorwin:: --nocapture --test-threads=1 2>&1 | ForEach-Object { "$_" }
exit $LASTEXITCODE
