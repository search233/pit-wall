"""Check the public data feed without contacting FIA or GitHub."""

import hashlib
import json
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path
from unittest.mock import patch

from map_notices import documents, extract_changes, inspect_event, make_hold
from publish_maps import dump, publish


WHEN = datetime(2026, 3, 12, 9, tzinfo=UTC)
PACKAGE = {"schema_version": 1, "year": 2026, "circuit_key": 49, "revision": "shanghai-v1",
           "effective_from": "2026-03-12T08:59:00Z", "flag_zones": [{"number": 8}],
           "sources": [{"layer": "geometry", "source": "local test", "license": "MIT"}]}
EVENT = {"year": 2026, "meeting": "Chinese Grand Prix", "circuit_key": 49,
         "fp1_utc": "2026-03-13T03:30:00Z", "event_end_utc": "2026-03-15T11:00:00Z"}
HEADER = "Race Director's Competition Notes\n" + "General race weekend information. " * 4 + "\n"
NOTES = "https://www.fia.com/example-notes.pdf"
MAP = "https://www.fia.com/example-map.pdf"


class NoticeTests(unittest.TestCase):
    def test_event_filter_and_publication_cutoff(self):
        html = b"""<a href="/system/files/decision-document/2026_chinese_grand_prix_-_map.pdf">
            Doc 7 - Competition Notes - Circuit Map <span>Published on 12.03.26 09:59</span> CET</a>
            <a href="/system/files/decision-document/2025_chinese_grand_prix_-_notes.pdf">
            Doc 1 - Race Director's Event Notes <span>Published on 12.03.25 09:20</span> CET</a>"""
        with patch("map_notices.read_url", return_value=html):
            self.assertEqual(documents(EVENT, WHEN - timedelta(hours=1)), [])
            result = documents(EVENT, WHEN)
        self.assertEqual([(date.minute, kind) for date, kind, _ in result], [(59, "map")])

    def test_changes_and_safety_car_notices(self):
        cases = [
            ("TSP 17 (before Turn 14)\n moved to 100m before the turn.", ["panel-17"]),
            ("The light panels have been renumbered.", ["panels"]),
            ("The intermediate timing line was moved.", ["layout"]),
            ("A tyre barrier at T17 was moved.", []),
            ("In addition to blue light panels, a message appears on timing monitors.", []),
        ]
        for line, expected in cases:
            with self.subTest(line=line):
                self.assertEqual([kind for kind, _ in extract_changes(HEADER + line)], expected)
        hold = make_hold(PACKAGE, WHEN, NOTES, {"panel-17"})
        self.assertEqual(hold["flag_zones"], [16, 17])
        self.assertFalse(hold["all_geometry"])

    def test_repeated_notes_do_not_hold_already_reviewed_geometry(self):
        seen = {}
        records = [(WHEN, "notes", NOTES), (WHEN + timedelta(minutes=30), "notes", NOTES + "-v2")]
        changes = extract_changes(HEADER + "TSP 17 was moved near T14.")
        reviewed = {NOTES: hashlib.sha256(b"known").hexdigest()}
        with patch("map_notices.documents", return_value=records), \
                patch("map_notices.read_url", side_effect=[b"known", b"revised"]), \
                patch("map_notices.read_changes", return_value=changes):
            holds = inspect_event(EVENT, PACKAGE, WHEN + timedelta(hours=1), reviewed, seen)
        self.assertEqual(holds, [])

    def test_same_url_replacement_takes_effect_on_detection(self):
        reviewed = {MAP: hashlib.sha256(b"known").hexdigest()}
        release = [(WHEN, "map", MAP)]
        seen = {}
        with patch("map_notices.documents", return_value=release), \
                patch("map_notices.read_url", side_effect=[b"known", b"replacement", b"replacement"]):
            self.assertEqual(inspect_event(EVENT, PACKAGE, WHEN, reviewed, seen), [])
            detected = inspect_event(EVENT, PACKAGE, WHEN + timedelta(hours=1), reviewed, seen)
            repeated = inspect_event(EVENT, PACKAGE, WHEN + timedelta(hours=2), reviewed, seen)
        self.assertEqual(detected, repeated)
        self.assertTrue(detected[0]["all_geometry"])
        self.assertIsNone(detected[0]["flag_zones"])
        self.assertEqual(detected[0]["effective_from"], "2026-03-12T10:00:00Z")

    def test_unreadable_notice_withholds_old_geometry(self):
        with patch("map_notices.documents", return_value=[(WHEN, "notes", NOTES)]), \
                patch("map_notices.read_url", return_value=b"scanned"), \
                patch("map_notices.read_changes", return_value=None):
            self.assertTrue(inspect_event(EVENT, PACKAGE, WHEN, {}, {})[0]["all_geometry"])


