"""Assemble the public map-data branch. Outputs are inert JSON; earlier revisions are immutable."""

import argparse
import hashlib
import json
import re
from datetime import UTC, datetime, timedelta
from pathlib import Path

from map_notices import inspect_event
from map_schedule import refresh, utc_text


def dump(obj):
    return (json.dumps(obj, ensure_ascii=False, indent=2, allow_nan=False) + "\n").encode()


def load(path, default=None):
    return json.loads(path.read_bytes()) if path.is_file() else default


def put_blob(root, data):
    sha = hashlib.sha256(data).hexdigest()
    path = root / "blobs" / f"{sha}.json"
    if path.exists() and path.read_bytes() != data:
        raise ValueError(f"Content digest conflict for {path}")
    if not path.exists():
        path.write_bytes(data)
    return sha


def add_package(entries, package, sha):
    entry = {k: package[k] for k in ("year", "circuit_key", "revision", "effective_from")}
    entry["sha256"] = sha
    for old in entries:
        if (old["year"], old["circuit_key"]) != (entry["year"], entry["circuit_key"]):
            continue
        if old["effective_from"] == entry["effective_from"] or old["revision"] == entry["revision"]:
            if old != entry:
                raise ValueError("Existing map revision or effective time cannot be overwritten")
            return
    entries.append(entry)


def digest_path(output, sha):
    if not re.fullmatch(r"[0-9a-f]{64}", sha):
        raise ValueError("Invalid previous blob digest")
    path = output / "blobs" / f"{sha}.json"
    if hashlib.sha256(path.read_bytes()).hexdigest() != sha:
        raise ValueError(f"Previously published data failed integrity check: {path}")
    return path


def publish(source, output, now, online):
    (output / "blobs").mkdir(parents=True, exist_ok=True)
    previous = load(output / "manifest.json", {})
    observed = load(output / "document-state.json", {})
    reviewed = load(source / "reviewed-documents.json", {})
    entries = list(previous.get("maps", []))
    holds = list(previous.get("holds", []))
    for entry in entries:
        digest_path(output, entry["sha256"])
    baseline = load(source / "schedule.json")
    if previous:
        if previous["schema_version"] != 1:
            raise ValueError("Unknown existing map catalog format")
        cached = load(digest_path(output, previous["schedule"]["sha256"]))
    else:
        cached = baseline
    if online:
        schedule = refresh(cached, now.year)
    else:
        schedule = baseline
    schedule_sha = put_blob(output, dump(schedule))
    active = {(e["year"], e["circuit_key"]): e for e in schedule["events"]
              if datetime.fromisoformat(e["fp1_utc"]) - timedelta(days=7) <= now
              <= datetime.fromisoformat(e["event_end_utc"])}
    # Local-only revisions can receive withdrawals without putting their geometry in this repository.
    watched = load(source / "monitored-revisions.json", {})
    files = {p.relative_to(source).as_posix(): p for p in source.glob("[0-9][0-9][0-9][0-9]/*.json")}
    identity_fields = {"year", "circuit_key", "revision", "effective_from"}
    for name in sorted(watched.keys() | files.keys()):
        metadata = watched.get(name)
        if name in watched and (not isinstance(metadata, dict) or set(metadata) != identity_fields):
            raise ValueError(f"Invalid monitoring entry: {name}")
        if name in files:
            package = load(files[name])
            if package["schema_version"] != 1:
                raise ValueError(f"Unknown map format: {name}")
            if metadata is not None and any(package[k] != metadata[k] for k in identity_fields):
                raise ValueError(f"Monitored revision disagrees with map: {name}")
        else:
            package = metadata
        key = (package["year"], package["circuit_key"])
        date_path = re.fullmatch(r"([0-9]{4})/([1-9][0-9]*)(?:-[A-Za-z0-9_-]+)?\.json", name)
        if not date_path or tuple(map(int, date_path.groups())) != key:
            raise ValueError(f"Map identity does not match name: {name}")
        revision = package["revision"]
        if not isinstance(revision, str) or not 0 < len(revision) <= 100:
            raise ValueError(f"Invalid map revision: {name}")
        effective = datetime.fromisoformat(package["effective_from"])
        if effective.tzinfo is None or utc_text(effective) != package["effective_from"]:
            raise ValueError(f"Map effective_from must use UTC seconds: {name}")
        # Explicit opt-in from the maintainer after verifying each data layer.
        if package.get("publishable") is True:
            if not package.get("sources") or not all(s.get("source") and s.get("license")
                                                    for s in package["sources"]):
                raise ValueError(f"Missing map redistribution provenance: {name}")
            add_package(entries, package, put_blob(output, dump(package)))
        if online and key in active and effective <= now:
            new = inspect_event(active[key], package, now, reviewed.get(name, {}),
                                observed)
            for hold in new:
                if hold not in holds:
                    holds.append(hold)

    entries.sort(key=lambda e: (e["year"], e["circuit_key"], e["effective_from"]))
    holds.sort(key=lambda h: (h["year"], h["circuit_key"], h["base_revision"], h["effective_from"], h["source"]))
    manifest = {"schema_version": 1, "schedule": {"sha256": schedule_sha}, "maps": entries, "holds": holds}
    if {k: v for k, v in previous.items() if k != "generated_at"} != manifest:
        if previous and now <= datetime.fromisoformat(previous["generated_at"]):
            raise ValueError("Catalog publication must advance its generation time")
        manifest["generated_at"] = utc_text(now)
        (output / "manifest.json").write_bytes(dump(manifest))
    if online and observed:
        (output / "document-state.json").write_bytes(dump(observed))
    return load(output / "manifest.json")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="Map-data output directory")
    parser.add_argument("--source", type=Path, default=Path("data/maps"))
    parser.add_argument("--online", action="store_true", help="Refresh F1DB and monitor current FIA notices")
    args = parser.parse_args()
    publish(args.source, args.output, datetime.now(UTC), args.online)
