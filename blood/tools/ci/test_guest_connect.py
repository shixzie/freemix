"""Exercise the browser driver's Connect decisions without starting a browser."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch


def load_driver():
    path = Path(__file__).resolve().parents[1] / "e2e"
    spec = importlib.util.spec_from_file_location("rtc_lib", path / "rtc_lib.py")
    driver = importlib.util.module_from_spec(spec)
    with patch.dict(os.environ, FM_BIN="", FM_WORK=""), patch.object(sys, "path", [str(path), *sys.path]), patch.dict(sys.modules):
        spec.loader.exec_module(driver)
    return driver


rtc = load_driver()


class Page:
    def __init__(self, *events):
        self.events = events
        self.presses = 0
        self.hits = []

    def press(self, selector):
        assert selector == "#connect"
        self.hits = self.events[self.presses]
        self.presses += 1

    def run(self, expression):
        if expression == "__hits.length=0":
            self.hits = []
        elif expression.startswith("__connectedClick ||"):
            return "connect" in self.hits
        elif expression.startswith("__hits.length===1"):
            return len(self.hits) == 1 and "connect" not in self.hits
        elif expression.startswith("[__codes,"):
            return [[200, "body"], ["connected", "private"], 1, True, self.hits]
        else:
            raise AssertionError(expression)


class Connect(unittest.TestCase):
    def setUp(self):
        self.guest = object.__new__(rtc.Guest)
        self.enterContext(patch.object(rtc.time, "sleep"))
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))

    def test_landed_or_uncertain_click_is_never_repeated(self):
        for events in (["connect"], [], ["other", "other"]):
            with self.subTest(events=events):
                self.guest.page = Page(events)
                self.guest.press_connect()
                self.assertEqual(self.guest.page.presses, 1)

    def test_only_a_confirmed_miss_allows_another_press(self):
        self.guest.page = Page(["other"], ["connect"])
        self.guest.press_connect()
        self.assertEqual(self.guest.page.presses, 2)

    def test_three_misses_end_the_attempt(self):
        self.guest.page = Page(["other"], ["other"], ["other"])
        with self.assertRaisesRegex(rtc.Failed, "missed Connect"):
            self.guest.press_connect()
        self.assertEqual(self.guest.page.presses, 3)

    def test_report_keeps_only_known_categories(self):
        self.guest.page = Page()
        self.guest.page.hits = ["connect", "private"]
        self.assertEqual(json.loads(self.guest.told()), {
            "status": [200], "states": ["connected"], "peers": 1,
            "connect_received": True, "targets": ["connect"],
        })


if __name__ == "__main__":
    unittest.main()
