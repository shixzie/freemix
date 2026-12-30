"""Check the release inventory without building or signing any programs."""
import contextlib
import importlib.util
import io
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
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


def program(needs):
    """An ELF file with nothing but what the dynamic loader reads about versions. `needs`: {library: {version: [symbols]}}."""
    words, places = bytearray(b"\0"), {}

    def word(text):
        if text not in places:
            places[text] = len(words)
            words.extend(text.encode() + b"\0")
        return places[text]

    symbols, marks, wanted, index = bytearray(24), bytearray(2), bytearray(), 2
    for n, (library, versions) in enumerate(needs.items()):
        held = bytearray()
        for m, (version, names) in enumerate(versions.items()):
            held += struct.pack("<IHHII", 0, 0, index, word(version), 16 if m + 1 < len(versions) else 0)
            for name in names:
                symbols += struct.pack("<IBBHQQ", word(name), 0x12, 0, 0, 0, 0)
                marks += struct.pack("<H", index)
            index += 1
        wanted += struct.pack("<HHIII", 1, len(versions), word(library), 16, 16 + len(held) if n + 1 < len(needs) else 0) + held
    data, heads = bytearray(64), [bytes(64)]
    for kind, body, link, info, size in ((11, symbols, 2, 1, 24), (3, words, 0, 0, 0), (0x6FFFFFFF, marks, 1, 0, 2), (0x6FFFFFFE, wanted, 2, len(needs), 0)):
        heads.append(struct.pack("<IIQQQQIIQQ", 0, kind, 0, 0, len(data), len(body), link, info, 1, size))
        data += body
    data[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<Q", data, 0x28, len(data))
    struct.pack_into("<HHH", data, 0x3A, 64, len(heads), 0)
    return bytes(data) + b"".join(heads)


OLD = {"libc.so.6": {"GLIBC_2.2.5": ["write"], "GLIBC_2.34": ["dlopen", "pthread_create"]}, "libgcc_s.so.1": {"GCC_3.0": ["_Unwind_Resume"]}}
NEW = {"libm.so.6": {"GLIBC_2.29": ["pow"], "GLIBC_2.38": ["fmod"]}, **OLD}
PACKED = {"libc.so.6": {"GLIBC_2.34": ["dlopen"], "GLIBC_ABI_DT_RELR": []}}


@patch.object(package, "promised", return_value=("2.34", "5.4"))
class OldestGlibc(unittest.TestCase):
    def judge(self, files, *words):
        """What `package.py glibc` prints, and what it stops with, or None."""
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(output):
            for name, data in files.items():
                Path(folder, name).write_bytes(data)
            try:
                package.glibc(*words, *(os.path.join(folder, name) for name in files))
            except SystemExit as end:
                return output.getvalue(), str(end)
        return output.getvalue(), None

    def test_a_program_for_the_promised_glibc_is_taken(self, _):
        text, end = self.judge({"freemixd": program(OLD)})
        self.assertIsNone(end)
        self.assertIn("freemixd: nothing newer than glibc 2.34\n", text)
        self.assertIn("Judged on ", text)

    def test_the_program_the_symbol_and_both_versions_are_named(self, _):
        text, end = self.judge({"freemixd": program(OLD), "freemix-cli": program(NEW)})
        self.assertIn("freemixd: nothing newer", text)
        self.assertNotIn("freemix-cli: nothing newer", text)
        self.assertEqual(end.count("\n"), 0, end)
        for part in ("freemix-cli needs glibc 2.38 for fmod of libm.so.6", "promises 2.34", "freemix.types.float_rem"):
            self.assertIn(part, end)

    def test_every_fault_is_told_and_not_the_first_alone(self, _):
        two = program({"libc.so.6": {"GLIBC_2.38": ["__isoc23_strtol", "strlcpy"]}, "libm.so.6": {"GLIBC_3.0": ["later"]}})
        lines = self.judge({"a": two, "b": program(NEW)})[1].splitlines()
        self.assertEqual([re.search(r"(\S+) needs glibc (\S+) for (\S+)", line).groups() for line in lines],
                         [("a", "2.38", "__isoc23_strtol"), ("a", "2.38", "strlcpy"), ("a", "3.0", "later"), ("b", "2.38", "fmod")])
        self.assertIn("compiled with the headers", lines[0])
        self.assertTrue(lines[1].endswith("promises 2.34"), lines[1])

    def test_a_version_without_a_symbol_counts(self, _):
        self.assertIn("needs glibc 2.36 for something without a name", self.judge({"a": program({"libc.so.6": {"GLIBC_2.36": []}})})[1])

    def test_packed_relocations_pass_in_a_development_build_only(self, _):
        self.assertIn("packed relocations", self.judge({"a": program(PACKED)})[1])
        self.assertIsNone(self.judge({"a": program(PACKED)}, "--dev")[1])
        # Another mark of a newer linker is not excused with them, and neither is a symbol.
        self.assertIn("GLIBC_ABI_OTHER", self.judge({"a": program({"libc.so.6": {"GLIBC_ABI_OTHER": []}})}, "--dev")[1])
        self.assertIn("fmod", self.judge({"a": program(NEW)}, "--dev")[1])

    def test_what_cannot_be_read_is_never_taken(self, _):
        whole = program(OLD)
        bare = bytearray(whole)
        struct.pack_into("<H", bare, 0x3C, 0)
        for data, why in ((b"", "no 64-bit"), (b"#!/bin/sh\n", "no 64-bit"), (whole[:-1], "broken"), (whole[:64], "broken"), (bytes(bare), "no section table"),
                          (program({}), "names no version"), (program({"libgcc_s.so.1": {"GCC_3.0": ["_Unwind_Resume"]}}), "names no version")):
            with self.subTest(why=why, size=len(data)):
                self.assertIn(why, self.judge({"a": data})[1])

    def test_a_release_is_judged_by_the_same_reading(self, _):
        with tempfile.TemporaryDirectory() as tree:
            package.put(tree, "bin/freemixd", program(OLD))
            self.assertEqual(package.newest_glibc(tree), "2.34")
            package.put(tree, "bin/freemix-cli", program(NEW))
            with self.assertRaisesRegex(SystemExit, "freemix-cli needs glibc 2.38 for fmod"):
                package.newest_glibc(tree)
            package.put(tree, "bin/freemix-cli", program(PACKED))
            with self.assertRaisesRegex(SystemExit, "packed relocations"):
                package.newest_glibc(tree)

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("objdump"), "needs Linux and objdump")
    def test_a_real_program_reads_as_objdump_reads_it(self, _):
        said = subprocess.run(["objdump", "-T", sys.executable], capture_output=True, text=True, env=dict(os.environ, LC_ALL="C")).stdout
        want = set(re.findall(r"\(?\b(GLIBC_[\w.]+)\)?\s+(\S+)$", said, re.M))
        self.assertTrue(want, "this Python asks for nothing of glibc, so the test shows nothing")
        found = {(version, symbol) for version, symbol, _ in package.asked_of_glibc(package.read(sys.executable), "python") if symbol}
        self.assertEqual(found, want)


class Promise(unittest.TestCase):
    def test_a_line_in_a_comment_promises_nothing(self):
        said = 'pub const OLDEST_GLIBC: str = "2.34"\npub const OLDEST_KERNEL: (u64, u64) = (5, 4)\n'
        old = '// pub const OLDEST_GLIBC: str = "2.17"\n// pub const OLDEST_KERNEL: (u64, u64) = (3, 2)\n'
        with tempfile.TemporaryDirectory() as root, patch.object(package, "ROOT", root):
            package.put(root, "pkgs/install/release.blood", (old + said).encode())
            self.assertEqual(package.promised(), ("2.34", "5.4"))
            package.put(root, "pkgs/install/release.blood", old.encode())
            with self.assertRaisesRegex(SystemExit, "does not name the oldest systems"):
                package.promised()


if __name__ == "__main__":
    unittest.main()
