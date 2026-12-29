// Test hors ligne : faux Make en mémoire, aucun appel réseau, aucun identifiant.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { buildPlan, live } from './upload.mjs';

const source = () => JSON.parse(readFileSync(new URL('../hellowork-app.json', import.meta.url), 'utf8'));

function fakeMake() {
  const apps = new Map(), conns = new Map(), mods = new Map(), calls = [];
  const log = (n) => calls.push(n);
  return {
    calls,
    sdk: {
      apps: {
        list: async () => [...apps.values()].map(({ name, version }) => ({ name, version })),
        create: async (b) => { log('app.create'); assert.equal(b.private, true); apps.set(b.name, { ...b, version: 1, public: false, sections: {} }); return { name: b.name, version: 1, public: false }; },
        get: async (n) => apps.get(n),
        setSection: async (n, v, s, body) => { apps.get(n).sections[s] = body; },
        getSection: async (n, v, s) => apps.get(n).sections[s],
        setIcon: async (n, v, bytes) => { assert.ok(bytes.length > 0); return true; },
      },
      connections: {
        list: async (app) => [...conns.values()].filter((c) => c.app === app),
        create: async (app, b) => { log('conn.create'); const c = { ...b, app, name: `${app}`, sections: {} }; conns.set(c.name, c); return c; },
        setSection: async (n, s, body) => { conns.get(n).sections[s] = body; },
        getSection: async (n, s) => conns.get(n).sections[s],
      },
      modules: {
        list: async () => [...mods.values()],
        create: async (a, v, b) => { log(`mod.create ${b.name}`); mods.set(b.name, { ...b, connection: null, sections: {} }); return b; },
        update: async (a, v, n, b) => Object.assign(mods.get(n), b),
        get: async (a, v, n) => mods.get(n),
        setSection: async (a, v, n, s, body) => { mods.get(n).sections[s] = body; },
        // Make peut reformater le JSON : la relecture compare le contenu, pas les espaces.
        getSection: async (a, v, n, s) => JSON.stringify(JSON.parse(mods.get(n).sections[s])),
      },
    },
  };
}

test('le plan construit une requête MCP par module et refuse les références cassées', () => {
  const plan = buildPlan(source());
  assert.equal(plan.modules.length, 11);
  const search = JSON.parse(plan.modules.find((m) => m.name === 'searchJobs').sections.api);
  assert.equal(search.headers['Mcp-Name'], 'search_offers');
  assert.equal(search.body.params.name, 'search_offers');
  assert.match(search.response.iterate, /offers/);
  assert.equal(plan.app.private, true);

  const broken = source();
  broken.groups[0].modules.push('inconnu');
  assert.throws(() => buildPlan(broken), /module inconnu/);
  const dup = source();
  dup.modules.push(dup.modules[0]);
  assert.throws(() => buildPlan(dup), /en double/);
});

test('envoi complet relu, puis second envoi sans doublon', async () => {
  const plan = buildPlan(source());
  const make = fakeMake();
  const first = await live(make.sdk, plan);
  assert.ok(first.ok, JSON.stringify(first.steps.filter(([, s]) => s !== 'ok')));
  assert.equal(make.calls.filter((c) => c.startsWith('mod.create')).length, 11);

  make.calls.length = 0;
  const second = await live(make.sdk, plan);
  assert.ok(second.ok);
  assert.deepEqual(make.calls, [], 'rien ne doit être recréé');
});

test('une app relue publique arrête l\'envoi avant toute section', async () => {
  const make = fakeMake();
  make.sdk.apps.get = async (n) => ({ name: n, version: 1, public: true });
  const r = await live(make.sdk, buildPlan(source()));
  assert.equal(r.ok, false);
  assert.ok(!r.steps.some(([n]) => n.startsWith('base')));
});
