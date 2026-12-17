# Migration de Hellowork MCP vers Rust - audit et rapport

Ce document décrit l'état du dépôt avant la migration, l'architecture Rust retenue, la correspondance fonction par fonction et les résultats réels des tests. La version Python reste dans le dépôt tant que la version Rust n'a pas été validée par l'utilisateur.

## 1. État des lieux du dépôt (version Python 1.1)

| Élément | Contenu |
|---|---|
| `src/hellowork_mcp/server.py` | Serveur MCP (SDK `mcp`), 19 outils annotés, instructions en français |
| `__main__.py` | Lancement STDIO ou HTTP (`--transport http`, chemin secret `HELLOWORK_MCP_PATH`), `--doctor`, `--install-browser` |
| `search.py`, `parsing.py` | Requêtes httpx sur `hellowork.com`, lecture HTML (BeautifulSoup) et JSON-LD |
| `filters.py`, `scoring.py` | Contrôle des mots-clés, score sur 100 avec pondérations fixes |
| `applications.py` | Protections avant candidature, jetons de confirmation en mémoire (15 min) |
| `browser.py` | Playwright, profil persistant, connexion manuelle, envoi du formulaire Hellowork |
| `redirects.py` | Classement des liens externes, ouverture dans le navigateur |
| `history.py`, `storage.py` | Historique JSON (`history.json`) avec écriture atomique |
| `exports.py` | CSV (Excel) et Markdown |
| `config.py`, `paths.py` | Configuration validée (`config.json`), dossier de données par système |
| `tests/` | 95 tests pytest, pages HTML fictives dans `tests/fixtures` |
| `Dockerfile`, `render.yaml` | Image Python pour Render, sans navigateur |
| `install.ps1`, `install.sh` | Installation en une commande avec uv |

## 2. Problèmes techniques relevés

1. Mode HTTP protégé seulement par un chemin secret dans l'URL : insuffisant (le chemin circule dans les journaux, l'historique et les captures).
2. Un seul utilisateur : historique, configuration et exports partagés par tous les appelants du serveur HTTP.
3. Jetons de confirmation en mémoire : perdus à chaque redémarrage, impossibles à partager entre processus.
4. Pondérations du score fixes, aucun état de candidature (brouillon, envoyée, échec), aucune clé d'idempotence.
5. Filtres Hellowork disponibles mais non exposés : date de publication, salaire minimum, rayon, offres avec salaire.
6. Playwright impose Python et le téléchargement de Chromium (environ 150 Mo) sur chaque poste.
7. Stockage JSON : relecture complète du fichier à chaque écriture, pas de requête par utilisateur.

## 3. Risques de migration et parades

| Risque | Parade |
|---|---|
| Casser les clients MCP existants | Les 19 outils gardent leur nom et leurs paramètres ; les ajouts sont facultatifs (alias `limit`, `sort_by`) |
| Perdre l'historique Python | Import automatique et idempotent de `config.json`, `history.json`, `redirects.json` au premier lancement, et `database migrate --import-python` |
| Lecture HTML différente de la version Python | Les tests Rust rejouent les mêmes pages fictives et les mêmes assertions que les tests Python |
| Envoi réel par erreur | Mode simulation actif par défaut, jeton de confirmation lié à l'offre et au message, usage unique, `user_confirmed` obligatoire |
| Navigateur absent | Les fonctions sans navigateur (recherche, analyse, historique, exports) fonctionnent sans Chrome ; `doctor` signale le manque |

## 4. Architecture Rust retenue

Un seul crate (`rust/`), découpé en modules. Un workspace de 19 crates n'apporterait rien ici : un seul binaire, une seule équipe, et chaque module a déjà une responsabilité unique.

