// Envoie l'app Make privée "hellowork-mcp" décrite dans ../hellowork-app.json, via @makehq/sdk (make.sdk).
// Outil de gestion local : il tourne dans votre terminal, Make n'exécute pas ce fichier.
//
//   node upload.mjs           plan : construit et valide toutes les sections, aucun appel à Make
//   node upload.mjs --check   lecture seule : vérifie le jeton (make.sdk.apps.list)
//   node upload.mjs --live    crée ou met à jour l'app privée, puis relit chaque section
//
// Identifiants : MAKE_API_KEY (portées sdk-apps:read et sdk-apps:write) et MAKE_ZONE (ex. eu2.make.com),
// lus dans l'environnement ou dans tool/.env (exclu de Git). Jamais en argument, jamais affichés.
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const SOURCE = JSON.parse(readFileSync(join(HERE, '..', 'hellowork-app.json'), 'utf8'));
const ICON = join(HERE, '..', 'icon-512.png');
const mode = process.argv.includes('--live') ? 'live' : process.argv.includes('--check') ? 'check' : 'plan';

const json = (value) => JSON.stringify(value, null, 2);
export const same = (a, b) => JSON.stringify(JSON.parse(a)) === JSON.stringify(JSON.parse(b));

// Construit toutes les sections à envoyer et vérifie les références avant toute écriture.
export function buildPlan(src = SOURCE) {
  const { _comment, ...communication } = src.module_communication;
  const { type, label, parameters, ...connectionApi } = src.connection;
  const names = new Set();
  const modules = src.modules.map((m) => {
    if (names.has(m.name)) throw new Error(`module en double : ${m.name}`);
    names.add(m.name);
    if (![4, 9].includes(m.typeId)) throw new Error(`${m.name} : typeId ${m.typeId} non prévu (4 Action, 9 Search)`);
    if (!m.tool) throw new Error(`${m.name} : outil MCP manquant`);
    if (m.typeId === 9 && !m.response?.iterate) throw new Error(`${m.name} : un module Search doit itérer`);
    const api = structuredClone(communication);
    api.headers['Mcp-Name'] = m.tool;
    api.body.params.name = m.tool;
    if (m.response) api.response = m.response;
    return {
      name: m.name, label: m.label, description: m.description, typeId: m.typeId,
      sections: {
        api: json(api),
        parameters: json([]),
        expect: json(m.mappable_parameters ?? []),
        interface: json(m.interface ?? []),
        samples: json({}),
      },
    };
  });
  for (const g of src.groups) for (const n of g.modules) if (!names.has(n)) throw new Error(`groupe "${g.label}" : module inconnu ${n}`);
  if (!src.base.baseUrl.includes('{{connection.')) throw new Error('base : baseUrl doit venir de la connexion');
  return {
    app: { name: src.app.name, label: src.app.label, description: src.app.description, theme: src.app.theme, language: 'en', audience: 'global', private: true },
    base: json(src.base),
    groups: json(src.groups),
    connection: { type, label, sections: { api: json(connectionApi), parameters: json(parameters) } },
    modules,
  };
}

// Affiche le code HTTP et le code Make, jamais le corps de la réponse (il peut contenir du source ou des données).
function describe(error) {
  const status = error?.statusCode;
  const code = typeof error?.apiError?.code === 'string' ? error.apiError.code : '';
  const meaning = { 401: 'jeton refusé', 403: 'portée ou droit manquant (sdk-apps:write ?)', 404: 'introuvable', 409: 'conflit', 423: 'édition des custom apps verrouillée par Make', 429: 'limite de débit' }[status] ?? (status >= 500 ? 'erreur Make, résultat incertain : vérifier dans Make avant de relancer' : 'réponse inattendue');
  return status ? `HTTP ${status} ${code} : ${meaning}` : `échec sans réponse (${error?.name ?? 'erreur'}) : résultat incertain, vérifier dans Make avant de relancer`;
}

async function connect() {
  const envFile = join(HERE, '.env');
  if (existsSync(envFile)) process.loadEnvFile(envFile);
  const { MAKE_API_KEY: key, MAKE_ZONE: zone } = process.env;
  if (!key || !zone) throw new Error('MAKE_API_KEY et MAKE_ZONE requis (environnement ou tool/.env)');
  if (!/^[a-z0-9-]+\.make\.(com|celonis\.com)$/.test(zone)) throw new Error('MAKE_ZONE doit être un nom d\'hôte Make nu, ex. eu2.make.com');
  const { Make } = await import('@makehq/sdk');
  // Aucune nouvelle tentative automatique : une écriture au résultat incertain n'est jamais rejouée en silence.
  return { sdk: new Make(key, zone, { retry: { maxRetries: 0 } }).sdk, zone };
}

