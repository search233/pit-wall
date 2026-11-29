"""Detect revisions on the FIA event document index. Publish holds, never PDF contents."""

import hashlib
import re
from io import BytesIO
import unicodedata
from datetime import UTC, datetime, timedelta
from html.parser import HTMLParser
from urllib.parse import quote, unquote, urlsplit

from map_schedule import read_url, utc_text


def normalized(value):
    return " ".join(re.findall(r"[a-z0-9]+", unicodedata.normalize("NFKD", value)
                               .encode("ascii", "ignore").decode().lower()))


class DocumentIndex(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.link = None
        self.text = []
        self.documents = []

    def handle_starttag(self, tag, attrs):
        if tag == "a":
            href = dict(attrs).get("href", "")
            parts = urlsplit(href)
            self.link = None
            if (parts.netloc in ("", "www.fia.com") and parts.scheme in ("", "https") and
                    parts.path.startswith(("/system/files/decision-document/", "/sites/default/files/decision-document/"))
                    and parts.path.lower().endswith(".pdf")):
                self.link = "https://www.fia.com" + parts.path
                self.text = []

    def handle_data(self, text):
        if self.link:
            self.text.append(text.strip())

    def handle_endtag(self, tag):
        if tag == "a" and self.link:
            self.documents.append((self.link, " ".join(self.text)))
            self.link = None


def documents(event, now):
    url = ("https://www.fia.com/documents/championships/fia-formula-one-world-championship-14/event/"
           + quote(event["meeting"], safe=""))
    parser = DocumentIndex()
    parser.feed(read_url(url, 8_000_000).decode("utf-8"))
    found = []
    for link, text in parser.documents:
        stem = normalized(unquote(link.rsplit("/", 1)[1]))
        if not stem.startswith(f'{event["year"]} {normalized(event["meeting"])} '):
            continue
        title = normalized(text.split("Published on")[0])
        if "circuit map" in title:
            kind = "map"
        elif "race director" in title and any(n in title for n in ("competition notes", "event notes")):
            kind = "notes"
        else:
            continue
        # The FIA index gives CET/CEST publication times. Read that offset
        # literally, including on archive pages displaying a winter time in summer.
        stamp = re.search(r"Published on\s+(\d{2}\.\d{2}\.\d{2} \d{2}:\d{2})\s+(CET|CEST)\b", text)
        if not stamp:
            raise ValueError(f"Unrecognized publication time for {link}")
        local = datetime.strptime(stamp[1], "%d.%m.%y %H:%M")
        issued = local.replace(tzinfo=UTC) - timedelta(hours=2 if stamp[2] == "CEST" else 1)
        if issued.year == event["year"] and issued <= now:
            found.append((issued, kind, link))
    return sorted(set(found))


MOVEMENT = r"(?:new|revised|changed|extended|shortened|adjusted|installed|mov(?:ed|ing)|relocat(?:ed|ion)|reposition(?:ed|ing)|shift(?:ed)?|add(?:ed)?|remov(?:ed|al)|renumber(?:ed)?|replac(?:ed|ement))"
PANEL = r"(?:\btsps?\b|\b(?:light|signal)\s+panels?\b|\bmarshal\s+sectors?\b)"
FEATURE = r"(?:circuit layout|track layout|control line|timing line|intermediate timing|sector boundar(?:y|ies)|start.finish line)"


def extract_changes(text):
    """Return stable change signatures. Limit to complete single-panel statements."""
    if not text or len(text.strip()) < 100:
        return None
    result = set()
    # Join PDF line wraps when the subject and movement verb span rows.
    text = re.sub(r"(?<=\S)\n[ \t]*(?=(?:has been |was |is |will be )?(?:moved|relocated|repositioned|shifted)\b)",
                  " ", text, flags=re.IGNORECASE)
    for line in text.splitlines():
        # Split bullet rows, preserving short notices that address two panels in a sentence.
        for raw in re.split(r"[•▪]", line):
            row = " ".join(raw.lower().split())
            has_movement = re.search(r"\b" + MOVEMENT + r"\b", row)
            numbered_panel = re.search(PANEL + r"\s*(?:no\.?\s*)?\d+\b", row)
            if "circuit map" in row and has_movement:
                result.add(("layout", row))
                continue
            if not has_movement and not numbered_panel:
                continue
            if re.search(FEATURE, row):
                result.add(("layout", row))
            elif re.search(PANEL, row):
                numbers = re.findall(PANEL + r"\s*(?:no\.?\s*)?(\d+)\b", row)
                # Removing/adding a panel or renumbering can shift every subsequent ID.
                isolated_move = re.search(r"(?:moved|relocated|repositioned|shifted)", row)
                subject = row[:isolated_move.start()] if isolated_move else row
                compound = re.search(r"(?:\b(?:and|to|through)\b|[,–-])\s*(?:no\.?\s*)?\d+", subject)
                if len(numbers) == 1 and isolated_move and not compound:
                    result.add(("panel-" + numbers[0], row))
                else:
                    result.add(("panels", row))
    return sorted(result)


def read_changes(pdf):
    from pypdf import PdfReader
    from pypdf.errors import PyPdfError

    try:
        pages = PdfReader(BytesIO(pdf)).pages
        if not 1 <= len(pages) <= 100:
            return None
        text = "\n".join(page.extract_text(extraction_mode="layout") for page in pages)
    except (PyPdfError, ValueError, KeyError, NotImplementedError):
        return None
    return extract_changes(text)


def change_ids(changes):
    if changes is None:
        return None
    return {hashlib.sha256(row.encode()).hexdigest(): kind for kind, row in changes}


def make_hold(package, issued, url, kinds):
    all_geometry = "layout" in kinds
    all_flags = all_geometry or "panels" in kinds
    zones = set()
    for kind in kinds:
        if kind.startswith("panel-"):
            panel = int(kind.removeprefix("panel-"))
            if panel <= 1:  # The predecessor wraps past the control line. Its ID may be unknown.
                all_flags = True
            else:
                zones.update([panel - 1, panel])
    return {"year": package["year"], "circuit_key": package["circuit_key"],
            "base_revision": package["revision"], "effective_from": utc_text(issued),
            "all_geometry": all_geometry, "flag_zones": None if all_flags else sorted(zones),
            "source": url}


def inspect_event(event, package, now, reviewed, seen):
    """Inspect only docs released by now. Known hashes cover same-URL replacements."""
    holds = []
    previous_changes = {}
    base_time = datetime.fromisoformat(package["effective_from"].replace("Z", "+00:00"))
    for issued, kind, url in documents(event, now):
        data = read_url(url, 16_000_000)
        sha = hashlib.sha256(data).hexdigest()
        old = seen.get(url, {})
        replaced = bool(old and old["sha256"] != sha or not old and url in reviewed and reviewed[url] != sha)
        seen[url] = {"sha256": sha, "observed_from": utc_text(now) if replaced
                     else old.get("observed_from", utc_text(issued))}
        effective = max(issued, datetime.fromisoformat(seen[url]["observed_from"]))
        if kind == "map":
            if reviewed.get(url) != sha and (effective >= base_time or replaced or url in reviewed):
                holds.append(make_hold(package, max(effective, base_time), url, {"layout"}))
            continue
        signatures = change_ids(read_changes(data))
        if reviewed.get(url) == sha or issued < base_time and not replaced and url not in reviewed:
            # A previously checked map supersedes earlier publications, which
            # establish the baseline for notes repeated in V2/V3.
            previous_changes = signatures or {}
            continue
        if signatures is None:
            holds.append(make_hold(package, max(effective, base_time), url, {"layout"}))
            continue
        changed_keys = signatures.keys() ^ previous_changes.keys()
        kinds = {signatures.get(key) or previous_changes[key] for key in changed_keys}
        if kinds:
            holds.append(make_hold(package, max(effective, base_time), url, kinds))
        previous_changes = signatures
    return holds
