# Démarre le serveur MCP en mode HTTP sur http://127.0.0.1:8000/mcp (Ctrl+C pour arrêter).
# Créer d'abord un jeton : rust\target\release\hellowork-mcp.exe users add moi
param([int]$Port = 8000, [switch]$Hybrid)
$ErrorActionPreference = 'Stop'
$mode = if ($Hybrid) { 'hybrid' } else { 'http' }
& (Join-Path $PSScriptRoot '..\rust\target\release\hellowork-mcp.exe') start --mode $mode --port $Port
