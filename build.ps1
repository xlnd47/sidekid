# Builds, on Windows:
#   dist\sidekid-pc.exe   for the pc of the child
#   dist\Sidekid.exe      for the parent
# The app for a parent with a Mac can only be built on a Mac, with build.sh.
#
# Once:  install Rust from https://rustup.rs (it also offers the build tools of Visual Studio)
#        winget install NASM.NASM
# Then:  powershell -ExecutionPolicy Bypass -File build.ps1
#
# The pc only accepts updates signed with the key it was built with. The first build makes such a key for you in
# .config\sidekid\key in your own folder. Keep it: without it you have to install the next version on the pc by hand.
# Another place? Set SIDEKID_KEY first.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# Windows PowerShell does not stop by itself when a program fails.
function Invoke-Program { $program, $rest = $args; & $program @rest; if ($LASTEXITCODE -ne 0) { throw "$program failed" } }

# The installer of NASM does not make it findable.
$env:PATH += ";$env:ProgramFiles\NASM;$env:LOCALAPPDATA\bin\NASM"
foreach ($tool in 'cargo', 'nasm') {
  if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "Missing: $tool. See the top of build.ps1." }
}

# The number of this version; a pc only accepts a higher one.
if (-not $env:SIDEKID_BUILD) { $env:SIDEKID_BUILD = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() }
$key = if ($env:SIDEKID_KEY) { $env:SIDEKID_KEY } else { "$HOME\.config\sidekid\key" }
$target = "$PSScriptRoot\target"
Remove-Item Env:CARGO_TARGET_DIR, Env:SIDEKID_CHILD_APP -ErrorAction SilentlyContinue

Invoke-Program cargo build -q --locked -p sidekid-sign --target-dir "$target\sign"
$sign = "$target\sign\debug\sidekid-sign.exe"
if (-not (Test-Path $key)) {
  New-Item -ItemType Directory -Force (Split-Path $key) | Out-Null
  Invoke-Program $sign new-key $key
  Write-Host "Made a new key: $key"
}
$env:SIDEKID_PUBLIC_KEY = Invoke-Program $sign public-key $key

# Everything inside the .exe, so it also starts on a pc without the libraries of Visual Studio. And without the paths of
# your computer, with your name in them.
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$HOME\.cargo" }
$env:CARGO_ENCODED_RUSTFLAGS = @('-Ctarget-feature=+crt-static', "--remap-path-prefix=$cargo=cargo",
  "--remap-path-prefix=$PSScriptRoot=sidekid") -join [char]0x1f
$for = @('--release', '--locked', '--target', 'x86_64-pc-windows-msvc', '--target-dir', "$target\win")
$exes = "$target\win\x86_64-pc-windows-msvc\release"

# First the program for the pc of the child, because it travels along in the app of the parent, signed.
Invoke-Program cargo build -p sidekid-pc @for
Invoke-Program $sign sign $key $env:SIDEKID_BUILD "$exes\sidekid-pc.exe" "$target\update.bin"
$env:SIDEKID_CHILD_APP = "$target\update.bin"
Invoke-Program cargo build -p sidekid-parent @for

New-Item -ItemType Directory -Force dist | Out-Null
foreach ($exe in 'sidekid-pc.exe', 'Sidekid.exe') {
  # If it needs something that Windows does not have, it will not start.
  $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes("$exes\$exe"))
  $strange = [regex]::Matches($text, '(?i)\b(vcruntime|msvcp)\d+[a-z0-9_]*\.dll') | ForEach-Object Value | Sort-Object -Unique
  if ($strange) { throw "$exe still needs: $strange" }
  Copy-Item "$exes\$exe" dist
}
Get-ChildItem dist | Format-Table Name, Length
