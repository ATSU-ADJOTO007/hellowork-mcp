import { LOGIN_URL, STATUSES, assistantUrl, buildPrompt, readOffer, searchUrl, toCsv } from "./offre.js";

const $ = (id) => document.getElementById(id);
const say = (text) => { $("message").textContent = text; };
let current = null;
let state = { offers: {}, assistant: "claude" };

const open = (url) => chrome.tabs.create({ url });

async function store(change) {
  state = { ...state, ...change };
  try {
    await chrome.storage.local.set(change);
  } catch {
    say("L'enregistrement a échoué. Réessayez.");
    return false;
  }
  render();
  return true;
}

function render() {
  const offers = Object.values(state.offers).sort((a, b) => b.savedAt.localeCompare(a.savedAt));
  $("count").textContent = offers.length ? `(${offers.length})` : "";
  $("empty").hidden = offers.length > 0;
  $("export").hidden = offers.length === 0;
  $("save").textContent = current && state.offers[current.id] ? "Offre enregistrée" : "Enregistrer cette offre";
  $("save").disabled = Boolean(current && state.offers[current.id]);
  $("saved").replaceChildren(...offers.map(row));
}

function row(offer) {
  const li = document.createElement("li");
  const link = Object.assign(document.createElement("a"), { href: offer.url, textContent: offer.title, target: "_blank" });
  const status = document.createElement("select");
  status.setAttribute("aria-label", `Suivi de l'offre ${offer.title}`);
  status.append(...STATUSES.map((s) => new Option(s, s, false, s === offer.status)));
  status.onchange = () => store({ offers: { ...state.offers, [offer.id]: { ...offer, status: status.value } } });
  const remove = Object.assign(document.createElement("button"), { type: "button", className: "link", textContent: "Retirer" });
  remove.setAttribute("aria-label", `Retirer l'offre ${offer.title}`);
  remove.onclick = () => {
    const { [offer.id]: _, ...rest } = state.offers;
    store({ offers: rest });
  };
  const line = document.createElement("div");
  line.append(status, remove);
  li.append(link, document.createElement("br"), offer.company, line);
  return li;
}

async function ask(task) {
  // Copie de secours : utile si l'assistant s'ouvre sans reprendre le texte (page de connexion, par exemple).
  await navigator.clipboard.writeText(buildPrompt(current, task)).catch(() => {});
  open(assistantUrl(state.assistant, current, task));
}

$("login").onclick = () => open(LOGIN_URL);
$("analyse").onclick = () => ask("analyse");
$("letter").onclick = () => ask("lettre");
$("assistant").onchange = (e) => store({ assistant: e.target.value });
$("search").onsubmit = (e) => {
  e.preventDefault();
  const form = new FormData(e.target);
  open(searchUrl(form.get("k"), form.get("l")));
};
$("save").onclick = async () => {
  const { description: _, ...offer } = current;
  const saved = { ...offer, status: STATUSES[0], savedAt: new Date().toISOString().slice(0, 10) };
  if (await store({ offers: { ...state.offers, [offer.id]: saved } })) say("Offre enregistrée sur cet ordinateur.");
};
$("export").onclick = () => {
  const url = URL.createObjectURL(new Blob([toCsv(Object.values(state.offers))], { type: "text/csv" }));
  Object.assign(document.createElement("a"), { href: url, download: "mes-offres-hellowork.csv" }).click();
};

state = { ...state, ...(await chrome.storage.local.get(["offers", "assistant"])) };
$("assistant").value = state.assistant;
try {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const [result] = await chrome.scripting.executeScript({ target: { tabId: tab.id }, func: readOffer });
  current = result?.result ?? null;
} catch { /* page protégée du navigateur (nouvel onglet, réglages) : on propose la recherche */ }
if (current) {
  $("offer-title").textContent = current.title;
  $("offer-facts").textContent = [current.company, current.location, current.contract, current.salary].filter(Boolean).join(" · ");
  $("offer").hidden = false;
  $("search").hidden = true;
}
render();
