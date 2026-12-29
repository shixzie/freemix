"""Check the release inventory without building or signing any programs."""
import contextlib
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


script = Path(__file__).resolve().parents[1] / "package" / "package.py"
spec = importlib.util.spec_from_file_location("package", script)
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


class Inventory(unittest.TestCase):
    def test_platforms(self):
        package.mac()
        linux = package.programs("linux")
        mac = package.programs("macos")
        self.assertFalse(any(name.endswith("-probe") for name in linux + mac))
        self.assertNotIn("freemix-av-worker", linux)
        self.assertIn("freemix-av-worker", mac)
        self.assertIn("freemix-adapter-syphon", mac)
        self.assertNotIn("freemix-adapter-syphon", linux)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            package.rights()
        self.assertIn("freemix-av-worker\t-", output.getvalue().splitlines())

    def test_probe_entries(self):
        rows = package.rows("programs.tsv", 4)
        probe = next(r for r in rows if r[0] == "freemix-av-probe")
        others = [r for r in rows if r != probe]
        with patch.object(package, "rows", return_value=others):
            self.assertIn("freemixd", package.programs("linux"))
        for entry, reason in [
            ([probe, probe], "duplicate program"),
            ([[probe[0], "wrong.main", "-", "-"]], "and apps/ differ"),
            ([[probe[0], probe[1], "-", "yes"]], "probe in release"),
            ([[probe[0], probe[1], "yes", "-"]], "probe in release"),
        ]:
            with self.subTest(entry=entry), patch.object(package, "rows", return_value=others + entry):
                with self.assertRaisesRegex(SystemExit, reason):
                    package.programs("macos")

    def test_probe_beside_a_program(self):
        rows = package.rows("programs.tsv", 4)
        probe = next(r for r in rows if r[0] == "freemix-rejoin-probe")
        self.assertFalse((Path(package.ROOT) / "apps" / probe[0]).exists())
        self.assertNotIn(probe[0], package.programs("linux") + package.programs("macos"))
        for entry in ("wrong.main", "freemix_studio_main.other"):
            with self.subTest(entry=entry), patch.object(package, "rows", return_value=[r for r in rows if r != probe] + [[probe[0], entry, "-", "-"]]):
                with self.assertRaisesRegex(SystemExit, "and apps/ differ"):
                    package.programs("linux")

    def test_layout(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            app = root / "FreeMix Studio.app"
            programs = app / "Contents" / "MacOS"
            programs.mkdir(parents=True)
            (app / "Contents" / "Info.plist").write_bytes(b"fixture")
            for name in package.programs("macos"):
                (root / name).write_text(name)
            for name in ("freemixd", "freemix-studio"):
                (programs / name).write_text(name)
            package.app(root, app)
            worker = programs / "freemix-av-worker"
            self.assertEqual(worker.read_bytes(), b"freemix-av-worker")
            self.assertEqual(worker.stat().st_mode & 0o777, 0o755)
            with self.assertRaisesRegex(SystemExit, "not fresh"):
                package.app(root, app)


if __name__ == "__main__":
    unittest.main()
