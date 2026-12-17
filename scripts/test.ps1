# Lance tous les tests Rust (unitaires et trois modes). Aucun appel à Hellowork, aucune candidature.
# Usage : powershell -ExecutionPolicy Bypass -File scripts\test.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..\rust')
cargo test --locked
exit $LASTEXITCODE
