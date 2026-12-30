# Changelog

Format inspiré de [Keep a Changelog](https://keepachangelog.com/fr/1.1.0/), versions selon [SemVer](https://semver.org/lang/fr/).

## [Non publié]

### Ajouté

- L'extension de navigateur est disponible dans la [boutique Microsoft Edge](https://microsoftedge.microsoft.com/addons/detail/hebpjkjbbnmcgmkginhbepaajheknfjo).

### Modifié

- Extension de navigateur 1.0.1 : le français est déclaré comme langue de l'extension et le nom court, trop long pour Edge, est retiré. Son fonctionnement ne change pas.

## [2.1.0] - 2026-12-29

### Ajouté

- Extension Claude Desktop pour Windows (`.mcpb`) : installation par double-clic, sans terminal ni clé API.
- Extension de navigateur pour Chrome, Edge et Firefox : analyse d'une offre avec Claude ou ChatGPT, aide à la candidature, suivi local et export pour Excel.
- `hellowork-mcp --setup-claude` et les scripts d'installation configurent aussi Codex s'il est installé.
- `scripts/build_extensions.py` fabrique les trois paquets dans `dist/`.

### Modifié

- Quand Hellowork refuse les lectures automatiques (403 ou 429), le message explique quoi faire au lieu d'afficher seulement le code.

## [1.1.0] - 2026-11-23

### Ajouté

- Mode Streamable HTTP (`--transport http`, `--host`, `--port`, `--path`, `--allowed-host`) pour ajouter le serveur par URL HTTPS, par exemple comme connecteur personnalisé Claude.
- En mode HTTP, outils navigateur désactivés (connexion, session, envoi réel, ouverture de lien) sauf `--enable-browser`, et `export_data` renvoie le contenu du fichier.
- Route `GET /healthz`, `Dockerfile` et blueprint `render.yaml`.
- Guide `docs/REMOTE.md` (tunnel cloudflared, Render, Docker).
- Annotations MCP sur les 19 outils (titre, lecture seule, destructif, idempotent, monde ouvert).
- Politique de confidentialité `PRIVACY.md`.
- Installation en une commande : `install.ps1` (Windows) et `install.sh` (macOS, Linux) installent uv, le serveur, Chromium et configurent Claude Desktop.
- Commande `hellowork-mcp --setup-claude` : fusion dans `claude_desktop_config.json` avec sauvegarde, prise en charge de la version Microsoft Store, ajout à Claude Code si présent.

### Modifié

- Nouvelle icône : monogramme « hw » noir et blanc au format carré, source vectorielle `icon.svg` déclarée en plus du PNG.

## [1.0.0] - 2026-11-23

Première version publique.

### Ajouté

- Serveur MCP `hellowork` (SDK Python `mcp`, transport stdio) avec 19 outils.
- Recherche d'offres par mots-clés, lieu, contrat et télétravail, avec pagination (30 offres par page, 10 pages maximum) et suppression des doublons.
- Extraction des offres à partir du JSON-LD `JobPosting` de Hellowork, avec repli sur le HTML et erreur explicite `StructureChangedError` si la page change.
- Score sur 100 (intitulé 25, mots-clés 25, contrat 15, lieu 15, salaire 10, télétravail 10) avec justification et décision.
- Configuration persistante validée : postes, mots-clés obligatoires et interdits, contrats, lieux, salaire minimum, télétravail, seuils, limite quotidienne, mode simulation.
- Candidature avec contrôles (doublon, limite quotidienne, score minimum, mots-clés interdits, offre externe), mode simulation par défaut et jeton de confirmation à usage unique.
- Connexion manuelle dans Chromium (Playwright), session persistante et vérification d'expiration.
- Registre des redirections externes avec classement (site d'annonce, site carrière, ATS, autre) et ouverture unique dans le navigateur par défaut.
- Historique des événements, écritures JSON atomiques et mise de côté des fichiers corrompus.
- Exports CSV compatibles Excel (`;`, UTF-8 avec BOM) et Markdown.
- Commandes `hellowork-mcp --check` et `hellowork-mcp --install-browser`.
- Scripts `check_dashes.py` et `check_sensitive_files.py`, workflow GitHub Actions sur Windows, macOS et Linux.
- Documentation d'installation par système et configuration de Claude Desktop, Claude Code, Codex, Cursor, VS Code, Cline et Windsurf.

### Limites connues

- Le formulaire de candidature Hellowork comporte plusieurs étapes. Lorsqu'une étape demande un CV ou répond à un questionnaire du recruteur, le serveur s'arrête et renvoie `manual_action_required`.
- Aucun bundle MCPB : Playwright et Chromium dépendent du système (voir docs/MCP_CLIENTS.md).
