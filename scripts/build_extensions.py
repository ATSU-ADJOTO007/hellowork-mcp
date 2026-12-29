"""Fabrique les paquets à télécharger dans dist/ : Claude Desktop (.mcpb), Chrome et Edge (.zip), Firefox (.zip).

Usage : python scripts/build_extensions.py
Le paquet Claude Desktop demande le programme Rust : cargo build --release (dossier rust/).
"""

from __future__ import annotations

import json
import re
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BROWSER = ROOT / "integrations" / "navigateur"
CLAUDE = ROOT / "integrations" / "claude-desktop"
EXE = ROOT / "rust" / "target" / "release" / "hellowork-mcp.exe"


def write_zip(target: Path, files: dict[str, bytes]) -> Path:
    target.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in files.items():
            archive.writestr(name, data)
    return target


def browser_files(firefox: bool) -> dict[str, bytes]:
    files = {p.relative_to(BROWSER).as_posix(): p.read_bytes() for p in sorted(BROWSER.rglob("*")) if p.is_file()}
    if not firefox:  # Chrome et Edge affichent un avertissement pour cette clé réservée à Firefox
        manifest = json.loads(files["manifest.json"])
        del manifest["browser_specific_settings"]
        files["manifest.json"] = json.dumps(manifest, ensure_ascii=False, indent=2).encode()
    return files


def build(dist: Path = ROOT / "dist") -> list[Path]:
    version = json.loads((BROWSER / "manifest.json").read_text(encoding="utf-8"))["version"]
    built = [
        write_zip(dist / f"hellowork-extension-chrome-edge-{version}.zip", browser_files(firefox=False)),
        write_zip(dist / f"hellowork-extension-firefox-{version}.zip", browser_files(firefox=True)),
    ]
    manifest = (CLAUDE / "manifest.json").read_text(encoding="utf-8")
    version = json.loads(manifest)["version"]
    cargo = re.search(r'^version = "(.+)"', (ROOT / "rust" / "Cargo.toml").read_text(encoding="utf-8"), re.M)
    if cargo is None or cargo[1] != version:
        raise SystemExit("Versions différentes dans rust/Cargo.toml et integrations/claude-desktop/manifest.json.")
    if not EXE.exists():
        print(f"Paquet Claude Desktop non fabriqué, programme absent : {EXE}", file=sys.stderr)
        return built
    files = {
        "manifest.json": manifest.encode(),
        "icon.png": (ROOT / "integrations" / "make" / "icon-512.png").read_bytes(),
        "server/hellowork-mcp.exe": EXE.read_bytes(),
    }
    return [*built, write_zip(dist / f"hellowork-mcp-{version}-windows.mcpb", files)]


if __name__ == "__main__":
    for path in build():
        print(f"{path.relative_to(ROOT)} ({path.stat().st_size} octets)")