export async function live(sdk, plan) {
  const steps = [];
  const step = async (name, fn) => {
    try { const r = await fn(); steps.push([name, 'ok']); return r; } catch (e) { steps.push([name, e.check ?? describe(e)]); throw e; }
  };
  const check = (msg) => Object.assign(new Error(msg), { check: msg });
  const readback = async (name, write, read, expected) => {
    await step(`${name} écriture`, write);
    await step(`${name} relecture`, async () => { if (!same(expected, await read())) throw check('relu différent de l\'envoyé'); });
  };
  const { app } = plan;
  try {
    // Réconciliation : on réutilise l'app si elle existe déjà, pour ne jamais créer de doublon.
    const existing = (await step('apps.list', () => sdk.apps.list({ cols: ['name', 'version'] }))).find((a) => a.name === app.name);
    const version = existing?.version ?? (await step('app.create (privée)', () => sdk.apps.create(app))).version;
    await step('app privée confirmée', async () => {
      const full = await sdk.apps.get(app.name, version, { cols: ['name', 'version', 'public'] });
      if (full.public !== false) throw check('l\'app n\'est pas confirmée privée : arrêt avant toute section');
    });
    await readback('base', () => sdk.apps.setSection(app.name, version, 'base', plan.base), () => sdk.apps.getSection(app.name, version, 'base'), plan.base);
    await step('logo', () => sdk.apps.setIcon(app.name, version, readFileSync(ICON)));

    const connections = await step('connections.list', () => sdk.connections.list(app.name));
    const conn = connections.find((c) => c.label === plan.connection.label) ?? (await step('connexion create', () => sdk.connections.create(app.name, { type: plan.connection.type, label: plan.connection.label })));
    for (const [section, source] of Object.entries(plan.connection.sections)) {
      await readback(`connexion ${section}`, () => sdk.connections.setSection(conn.name, section, source), () => sdk.connections.getSection(conn.name, section), source);
    }

    const present = new Set((await step('modules.list', () => sdk.modules.list(app.name, version))).map((m) => m.name));
    for (const m of plan.modules) {
      if (!present.has(m.name)) {
        await step(`${m.name} create`, () => sdk.modules.create(app.name, version, { name: m.name, typeId: m.typeId, label: m.label, description: m.description, moduleInitMode: 'blank' }));
      }
      await step(`${m.name} connexion liée`, () => sdk.modules.update(app.name, version, m.name, { label: m.label, description: m.description, connection: conn.name }));
      for (const [section, source] of Object.entries(m.sections)) {
        await readback(`${m.name} ${section}`, () => sdk.modules.setSection(app.name, version, m.name, section, source), () => sdk.modules.getSection(app.name, version, m.name, section), source);
      }
      await step(`${m.name} vérifié`, async () => {
        const full = await sdk.modules.get(app.name, version, m.name);
        if (full.typeId !== m.typeId || full.connection !== conn.name) throw check('type ou connexion relus différents');
      });
    }
    await readback('groupes', () => sdk.apps.setSection(app.name, version, 'groups', plan.groups), () => sdk.apps.getSection(app.name, version, 'groups'), plan.groups);
    return { ok: true, steps, version, connection: conn.name };
  } catch {
    return { ok: false, steps };
  }
}

async function main() {
  const plan = buildPlan();
  if (mode === 'plan') {
    console.log(`Plan (aucun appel à Make) : app ${plan.app.name}, privée, audience ${plan.app.audience}`);
    console.log(`  connexion ${plan.connection.type} "${plan.connection.label}", ${plan.modules.length} modules, ${JSON.parse(plan.groups).length} groupes, logo ${readFileSync(ICON).length} octets`);
    for (const m of plan.modules) console.log(`  ${m.typeId === 9 ? 'Search' : 'Action'}  ${m.name.padEnd(24)} -> ${JSON.parse(m.sections.api).body.params.name}`);
    return;
  }
  const { sdk, zone } = await connect();
  if (mode === 'check') {
    const apps = await sdk.apps.list({ cols: ['name', 'version'] });
    console.log(`Accès lecture OK sur ${zone} : ${apps.length} app(s) : ${apps.map((a) => `${a.name} v${a.version}`).join(', ') || 'aucune'}`);
    console.log('Note : ceci prouve la lecture, pas l\'écriture (sdk-apps:write).');
    return;
  }
  const report = await live(sdk, plan);
  for (const [name, status] of report.steps) console.log(`  ${name.padEnd(36)} ${status}`);
  console.log(report.ok
    ? `Envoi terminé sur ${zone} : ${plan.app.name} v${report.version}, privée, connexion ${report.connection}. Relecture identique pour chaque section. Rien n'a été publié.`
    : 'ÉCHEC : les étapes non listées n\'ont pas été tentées ; les écritures déjà faites restent en place. Relancer --live reprend sans doublon.');
  process.exitCode = report.ok ? 0 : 1;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  main().catch((e) => { console.error(e.statusCode ? describe(e) : e.message); process.exitCode = 1; });
}