| Module | Rôle |
|---|---|
| `main.rs` | CLI (clap) : `start`, `auth`, `session`, `users`, `config`, `doctor`, `search`, `database`, `sync` |
| `server.rs` | 22 outils MCP (rmcp 3.15), identité de l'appelant, instructions |
| `http.rs` | Streamable HTTP (axum) : `/mcp`, `/api/sync`, `/healthz`, jeton Bearer, limitation de débit, hôtes autorisés |
| `db.rs` | SQLite : utilisateurs, jetons (empreintes), configuration, offres, événements, candidatures, confirmations, redirections, journal d'audit, synchronisation |
| `search.rs`, `parsing.rs` | Client HTTP (reqwest, rustls, délai entre requêtes), lecture des pages |
| `scoring.rs`, `apply.rs` | Score explicable à pondérations réglables, protections, réponses aux recruteurs, webhooks HMAC |
| `browser.rs` | Chrome ou Edge déjà installé, piloté en CDP (chromiumoxide) : aucune dépendance Node ou Python |
| `redirects.rs`, `exports.rs`, `config.rs`, `models.rs`, `text.rs` | Classement des liens, CSV et Markdown, configuration validée, modèles, normalisation du texte |

Composant non Rust : aucun. Le navigateur est celui de l'utilisateur (Chrome ou Edge), piloté par le protocole DevTools.

### Modes

| Mode | Commande | Transport | Utilisateur |
|---|---|---|---|
| Local | `start --mode local` (par défaut) | STDIO | `local` |
| HTTP | `start --mode http` | Streamable HTTP | celui du jeton Bearer |
| Hybride | `start --mode hybrid` | STDIO et HTTP, même base | `local` en STDIO, celui du jeton en HTTP |

La synchronisation n'est jamais automatique : `sync push` et `sync pull` exigent de choisir `--history` et/ou `--config`.

## 5. Matrice de migration

