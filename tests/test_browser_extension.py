"""Extension de navigateur testée dans les vrais Chrome et Edge (profil temporaire), avec une page d'offre fictive (aucune requête réseau)."""

from __future__ import annotations

import json
import re
import shutil
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import pytest
from playwright.sync_api import Error, sync_playwright

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "integrations" / "navigateur"
OFFER = "https://www.hellowork.com/fr-fr/emplois/10000001.html"


@pytest.fixture(scope="module", params=["chrome", "msedge"])
def context(request, tmp_path_factory):
    # Le clic sur l'icône de la barre d'outils n'est pas simulable ici : on accorde l'accès à la page fictive.
    extension = tmp_path_factory.mktemp("ext") / "navigateur"
    shutil.copytree(SOURCE, extension)
    manifest = json.loads((extension / "manifest.json").read_text(encoding="utf-8"))
    manifest["host_permissions"] = ["https://www.hellowork.com/*"]
    (extension / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    with sync_playwright() as p:
        try:
            ctx = p.chromium.launch_persistent_context(
                str(tmp_path_factory.mktemp("profil")),
                channel=request.param,
                headless=True,
                ignore_default_args=["--disable-extensions"],
                args=["--enable-unsafe-extension-debugging"],
            )
        except Error as exc:
            pytest.skip(f"{request.param} absent : {exc.message.splitlines()[0]}")
        html = (ROOT / "tests" / "fixtures" / "offer.html").read_text(encoding="utf-8")
        ctx.route(re.compile("^https?://"), lambda r: r.fulfill(body=html, content_type="text/html; charset=utf-8"))
        # Chrome a retiré --load-extension : le protocole de débogage charge l'extension.
        session = ctx.browser.new_browser_cdp_session()
        ctx.extension_id = session.send("Extensions.loadUnpacked", {"path": str(extension)})["id"]
        yield ctx
        ctx.close()


def open_popup(ctx, url: str):
    """Ouvre la fenêtre de l'extension comme si l'onglet actif affichait url."""
    site = ctx.new_page()
    site.goto(url)
    popup = ctx.new_page()
    popup.add_init_script(
        "const q = chrome.tabs.query.bind(chrome.tabs);"
        f"chrome.tabs.query = async () => (await q({{}})).filter(t => t.url === {json.dumps(url)});"
    )
    errors: list[str] = []
    popup.on("pageerror", lambda e: errors.append(str(e)))
    popup.goto(f"chrome-extension://{ctx.extension_id}/popup.html")
    popup.wait_for_function("document.querySelector('#save').textContent && document.querySelector('#count')")
    return popup, errors


def clicked_url(ctx, popup, selector: str) -> str:
    with ctx.expect_page() as opened:
        popup.click(selector)
    opened.value.wait_for_url(re.compile("^https"))
    return opened.value.url


def test_offer_is_read_saved_and_exported(context, tmp_path):
    popup, errors = open_popup(context, OFFER)
    popup.wait_for_selector("#offer:visible")
    assert popup.text_content("#offer-title") == "Développeur Python Senior H/F"
    facts = popup.text_content("#offer-facts")
    assert "Exemple Data" in facts and "Lyon 69000" in facts and "CDI" in facts and "45 000" in facts
    assert not popup.is_visible("#search")

    url = clicked_url(context, popup, "#analyse")
    prompt = parse_qs(urlsplit(url).query)["q"][0]
    assert url.startswith("https://claude.ai/new?") and OFFER in prompt
    assert "Concevoir des API avec Python et Django.\nDéployer avec Docker" in prompt and "<" not in prompt
    popup.select_option("#assistant", "chatgpt")
    assert clicked_url(context, popup, "#letter").startswith("https://chatgpt.com/?q=")

    popup.click("#save")
    popup.wait_for_selector("#saved li")
    assert popup.is_disabled("#save")
    popup.select_option("#saved select", "Entretien")
    popup.reload()
    popup.wait_for_selector("#saved li")
    assert popup.input_value("#saved select") == "Entretien" and popup.input_value("#assistant") == "chatgpt"
    with popup.expect_download() as download:
        popup.click("#export")
    download.value.save_as(tmp_path / "offres.csv")
    csv = (tmp_path / "offres.csv").read_bytes().decode("utf-8")
    assert csv.startswith("\ufeff") and '"Entretien"' in csv and OFFER in csv
    popup.click("#saved button")
    popup.wait_for_selector("#empty:visible")
    assert errors == []


def test_search_and_login_open_hellowork(context):
    popup, errors = open_popup(context, "https://www.hellowork.com/fr-fr/")
    assert popup.is_visible("#search") and not popup.is_visible("#offer")
    popup.fill("[name=k]", "vendeur & caissier")
    popup.fill("[name=l]", "Lyon")
    url = clicked_url(context, popup, "#search button")
    assert parse_qs(urlsplit(url).query) == {"k": ["vendeur & caissier"], "l": ["Lyon"]}
    assert "/candidat/connexion-inscription.html" in clicked_url(context, popup, "#login")
    assert errors == []


def test_long_offer_and_csv_formula(context):
    popup, _ = open_popup(context, "https://www.hellowork.com/fr-fr/")
    result = popup.evaluate(
        """async () => {
          const m = await import('./offre.js');
          const o = {title: '=1+1', company: 'a"b', url: 'https://x', description: 'é😀 '.repeat(5000)};
          return {url: m.assistantUrl('claude', o, 'analyse'), csv: m.toCsv([o])};
        }"""
    )
    assert len(result["url"]) <= 6000
    assert parse_qs(urlsplit(result["url"]).query)["q"][0].endswith("...")
    assert "\"'=1+1\";\"a\"\"b\"" in result["csv"]


def test_packages_only_differ_by_firefox_key():
    from scripts.build_extensions import browser_files

    chrome, firefox = browser_files(firefox=False), browser_files(firefox=True)
    assert chrome.keys() == firefox.keys() and "popup.js" in chrome
    assert "browser_specific_settings" not in json.loads(chrome["manifest.json"])
    assert json.loads(firefox["manifest.json"])["browser_specific_settings"]["gecko"]["id"]
