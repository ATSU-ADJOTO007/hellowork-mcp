// Fonctions sans interface. readOffer est injectée dans la page : elle ne doit rien utiliser d'extérieur.

export const SITE = "https://www.hellowork.com/fr-fr";
export const LOGIN_URL = `${SITE}/candidat/connexion-inscription.html#connexion`;
export const STATUSES = ["À postuler", "Postulé", "Entretien", "Refusé"];
const ASSISTANTS = { claude: "https://claude.ai/new?q=", chatgpt: "https://chatgpt.com/?q=" };
const MAX_URL = 6000;

/** Lit l'offre affichée (mêmes règles que rust/src/parsing.rs). Renvoie null si la page n'est pas une offre. */
export function readOffer() {
  const id = location.pathname.match(/\/emplois\/(\d+)\.html/)?.[1];
  if (!id || !/(^|\.)hellowork\.com$/.test(location.hostname)) return null;
  const clean = (v) => String(v ?? "").replace(/\s+/g, " ").trim();
  const text = (css) => clean(document.querySelector(css)?.textContent);
  let job = {};
  for (const script of document.querySelectorAll('script[type="application/ld+json"]')) {
    try {
      const data = JSON.parse(script.textContent);
      const found = [data["@graph"] ?? data].flat().find((d) => d?.["@type"] === "JobPosting");
      if (found) { job = found; break; }
    } catch { /* bloc illisible : on essaie le suivant */ }
  }
  const title = clean(job.title) || text('[data-cy="jobTitle"]');
  if (!title) return null;
  const html = [job.description, job.qualifications].filter((v) => typeof v === "string").join("\n");
  const body = new DOMParser().parseFromString(html.replace(/<(br|\/p|\/li|\/h\d|\/div)\b[^>]*>/gi, "\n$&"), "text/html").body;
  const address = [job.jobLocation].flat()[0]?.address ?? {};
  const contracts = ["CDI", "CDD", "Intérim", "Stage", "Alternance", "Indépendant", "Freelance", "Franchise", "Fonctionnaire"];
  const words = `${document.title} ${title}`.toLowerCase().split(/[^\p{L}]+/u);
  return {
    id,
    title,
    company: clean(job.hiringOrganization?.name),
    location: [clean(address.addressLocality), clean(address.postalCode)].filter(Boolean).join(" "),
    contract: contracts.find((c) => words.includes(c.toLowerCase())) ?? "",
    salary: text('[data-cy="salary-tag-button"]'),
    description: body.textContent.split("\n").map(clean).filter(Boolean).join("\n"),
    url: location.origin + location.pathname,
  };
}

export function searchUrl(keywords, place) {
  return `${SITE}/emploi/recherche.html?${new URLSearchParams({ k: keywords.trim(), l: place.trim() })}`;
}

const TASKS = {
  analyse:
    "Aide-moi à décider si cette offre me convient. Résume-la en mots simples, puis donne les points forts, les points à vérifier et les questions à poser au recruteur. Demande-moi d'abord mon profil si tu ne le connais pas.",
  lettre:
    "Aide-moi à écrire un message de candidature court et sincère pour cette offre. Demande-moi d'abord mon CV ou mon parcours. N'invente aucune information sur moi.",
};

export function buildPrompt(offer, task, description = offer.description) {
  const facts = [
    ["Poste", offer.title],
    ["Entreprise", offer.company],
    ["Lieu", offer.location],
    ["Contrat", offer.contract],
    ["Salaire", offer.salary],
    ["Lien", offer.url],
  ];
  return [
    TASKS[task],
    facts.filter(([, v]) => v).map(([k, v]) => `${k} : ${v}`).join("\n"),
    description && `Texte de l'offre :\n${description}`,
  ].filter(Boolean).join("\n\n");
}

/** Adresse qui ouvre l'assistant avec le texte déjà écrit. La description est raccourcie si l'adresse devient trop longue. */
export function assistantUrl(assistant, offer, task) {
  const chars = Array.from(offer.description);
  let size = chars.length;
  for (;;) {
    const short = size < chars.length ? `${chars.slice(0, size).join("")}...` : offer.description;
    const url = ASSISTANTS[assistant] + encodeURIComponent(buildPrompt(offer, task, short));
    if (url.length <= MAX_URL || size === 0) return url;
    size = Math.floor(size * 0.9);
  }
}

/** CSV pour Excel français : séparateur « ; », BOM, et cellules commençant par = + - @ neutralisées. */
export function toCsv(offers) {
  const cell = (v) => {
    const s = String(v ?? "");
    return `"${(/^[=+\-@\t\r]/.test(s) ? `'${s}` : s).replaceAll('"', '""')}"`;
  };
  const rows = offers.map((o) => [o.title, o.company, o.location, o.contract, o.salary, o.status, o.savedAt, o.url]);
  return "\uFEFF" + [["Poste", "Entreprise", "Lieu", "Contrat", "Salaire", "Suivi", "Enregistrée le", "Lien"], ...rows]
    .map((r) => r.map(cell).join(";")).join("\r\n");
}