| Fonctionnalité existante | Fichier actuel | État | Équivalent Rust | Test de validation |
|---|---|---|---|---|
| `hellowork_status` | server.py | Améliorée (mode, transport, utilisateur, pondérations) | server.rs | `local_mode_stdio`, `http_mode_auth_and_isolation` |
| `get_config`, `update_config` | config.py | Améliorée (pondérations, profil candidat, webhook) | config.rs, db.rs | `config::tests::*`, `local_mode_stdio` |
| `hellowork_login` | browser.py | Remplacée (Playwright vers CDP) | browser.rs | Lancement réel vérifié (`auth status`), connexion manuelle non automatisable en test |
| `check_session` | browser.py | Corrigée (état structuré `AUTH_REQUIRED`, `SESSION_ABSENT`, `SESSION_EXPIRED_OR_INVALID`, `CONNECTION_ERROR`) | browser.rs | Vérifié en réel : `AUTH_REQUIRED` sur profil vide |
| `clear_session` | browser.py | Conservée | server.rs | Manuel |
| `search_offers` | search.py | Améliorée (`target_role`, `city`, `published_within`, `salary_min`, `radius_km`, `only_with_salary`, `company`, `page`, `limit`, `sort_by`) | search.rs | `search::tests::urls`, recherche réelle (16 offres Lyon) |
| `get_offer` | parsing.py | Conservée | parsing.rs | `parsing::tests::offer_page`, offre réelle lue |
| `analyze_offers` | scoring.py | Améliorée (pondérations réglables) | scoring.rs | `scoring::tests::*`, analyse réelle (score 100, décision `relevant`) |
| `mark_offer` | history.py | Conservée | db.rs | `local_mode_stdio` |
| `prepare_application` | applications.py | Améliorée (état `PENDING_CONFIRMATION`, clé d'idempotence, jeton en base) | apply.rs, db.rs | `db::tests::confirmations_single_use`, préparation réelle en simulation |
| `submit_application` | applications.py, browser.py | Améliorée (états `READY`, `SUBMITTED`, `FAILED`, `REJECTED`) | server.rs, browser.rs | Refus sans accord et avec faux jeton testés ; envoi réel volontairement non testé |
| `record_external_redirect` | redirects.py | Améliorée (URL finale, domaine, statut de vérification) | redirects.rs | `redirects::tests::*`, offre réelle sans lien externe |
| `open_external_redirect` | redirects.py | Conservée (sans shell) | server.rs | Manuel |
| `list_redirects`, `classify_external_url` | redirects.py | Améliorée (résolution facultative) | redirects.rs | `local_mode_stdio` |
| `get_history`, `list_tracked_offers` | history.py | Conservée, isolée par utilisateur | db.rs | `db::tests::history_and_isolation`, test HTTP Alice et Bob |
| `export_data` | exports.py | Améliorée (candidatures, un dossier par utilisateur en HTTP) | exports.rs | `exports::tests::csv_and_md`, tests des trois modes |
| Mode HTTP | __main__.py | Remplacée (jeton Bearer par utilisateur au lieu du chemin secret) | http.rs | `http_mode_auth_and_isolation` |
| `--enable-browser` en HTTP | __main__.py | Retirée volontairement (session Hellowork partagée entre utilisateurs) : utiliser le mode Hybride sur son PC | - | Outils navigateur refusés en HTTP, testé |
| `--doctor` | __main__.py | Améliorée | main.rs `doctor` | Exécuté : 8 contrôles OK |
| Stockage JSON | storage.py | Remplacée (SQLite, WAL, migrations par `user_version`) | db.rs | `db::tests::*`, `database backup` testé |
| Import des données Python | - | Nouvelle | db.rs `import_python` | `db::tests::python_import` |
| `recruiter_answer` | - | Nouvelle | apply.rs | `apply::tests::answers_never_invent` |
| `list_applications`, `withdraw_application` | - | Nouvelles | server.rs | `local_mode_stdio` |
| Webhooks signés | - | Nouvelle (HMAC SHA-256, horodatage, anti-rejeu 5 min, 3 tentatives) | apply.rs | `apply::tests::hmac_and_replay` |
| Synchronisation Hybride | - | Nouvelle (facultative, idempotente) | db.rs, http.rs | `hybrid_mode_and_optional_sync` |
| Utilisateurs et révocation | - | Nouvelle | db.rs, main.rs `users` | `http_mode_auth_and_isolation` |
| Installation uv | install.ps1 | Conservée pour Python, `scripts/build.ps1` pour Rust | - | Build réel |

## 6. En attente (non codé, rien de fictif)

| Sujet | Raison | Solution proposée |
|---|---|---|
| PostgreSQL | SQLite sur disque persistant Render suffit pour un usage personnel ou quelques utilisateurs | Ajouter un second moteur dans `db.rs` quand plusieurs instances seront nécessaires |
| Navigateur distant isolé (connexion Hellowork en mode HTTP) | Demande un service navigateur par utilisateur (coût, sécurité des cookies) ; l'import de cookies n'est ni fiable ni prévu par Hellowork | En HTTP : recherche, analyse, suivi et préparation ; l'envoi se termine en mode Local. Les outils navigateur répondent `AUTH_UNAVAILABLE` avec l'action `USE_LOCAL_MODE` |
| OAuth pour les connecteurs web (claude.ai, ChatGPT) | Ces interfaces n'acceptent pas d'en-tête `Authorization` fixe | Utiliser Claude Code, Claude Desktop (STDIO) ou Cursor ; un serveur d'autorisation OAuth sera nécessaire pour les connecteurs web |
| Make Custom App | Définition prête (integrations/make/hellowork-app.json, 11 modules, requêtes rejouées contre un serveur local). Création dans Make impossible le 17/12/2026 : Make a suspendu l'édition des custom apps. Test dans Make à faire une fois le serveur déployé sur Render | Créer l'app dans Make dès la réouverture ; les webhooks signés restent disponibles |
| Agent local | File de tâches distante non construite | Le mode Hybride couvre le besoin sans port entrant : le PC tire les données avec `sync pull` |
| Lusha, Hunter, Gmail, Composio | Services tiers à clés propres ; leur usage relève du client MCP, qui dispose déjà de ces connecteurs | Aucun code fictif ajouté ; Hellowork MCP reste indépendant |
| Pièces jointes (CV) | Le formulaire Hellowork utilise le CV du compte | L'étape CV supplémentaire est signalée `manual_action_required` |
| Chiffrement applicatif des sessions | La session Hellowork vit dans le profil Chrome, chiffré par Windows (DPAPI) ; elle n'est jamais copiée dans la base | Aucun cookie ni jeton n'est renvoyé par un outil MCP |

## 7. Limites liées à Hellowork et au navigateur

- Hellowork n'a pas d'API publique : la lecture repose sur le HTML et le JSON-LD des pages, qui peuvent changer. Les erreurs de structure sont signalées explicitement (`HwError::Structure`).
- Filtres Hellowork réels : mots-clés, lieu, contrat, télétravail, tri, date (24 h, 3 jours, 1 semaine, 1 mois), salaire annuel minimum, rayon, offres avec salaire. Il n'existe pas de filtre 14 jours (14j utilise « 1 mois »), ni de filtre pays, expérience, type d'emploi ou salaire maximum : ces paramètres ne sont pas inventés.
- La connexion se fait à la main dans une fenêtre visible. Aucun CAPTCHA ni contrôle de sécurité n'est contourné.
- Chrome refuse le débogage distant sur son profil par défaut : un profil dédié (`browser-profile-chrome`) est utilisé.
- `application_sent` n'est vrai que si Hellowork affiche un message de confirmation.

## 8. Rapport de phase - tests réellement exécutés (17 décembre 2026)

| Commande | Résultat |
|---|---|
| `cargo test` (tests unitaires) | 28 réussis, 0 échec |
| Revue de sécurité | 3 défauts corrigés : requêtes vers le réseau interne par `classify_external_url`, `record_external_redirect` et les webhooks (adresses privées, métadonnées cloud, redirections, ports hors 80 et 443 désormais refusés, tests `ssrf_targets_refused` et `resolve_blocks_internal`) ; option `--enable-browser` retirée du mode HTTP (elle aurait partagé une seule session Hellowork entre tous les utilisateurs) ; jetons de `HELLOWORK_USERS` révoqués quand ils sont retirés de la variable |
| `cargo test --test modes` | 3 réussis : Local STDIO, HTTP (401 sans jeton, 401 faux jeton, hôte refusé, isolation Alice et Bob, révocation), Hybride (STDIO et HTTP ensemble, push et pull, renvoi idempotent, 429) |
| `search "développeur python" --location Lyon --published-within 30j` | 16 offres annoncées, 3 lues |
| `analyze_offers` sur 2 offres réelles | Salaire, contrat et date lus ; score 100 et décision `relevant` |
| `prepare_application` réel | Protections évaluées, jeton émis, simulation active, aucun envoi |
| `search_offers` avec `company` | Corrigé pendant les tests : le filtre lit désormais jusqu'à 150 offres avant de filtrer |
| `session status` | Corrigé pendant les tests : chemin de données rendu absolu (Chrome refusait un profil relatif, code 21) ; résultat `AUTH_REQUIRED` |
| `doctor` | 8 contrôles OK |

Non testé volontairement : envoi réel d'une candidature (interdit pendant les tests) et connexion manuelle à un compte Hellowork.

Limite connue : `user_confirmed` est fourni par l'assistant, comme dans la version Python. Le texte d'une offre pourrait tenter de pousser l'assistant à valider seul. Parades en place : simulation par défaut, envoi réel seulement en mode Local avec le navigateur de l'utilisateur, jeton à usage unique lié au message. Amélioration prévue : confirmation demandée directement à l'utilisateur par le client MCP (elicitation), quand les clients la prendront en charge.

Prochaines étapes : validation par l'utilisateur, déploiement Render, puis retrait progressif du code Python après accord.
