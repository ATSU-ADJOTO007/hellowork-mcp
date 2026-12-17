# Hellowork MCP 2.0 (Rust) - guide d'utilisation sous Windows

Version Rust de Hellowork MCP : un seul programme, sans Python, sans Node, sans Docker. Trois modes indépendants : Local, HTTP et Hybride. L'audit et l'état de la migration sont dans [MIGRATION.md](MIGRATION.md).

## 1. Installer et compiler

1. Vérifier Rust (sinon l'installer depuis https://rustup.rs) :

```powershell
cargo --version
```

2. Avoir Google Chrome ou Microsoft Edge (Edge est déjà présent sous Windows 11). Le navigateur ne sert qu'à la connexion et à l'envoi des candidatures.

3. Compiler depuis le dossier du dépôt (première compilation : quelques minutes) :

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

Le programme est copié en `%USERPROFILE%\.cargo\bin\hellowork-mcp-rs.exe`. Le nom `-rs` évite de remplacer la version Python installée par uv.

4. Vérifier l'installation :

```powershell
hellowork-mcp-rs doctor
```

5. Lancer les tests (aucune requête vers Hellowork, aucune candidature) :

```powershell
powershell -ExecutionPolicy Bypass -File scripts\test.ps1
```

## 2. Mode Local (STDIO)

Le client MCP lance lui-même le programme. Données dans `%LOCALAPPDATA%\hellowork-mcp` : base `hellowork.db`, profil navigateur `browser-profile-chrome`, dossier `exports`. Au premier lancement, l'historique de la version Python présent dans ce dossier est importé automatiquement.

Claude Desktop (`%APPDATA%\Claude\claude_desktop_config.json`) ou Cursor (`.cursor\mcp.json`) :

```json
{
  "mcpServers": {
    "hellowork": {
      "command": "C:\\Users\\VOTRE_NOM\\.cargo\\bin\\hellowork-mcp-rs.exe",
      "args": ["start", "--mode", "local"]
    }
  }
}
```

Claude Code :

```powershell
claude mcp add hellowork -- hellowork-mcp-rs start --mode local
```

### Connexion à Hellowork

La connexion se fait à la main dans une fenêtre du navigateur. Le programme ne voit ni ne stocke le mot de passe.

```powershell
hellowork-mcp-rs auth login
```

```powershell
hellowork-mcp-rs auth status
```

```powershell
hellowork-mcp-rs auth logout
```

`auth status` (ou l'outil `check_session`) renvoie un état structuré, par exemple :

```json
{"status": "AUTH_REQUIRED", "authenticated": false, "message": "Une connexion à votre compte Hellowork est nécessaire.", "action_required": "LOGIN", "session_state": "SESSION_ABSENT"}
```

## 3. Candidatures : ce qui est protégé

- Le mode simulation (`dry_run`) est actif par défaut : rien n'est envoyé.
- `prepare_application` vérifie doublon, limite quotidienne, score minimum, mots-clés interdits et offre externe, puis donne un jeton valable 15 minutes, lié à l'offre et au message exact, utilisable une seule fois.
- `submit_application` exige ce jeton et `user_confirmed: true`, à ne donner qu'après l'accord explicite de l'utilisateur.
- Une candidature n'est marquée `SUBMITTED` que si Hellowork affiche sa confirmation. États possibles : `DRAFT`, `READY`, `PENDING_CONFIRMATION`, `SUBMITTED`, `FAILED`, `REJECTED`, `WITHDRAWN`.
- Pour envoyer réellement : `update_config({"dry_run": false})`.

Questions de recruteurs : `recruiter_answer` ne renvoie que les faits du profil (`update_config({"profile": {...}})`). S'il manque une information, il répond `NEEDS_INFO` et indique le champ à demander à l'utilisateur.

## 4. Mode HTTP (serveur distant, Render)

Chaque utilisateur a son propre jeton d'accès et ses propres données. Le jeton n'est stocké que sous forme d'empreinte.

### Créer un jeton

```powershell
hellowork-mcp-rs users add moi
```

La commande affiche le jeton (`hw_...`, une seule fois : le garder dans un gestionnaire de mots de passe) et la ligne `moi=<empreinte>` à mettre dans `HELLOWORK_USERS`.

### Déployer sur Render (sans Docker)

1. Pousser le dépôt sur GitHub.
2. Sur Render : New, puis Blueprint, puis choisir le dépôt. Render lit `render.yaml` (Rust natif, `cargo build --release`).
3. Renseigner `HELLOWORK_USERS` avec la ligne `moi=<empreinte>` (plusieurs utilisateurs : séparer par des virgules). Pour révoquer un accès, retirer sa ligne puis redéployer.
4. Le disque persistant (offre payante de Render) conserve la base. Sur l'offre gratuite, retirer le bloc `disk` : les données sont alors perdues à chaque redémarrage.
5. Adresse du serveur : `https://NOM-DU-SERVICE.onrender.com/mcp`. Vérification : `https://NOM-DU-SERVICE.onrender.com/healthz`.

### Brancher un client

Claude Code :

```powershell
claude mcp add --transport http hellowork https://NOM-DU-SERVICE.onrender.com/mcp --header "Authorization: Bearer hw_VOTRE_JETON"
```

Cursor (`.cursor\mcp.json`) :

```json
{
  "mcpServers": {
    "hellowork": {
      "url": "https://NOM-DU-SERVICE.onrender.com/mcp",
      "headers": { "Authorization": "Bearer hw_VOTRE_JETON" }
    }
  }
}
```

Limite connue : les connecteurs web de claude.ai et de ChatGPT n'acceptent pas d'en-tête `Authorization` fixe (ils attendent OAuth, pas encore disponible ici). Utiliser Claude Desktop en mode Local, Claude Code ou Cursor.

### Ce que fait le mode HTTP

Recherche, analyse, score, suivi, historique, exports (contenu renvoyé dans la réponse), redirections, préparation des candidatures. Les outils qui ouvrent un navigateur (`hellowork_login`, `check_session`, `clear_session`, `open_external_redirect`) répondent `AUTH_UNAVAILABLE` avec `action_required: USE_LOCAL_MODE` ; `submit_application` reste en simulation. L'envoi réel se fait en mode Local.

### Tester le mode HTTP sur ce PC

```powershell
powershell -ExecutionPolicy Bypass -File scripts\start-http.ps1
```

## 5. Mode Hybride

Le même programme sert STDIO (pour le client MCP du PC) et HTTP (pour un autre appareil), avec la même base :

```powershell
hellowork-mcp-rs start --mode hybrid --port 8000
```

Synchronisation avec un serveur distant, jamais automatique. Il faut choisir les données (`--history`, `--config`) :

```powershell
hellowork-mcp-rs sync push --remote https://NOM-DU-SERVICE.onrender.com --token hw_VOTRE_JETON --history --config
```

```powershell
hellowork-mcp-rs sync pull --remote https://NOM-DU-SERVICE.onrender.com --token hw_VOTRE_JETON --history
```

Les envois répétés ne créent pas de doublons. Sans ces commandes, rien ne quitte le PC.

## 6. Webhooks et Make

Facultatif. Définir le secret (variable d'environnement, jamais dans la configuration) puis l'adresse :

```powershell
[Environment]::SetEnvironmentVariable('HELLOWORK_WEBHOOK_SECRET', 'UN_SECRET_LONG_ET_ALEATOIRE', 'User')
```

Puis, depuis le client MCP : `update_config({"webhook_url": "https://hook.eu1.make.com/..."})`.

Chaque événement (historique, simulation, envoi) est envoyé en POST JSON avec les en-têtes `X-Hellowork-Event-Id`, `X-Hellowork-Timestamp` et `X-Hellowork-Signature: sha256=<HMAC-SHA256 de "horodatage.corps">`. Le récepteur doit refuser une signature fausse ou un horodatage de plus de 5 minutes. Trois tentatives sont faites en cas d'échec.

### App Make (Custom App)

Facultative. Elle appelle le serveur en mode HTTP (Render) : il faut donc un serveur déployé et un jeton d'accès. La définition complète est dans [integrations/make/hellowork-app.json](../integrations/make/hellowork-app.json) : connexion, partie commune (`base`) et 11 modules (Search Jobs, Get Job Details, Score Jobs, Prepare Application, Submit Application, Get Application Status, Get Redirect Information, Get History, Export Results, Get Authentication Status, Answer Recruiter Question).

Pour la créer : dans Make, Custom Apps, créer une app, puis copier la section `base`, la connexion (type Basic, avec ses `parameters` et son `api`) et chaque module. La communication d'un module est celle de `module_communication`, où `TOOL` est remplacé par le champ `tool` du module ; un module de type Search ajoute son champ `response`. Dans un scénario, la connexion demande l'adresse du serveur (sans / final) et le jeton.

Chaque module fait un seul appel `POST /mcp`, sans session (protocole MCP 2026-07-28), et reçoit une réponse JSON. Le jeton est masqué dans les journaux Make. Submit Application exige `user_confirmed` et le jeton de Prepare Application ; en mode HTTP rien n'est envoyé à Hellowork (état READY), l'envoi réel se fait en mode Local.

Agent local, Lusha, Hunter, Gmail et Composio : non intégrés (voir MIGRATION.md, section 6). Hellowork MCP fonctionne sans eux.

## 7. Autres commandes

| Commande | Effet |
|---|---|
| `hellowork-mcp-rs config show` | Affiche la configuration |
| `hellowork-mcp-rs search "développeur python" --location Lyon --published-within 7j` | Recherche depuis le terminal |
| `hellowork-mcp-rs database migrate --import-python DOSSIER` | Met à jour la base et importe des données Python |
| `hellowork-mcp-rs database backup C:\Sauvegardes\hellowork.db` | Sauvegarde cohérente de la base |
| `hellowork-mcp-rs users list` | Utilisateurs HTTP et jetons actifs |
| `hellowork-mcp-rs users revoke NOM` | Révoque les jetons créés en ligne de commande |
| `hellowork-mcp-rs session revoke NOM` | Identique à `users revoke` |

Restauration : arrêter le client MCP, puis remplacer `%LOCALAPPDATA%\hellowork-mcp\hellowork.db` par la sauvegarde.

## 8. Dépannage

| Symptôme | Solution |
|---|---|
| `Navigateur introuvable` | Installer Chrome ou Edge, ou définir `HELLOWORK_BROWSER` avec le chemin du `.exe` |
| `le profil est déjà utilisé` | Une autre instance tourne : fermer le client MCP ou la fenêtre ouverte |
| `401` en HTTP | Jeton absent, faux ou révoqué |
| `429` en HTTP | Trop de requêtes : attendre une minute ou augmenter `HELLOWORK_RATE_LIMIT` |
| Requête HTTP refusée pour l'hôte | Ajouter le nom de domaine à `HELLOWORK_ALLOWED_HOSTS` (Render est ajouté automatiquement) |
| Journaux détaillés | `$env:HELLOWORK_LOG = 'debug'` avant de lancer la commande |
