# Diagnostic : version, dossier de données, base SQLite, navigateur, accès à Hellowork.
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot '..\rust\target\release\hellowork-mcp.exe') doctor
