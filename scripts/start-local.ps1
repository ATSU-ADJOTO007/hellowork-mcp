# Démarre le serveur MCP en mode Local (STDIO). Normalement c'est le client MCP qui le lance ;
# ce script sert à vérifier que le serveur démarre (Ctrl+C pour arrêter).
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot '..\rust\target\release\hellowork-mcp.exe') start --mode local
