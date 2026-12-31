# Builds release\T3Tracker.exe. Needs Rust (https://rustup.rs) with the Visual Studio C++ tools.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$cargo = Get-Command cargo -ErrorAction SilentlyContinue
$cargo = if ($cargo) { $cargo.Source } else { "$HOME\.cargo\bin\cargo.exe" }
# One self-contained exe that needs no Visual C++ runtime, without this PC's folder names in it.
$flags = '-Ctarget-feature=+crt-static', "--remap-path-prefix=$HOME=~", '-Clink-arg=/PDBALTPATH:T3Tracker.pdb'
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
& $cargo build --release --locked
if ($LASTEXITCODE) { throw 'Build failed.' }
New-Item release -ItemType Directory -Force | Out-Null
Copy-Item target\release\T3Tracker.exe release -Force
Get-Item release\T3Tracker.exe | Select-Object Name, Length
