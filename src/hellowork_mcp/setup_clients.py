"""Configuration automatique de Claude Desktop (et de Claude Code et Codex si présents).

Appelé par `hellowork-mcp --setup-claude` et par les scripts install.ps1 / install.sh.
Le fichier existant est fusionné (les autres serveurs sont conservés) et une copie de sauvegarde est faite.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from datetime import datetime
from pathlib import Path

SERVER_NAME = "hellowork"
ENV_CONFIG = "HELLOWORK_MCP_CLAUDE_CONFIG"  # chemin forcé (tests, installations atypiques)


def executable_path() -> str:
    """Chemin absolu de la commande hellowork-mcp de cette installation."""
    scripts = Path(sys.executable).parent
    for name in ("hellowork-mcp.exe", "hellowork-mcp"):
        candidate = scripts / name
        if candidate.exists():
            return str(candidate)
    found = shutil.which("hellowork-mcp")
    if found:
        return str(Path(found).resolve())
    raise FileNotFoundError("Commande hellowork-mcp introuvable : réinstaller le paquet.")


def claude_desktop_config_paths() -> list[Path]:
    """Emplacements possibles du fichier de configuration de Claude Desktop, du plus probable au moins probable."""
    override = os.environ.get(ENV_CONFIG)
    if override:
        return [Path(override)]
    paths: list[Path] = []
    if sys.platform.startswith("win"):
        local = os.environ.get("LOCALAPPDATA")
        if local:
            # Version Microsoft Store : dossier virtualisé du paquet
            for pkg in sorted(Path(local, "Packages").glob("Claude_*")):
                paths.append(pkg / "LocalCache" / "Roaming" / "Claude" / "claude_desktop_config.json")
        appdata = os.environ.get("APPDATA")
        if appdata:
            paths.append(Path(appdata) / "Claude" / "claude_desktop_config.json")
    elif sys.platform == "darwin":
        paths.append(Path.home() / "Library" / "Application Support" / "Claude" / "claude_desktop_config.json")
    else:
        paths.append(Path.home() / ".config" / "Claude" / "claude_desktop_config.json")
    return paths


def _target_config() -> Path:
    paths = claude_desktop_config_paths()
    for path in paths:
        if path.exists():
            return path
    for path in paths:
        if path.parent.exists():
            return path
    return paths[-1]


def configure_claude_desktop(command: str | None = None) -> dict:
    command = command or executable_path()
    path = _target_config()
    data: dict = {}
    backup = None
    if path.exists():
        raw = path.read_text(encoding="utf-8").strip()
        if raw:
            try:
                data = json.loads(raw)
            except json.JSONDecodeError as exc:
                raise ValueError(
                    f"{path} n'est pas un JSON valide ({exc}). Corriger ou supprimer ce fichier puis relancer."
                ) from exc
        backup = path.with_name(f"{path.name}.bak-{datetime.now().strftime('%Y%m%d-%H%M%S')}")
        shutil.copy2(path, backup)
    if not isinstance(data, dict):
        raise ValueError(f"{path} ne contient pas un objet JSON.")
    servers = data.setdefault("mcpServers", {})
    previous = servers.get(SERVER_NAME)
    servers[SERVER_NAME] = {"command": command}
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return {
        "client": "Claude Desktop",
        "config": str(path),
        "backup": str(backup) if backup else None,
        "command": command,
        "replaced_existing_entry": previous is not None,
        "next_step": "Quitter complètement Claude Desktop puis le relancer.",
    }


def configure_claude_code(command: str | None = None) -> dict | None:
    """Ajoute le serveur à Claude Code (portée utilisateur) si la CLI `claude` est installée."""
    claude = shutil.which("claude")
    if not claude:
        return None
    command = command or executable_path()
    subprocess.run([claude, "mcp", "remove", "--scope", "user", SERVER_NAME], capture_output=True, check=False)
    result = subprocess.run(
        [claude, "mcp", "add", "--scope", "user", SERVER_NAME, "--", command],
        capture_output=True,
        text=True,
        check=False,
    )
    return {
        "client": "Claude Code",
        "ok": result.returncode == 0,
        "details": (result.stdout or result.stderr).strip()[:300],
    }


def configure_codex(command: str | None = None) -> dict | None:
    """Ajoute le serveur à Codex (application, extension d'éditeur et CLI partagent ce fichier) s'il est installé."""
    home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".codex")
    if not home.is_dir():
        return None
    path = home / "config.toml"
    text = path.read_text(encoding="utf-8") if path.exists() else ""
    line = f"command = {json.dumps(command or executable_path(), ensure_ascii=False)}"
    header = f"[mcp_servers.{SERVER_NAME}]"
    section = re.compile(rf"(?ms)^{re.escape(header)}[ \t]*$.*?(?=^\[|\Z)")
    found = section.search(text)
    if found:
        block, replaced = re.subn(r"(?m)^command\s*=.*$", lambda _: line, found[0], count=1)
        if not replaced:
            block = found[0].replace(header, f"{header}\n{line}", 1)
        new = text[: found.start()] + block + text[found.end() :]
    else:
        new = f"{text.rstrip()}\n\n{header}\n{line}\n".lstrip()
    if sys.version_info >= (3, 11):
        import tomllib

        try:
            tomllib.loads(new)
        except tomllib.TOMLDecodeError as exc:
            return {"client": "Codex", "ok": False, "details": f"{path} non modifié, contenu TOML inattendu : {exc}"}
    backup = None
    if text and new != text:
        backup = path.with_name(f"{path.name}.bak-{datetime.now().strftime('%Y%m%d-%H%M%S')}")
        shutil.copy2(path, backup)
    path.write_text(new, encoding="utf-8")
    return {
        "client": "Codex",
        "ok": True,
        "config": str(path),
        "backup": str(backup) if backup else None,
        "next_step": "Fermer puis relancer Codex.",
    }


def setup_all(include_claude_code: bool = True) -> dict:
    command = executable_path()
    report = {"command": command, "clients": [configure_claude_desktop(command)]}
    if include_claude_code and os.environ.get("HELLOWORK_MCP_SETUP_CLAUDE_CODE", "1") != "0":
        code = configure_claude_code(command)
        if code:
            report["clients"].append(code)
    codex = configure_codex(command)
    if codex:
        report["clients"].append(codex)
    return report
