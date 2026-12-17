# Compile la version Rust en mode optimisé et copie le binaire dans %USERPROFILE%\.cargo\bin
# sous le nom hellowork-mcp-rs.exe (pour ne pas remplacer la version Python installée par uv).
# Usage : powershell -ExecutionPolicy Bypass -File scripts\build.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..\rust')
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$dest = Join-Path $env:USERPROFILE '.cargo\bin\hellowork-mcp-rs.exe'
Copy-Item 'target\release\hellowork-mcp.exe' $dest -Force
Write-Host "Binaire installe : $dest"
