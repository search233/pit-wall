"""Build Pit Wall's UTC weekend schedule from a pinned F1DB revision (CC BY 4.0)."""

import argparse
import json
import os
import re
from concurrent.futures import ThreadPoolExecutor
from datetime import UTC, datetime, timedelta
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

REPO = "https://github.com/f1db/f1db"
API = "https://api.github.com/repos/f1db/f1db"
RAW = "https://raw.githubusercontent.com/f1db/f1db"
SOURCE_LICENSE = "CC-BY-4.0"
# F1DB circuit IDs name venues. F1's live feed uses a separate numeric ID.
CIRCUIT_KEYS = {"shanghai": 49, "lusail": 150, "interlagos": 14}


def read_url(url: str, limit: int = 2_000_000) -> bytes:
    headers = {"User-Agent": "Pit-Wall-map-sync/1.0"}
    if url.startswith(API + "/") and os.getenv("GITHUB_TOKEN"):
        headers["Authorization"] = "Bearer " + os.environ["GITHUB_TOKEN"]
    with urlopen(Request(url, headers=headers), timeout=20) as response:
        body = response.read(limit + 1)
    if len(body) > limit:
        raise ValueError(f"Document exceeds size limit: {url}")
    return body


def utc_text(value: datetime) -> str:
    return value.astimezone(UTC).isoformat(timespec="seconds").replace("+00:00", "Z")


def top_level_fields(url: str) -> dict[str, str]:
    # F1DB stores the required fields as top-level scalar YAML values. Ignore
    # nested layout/result lists; an absent required field fails the refresh.
    values = {}
    for line in read_url(url).decode("utf-8").splitlines():
        match = re.fullmatch(r"([A-Za-z][A-Za-z0-9]*): +(.+)", line)
        if match:
            key, value = match.groups()
            value = value.split(" #", 1)[0].strip()
            if value.startswith('"'):
                value = json.loads(value)
            elif value.startswith("'") and value.endswith("'"):
                value = value[1:-1].replace("''", "'")
            values[key] = value
    return values


def season_events(revision: str, year: int) -> list[dict]:
    folder = f"src/data/seasons/{year}/races"
    entries = json.loads(read_url(f"{API}/contents/{folder}?ref={revision}"))
    directories = [entry["name"] for entry in entries if entry["type"] == "dir"]
    if not directories or not all(re.fullmatch(r"[0-9]{2}-[a-z0-9-]+", d) for d in directories):
        raise ValueError(f"Empty or unrecognized F1DB season {year}")
    base = f"{RAW}/{revision}/src/data"

    def event(name):
        race = top_level_fields(f"{RAW}/{revision}/{folder}/{name}/race.yml")
        circuit_id, gp_id = race["circuitId"], race["grandPrixId"]
        if not all(re.fullmatch(r"[a-z0-9-]+", code) for code in (circuit_id, gp_id)):
            raise ValueError(f"Invalid F1DB ID in {name}")
        circuit = top_level_fields(f"{base}/circuits/{circuit_id}.yml")
        gp = top_level_fields(f"{base}/grands-prix/{gp_id}.yml")

        def instant(day, clock):
            return datetime.fromisoformat(race[day] + "T" + race[clock] + "+00:00")

        start, race_time = instant("freePractice1Date", "freePractice1Time"), instant("date", "time")
        if start.year != year or not start <= race_time < start + timedelta(days=8):
            raise ValueError(f"Invalid weekend times in {name}")
        return {
            "year": year, "round": int(race["round"]), "circuit_id": circuit_id,
            "layout_id": race["circuitLayoutId"], "circuit_key": CIRCUIT_KEYS.get(circuit_id),
            "meeting": gp["fullName"], "venue": circuit["placeName"], "fp1_utc": utc_text(start),
            "race_utc": utc_text(race_time), "event_end_utc": utc_text(race_time + timedelta(hours=4)),
        }

    with ThreadPoolExecutor(max_workers=4) as pool:
        events = sorted(pool.map(event, directories), key=lambda race: race["round"])
    if [race["round"] for race in events] != list(range(1, len(events) + 1)):
        raise ValueError(f"Missing or duplicate rounds in season {year}")
    return events


def refresh(previous: dict, year: int, revision: str | None = None) -> dict:
    revision = revision or json.loads(read_url(f"{API}/git/ref/heads/main"))["object"]["sha"]
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("Invalid F1DB revision")
    if (previous.get("source_revision") == revision and
            any(e["year"] == year for e in previous["events"])):
        return previous
    current = season_events(revision, year)
    try:
        following = season_events(revision, year + 1)
    except HTTPError as error:
        # Only a missing season directory is an expected off-season condition.
        if error.code != 404 or f"/contents/src/data/seasons/{year + 1}/races?" not in error.url:
            raise
        if any(e["year"] == year + 1 for e in previous.get("events", [])):
            raise ValueError(f"Previously available F1DB season {year + 1} is missing") from error
        following = []
    older = [e for e in previous.get("events", []) if e["year"] < year]
    return {
        "schema_version": 1, "source": REPO, "license": SOURCE_LICENSE,
        "attribution": "F1DB contributors. Calendar fields selected and converted to UTC by Pit Wall.",
        "license_url": "https://creativecommons.org/licenses/by/4.0/",
        "source_revision": revision, "events": older + current + following,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--year", type=int, default=datetime.now(UTC).year)
    parser.add_argument("--revision")
    args = parser.parse_args()
    previous = json.loads(args.output.read_text()) if args.output.exists() else {}
    schedule = refresh(previous, args.year, args.revision)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(schedule, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