class PublicationTests(unittest.TestCase):
    def test_immutable_public_packages_and_nonredistributable_holds(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "source"
            target = Path(tmp) / "output"
            (source / "2026").mkdir(parents=True)
            schedule = {"schema_version": 1, "events": [EVENT]}
            (source / "schedule.json").write_bytes(dump(schedule))
            path = source / "2026" / "49.json"
            path.write_bytes(dump(PACKAGE))
            hold = make_hold(PACKAGE, WHEN, NOTES, {"panel-17"})
            with patch("publish_maps.refresh", return_value=schedule), \
                    patch("publish_maps.inspect_event", return_value=[hold]):
                initial = publish(source, target, WHEN, True)
                self.assertEqual(initial["maps"], [])
                self.assertEqual(initial["holds"], [hold])
                self.assertEqual(len(list((target / "blobs").iterdir())), 1)
                self.assertEqual(publish(source, target, WHEN + timedelta(minutes=30), True), initial)
            path.write_bytes(dump(dict(PACKAGE, publishable=True)))
            shared = publish(source, target, WHEN + timedelta(hours=1), False)
            self.assertEqual(len(shared["maps"]), 1)
            self.assertEqual(shared["holds"], [hold])
            path.write_bytes(dump(dict(PACKAGE, publishable=True, flag_zones=[])))
            with self.assertRaisesRegex(ValueError, "cannot be overwritten"):
                publish(source, target, WHEN + timedelta(hours=2), False)
            self.assertEqual(json.loads((target / "manifest.json").read_bytes()), shared)

    def test_three_local_installations_receive_holds_without_geometry_files(self):
        real = Path(__file__).resolve().parents[1] / "data/maps"
        registry = json.loads((real / "monitored-revisions.json").read_bytes())
        schedule = json.loads((real / "schedule.json").read_bytes())
        reviewed = json.loads((real / "reviewed-documents.json").read_bytes())
        with tempfile.TemporaryDirectory() as tmp:
            source, target = Path(tmp) / "source", Path(tmp) / "feed"
            source.mkdir()
            for name, data in [("monitored-revisions.json", registry), ("schedule.json", schedule),
                               ("reviewed-documents.json", reviewed)]:
                (source / name).write_bytes(dump(data))
            self.assertEqual({item["circuit_key"] for item in registry.values()}, {49, 150, 14})
            seen = []
            for name, identity in sorted(registry.items(), key=lambda item: item[1]["effective_from"]):
                event = next(e for e in schedule["events"] if e["circuit_key"] == identity["circuit_key"]
                             and e["year"] == identity["year"])
                now = datetime.fromisoformat(event["fp1_utc"]) - timedelta(seconds=1)
                self.assertEqual(identity["revision"], f"2026-{event['circuit_key']}-r1")
                hold = make_hold(identity, now, NOTES, {"panel-17"})
                with patch("publish_maps.refresh", return_value=schedule), patch(
                    "publish_maps.inspect_event", return_value=[hold]
                ) as inspect:
                    manifest = publish(source, target, now, True)
                inspect.assert_called_once_with(event, identity, now, reviewed[name], {})
                seen.append(hold)
                self.assertCountEqual(manifest["holds"], seen)
                self.assertEqual(manifest["maps"], [])
                self.assertEqual(len(list((target / "blobs").iterdir())), 1)
            # A metadata catalog must never become an alternate way to ship a map.
            registry[name]["corners"] = []
            (source / "monitored-revisions.json").write_bytes(dump(registry))
            with self.assertRaisesRegex(ValueError, "Invalid monitoring entry"):
                publish(source, target, now, False)

    def test_upstream_failure_cannot_replace_local_catalog(self):
        with tempfile.TemporaryDirectory() as tmp:
            source, target = Path(tmp) / "source", Path(tmp) / "output"
            source.mkdir()
            (source / "schedule.json").write_bytes(dump({"events": [EVENT]}))
            publish(source, target, WHEN, False)
            before = {p: p.read_bytes() for p in target.rglob("*.json")}
            with patch("publish_maps.refresh", side_effect=TimeoutError), self.assertRaises(TimeoutError):
                publish(source, target, WHEN + timedelta(days=60), True)
            self.assertEqual(before, {p: p.read_bytes() for p in target.rglob("*.json")})

    def test_bundled_schedule_for_three_venues(self):
        path = Path(__file__).resolve().parents[1] / "data/maps/schedule.json"
        data = json.loads(path.read_bytes())
        self.assertEqual(data["license"], "CC-BY-4.0")
        starts = {e["circuit_key"]: e["fp1_utc"] for e in data["events"] if e["year"] == 2026}
        self.assertEqual(starts[49], "2026-03-13T03:30:00Z")
        self.assertEqual(starts[14], "2026-11-06T15:30:00Z")
        self.assertEqual(starts[150], "2026-11-27T13:30:00Z")


if __name__ == "__main__":
    unittest.main()
