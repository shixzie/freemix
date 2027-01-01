"""Compare the libraries that programs open by name with the lists of the packages."""
import functools
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch


script = Path(__file__).resolve().parents[1] / "package" / "package.py"
spec = importlib.util.spec_from_file_location("package", script)
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)

# A name of Linux as a text of its own. Paths, macOS names and `.so` alone are something else.
NAME = re.compile(r'"(lib[A-Za-z0-9_+.-]*\.so(?:\.[0-9]+)*)"')
# Names that open nothing: one that no machine has, and one that only tells the user what is missing.
NOT_OPENED = {"libvulkan-that-is-not-there.so.1": "freemix-gpu-probe", "libpipewire-0.3.so.0": "io"}
# Who can open a library while it runs, whatever way its name is written: the packages with the right to do it, and the
# files that call the system or `freemix.dynlib`, with the names of Linux that they open. Whoever adds one here looks
# where its names come from, and gives each a row in tools/package/libraries.tsv.
PACKAGES = {"pkgs/av", "pkgs/devices", "pkgs/dynlib", "pkgs/gpu_worker", "pkgs/vulkan",
            "apps/freemix-adapter-syphon", "apps/freemix-capture-node", "apps/freemix-fx-host", "apps/freemix-gpu-probe"}
OPENERS = {
    "pkgs/av/ffi.blood": {"libavcodec.so.61", "libavutil.so.59"},
    "pkgs/dynlib/library.blood": set(),  # what its callers name
    "pkgs/vulkan/device.blood": {"libvulkan.so.1", "libvulkan.so"},
    "apps/freemix-fx-host/sys.blood": {"libEGL.so.1", "libGLEW.so.2.2", "libGLEW.so.2.3", "libc.so.6"},  # and approved plug-ins by their path
    "pkgs/devices/screenkit_mac.blood": set(),  # macOS frameworks, like the next two
    "apps/freemix-adapter-syphon/sys.blood": set(),
    "apps/freemix-capture-node/webkit_sys.blood": set(),
}
CALL = re.compile(r'"dlm?open"|\bdynlib\.load\(')
RIGHT = re.compile(r'"dlm?open"|"freemix\.dynlib"')
PARTS = ("pkgs", "apps", "vendor")


@functools.lru_cache(maxsize=1)
def code(root):
    """The path of every source file and its lines, without comments and tests."""
    out = []
    for part in PARTS:
        for path in sorted(Path(root, part).rglob("*.blood")):
            if path.name.endswith("_tests.blood"):
                continue
            lines, tested = [], False
            for line in path.read_text(encoding="utf-8").splitlines():
                tested = line != "}" if tested else line.startswith("test ")
                if not tested and not line.lstrip().startswith("//"):
                    lines.append(line.split(" // ")[0])
            out.append((str(path.relative_to(root)), "\n".join(lines)))
    return out


def opened(root):
    """Every name of a library, with the files that have it."""
    found = {}
    for path, text in code(root):
        for name in NAME.findall(text):
            found.setdefault(name, []).append(path)
    return found


def openers(root):
    """The packages that may open a library, and the files that do."""
    packages, files = set(), set()
    for path, text in code(root):
        if path.endswith("/package.blood"):
            if RIGHT.search(text):
                packages.add(str(Path(path).parent))
        elif CALL.search(text):
            files.add(path)
    return packages, files


class Libraries(unittest.TestCase):
    def test_every_library_opened_by_name_is_listed(self):
        found = opened(package.ROOT)
        # An empty walk must not pass.
        self.assertIn("libGLEW.so.2.2", found)
        self.assertIn("libGLEW.so.2.3", found)
        self.assertIn("libvulkan.so.1", found)
        for name, program in NOT_OPENED.items():
            self.assertEqual({p.split("/")[1] for p in found.pop(name)}, {program})
        listed = [row[0] for row in package.rows("libraries.tsv", 5)]
        self.assertEqual(len(listed), len(set(listed)))
        self.assertEqual({n: found[n] for n in found if n not in listed}, {}, "add a row to tools/package/libraries.tsv")
        self.assertEqual([n for n in listed if n not in found], [], "tools/package/libraries.tsv names what nothing opens")

    def test_who_opens_libraries_is_known(self):
        packages, files = openers(package.ROOT)
        self.assertEqual(packages, PACKAGES, "look where the names come from, then add it here")
        self.assertEqual(files, set(OPENERS), "look where the names come from, then add it here with them")
        listed = {row[0] for row in package.rows("libraries.tsv", 5)}
        self.assertEqual(set().union(*OPENERS.values()), listed)

    def test_an_unlisted_opener_is_found_however_it_writes_the_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            for path, text in {
                "pkgs/a/package.blood": 'Package {\n ffi: Ffi { symbols: ["dlopen"] }\n}\n',
                "pkgs/a/a.blood": 'extern service S {\n fn o(n: u64) -> u64 = "dlopen";\n}\nlet x = S.o(at("nvEncodeAPI.so.1\\0"))\n',
                "vendor/v/package.blood": 'Package {\n deps: [Dep { name: "freemix.dynlib" }]\n}\n',
                "vendor/v/src/v.blood": 'let x = freemix.dynlib.load("/usr/lib/libx-${v}.so.1")?\n',
                "apps/b/package.blood": "Package {\n}\n",
                "apps/b/b.blood": '// "dlopen"\nlet x = files.load("a")\n',
            }.items():
                Path(tmp, path).parent.mkdir(parents=True, exist_ok=True)
                Path(tmp, path).write_text(text, encoding="utf-8")
            self.assertEqual(openers(tmp), ({"pkgs/a", "vendor/v"}, {"pkgs/a/a.blood", "vendor/v/src/v.blood"}))

    def test_a_new_name_is_found(self):
        with tempfile.TemporaryDirectory() as tmp:
            for path, text in {
                "pkgs/a/a.blood": 'let x = load("libnew.so.3")?\n// load("libsaid.so.1")\ntest "t" {\n load("libtested.so.1")\n}\nlet y = load("libafter.so")\n',
                "pkgs/a/a_tests.blood": 'load("libtested.so.2")\n',
                "apps/b/b.blood": 'load(c"libplain.so") // load("libsaid.so.2")\nload("/usr/lib/libpath.so.1")\n',
            }.items():
                Path(tmp, path).parent.mkdir(parents=True, exist_ok=True)
                Path(tmp, path).write_text(text, encoding="utf-8")
            self.assertEqual(sorted(opened(tmp)), ["libafter.so", "libnew.so.3", "libplain.so"])

    def test_the_packages_name_what_has_them(self):
        for kind, glew, egl in (("deb", "libglew2.2 | libglew2.3", "libegl1"), ("rpm", "libGLEW", "mesa-libEGL")):
            recommended, suggested = (package.wanted(kind, level).split(", ") for level in ("Recommends", "Suggests"))
            self.assertEqual(recommended[:2], ["chromium", "poppler-utils"])
            self.assertEqual(suggested[:2], ["libreoffice-impress", "pipewire"])
            names = recommended + suggested
            self.assertEqual(len(names), len(set(names)))
            self.assertIn(glew, recommended)
            self.assertIn(egl, recommended)
            self.assertNotIn("-", names)

    def test_a_library_of_a_shipped_program_is_recommended(self):
        """A program that joins or leaves the release changes what its libraries need to be."""
        shipped = package.programs("linux")
        seen = 0
        for name, deb, rpm, level, what in package.rows("libraries.tsv", 5):
            program = what.split(":")[0].split(",")[0].split(" ")[0]
            self.assertEqual(deb == "-", rpm == "-", name)
            if deb == "-":
                self.assertEqual(level, "-", name)
                continue
            self.assertIn(program, {row[0] for row in package.rows("programs.tsv", 4)}, name)
            self.assertEqual(level, "Recommends" if program in shipped else "Suggests", name)
            seen += 1
        self.assertGreater(seen, 1)

    def test_every_group_of_the_service_is_made_or_always_there(self):
        """systemd does not start a unit with a group that the system lacks. Debian and Fedora always have audio and video."""
        unit = Path(package.HERE, "systemd/system.service").read_text(encoding="utf-8")
        groups = re.search(r"(?m)^SupplementaryGroups=(.*)$", unit)[1].split()
        self.assertIn("render", groups)
        for group in set(groups) - {"audio", "video"}:
            for path in ("debian/postinst", "rpm/pre", "INSTALL.md"):
                text = Path(package.HERE, path).read_text(encoding="utf-8")
                self.assertIn("getent group %s >/dev/null || groupadd --system %s" % (group, group), text, path)

    def test_the_lists_reach_both_packages(self):
        """The texts that dpkg-deb and rpmbuild get, without either program."""
        with tempfile.TemporaryDirectory() as tmp:
            tree = os.path.join(tmp, "tree")
            for path, text in {
                "bin/freemixd": "x", "share/freemix/service-options": "", "share/zsh/vendor-completions/_freemix": "",
                "share/doc/freemix/INSTALL.md": "", "lib/systemd/system/freemix.service": "/etc/default/freemix",
                package.MANIFEST: "# FreeMix 1.2.3 for linux\n",
            }.items():
                package.put(tree, path, text.encode())
            seen = {}

            class Built(Exception):
                pass

            def run(call, **_):
                if call[0] == "dpkg":
                    return subprocess.CompletedProcess(call, 0, stdout="amd64\n")
                if call[0] == "dpkg-deb":
                    seen["deb"] = Path(call[-2], "DEBIAN/control").read_text(encoding="utf-8")
                else:
                    seen["rpm"] = Path(call[-1]).read_text(encoding="utf-8")
                raise Built

            for kind in ("deb", "rpm"):
                with patch.object(package, "newest_glibc", return_value="2.36"), patch.object(package.subprocess, "run", run), \
                        patch.object(package.shutil, "which", return_value="/usr/bin/there"), self.assertRaises(Built):
                    getattr(package, kind)(tree, os.path.join(tmp, "out." + kind))
                for level in ("Recommends", "Suggests"):
                    self.assertIn("\n%s: %s\n" % (level, package.wanted(kind, level)), seen[kind])
                self.assertIn("2.36", seen[kind])


if __name__ == "__main__":
    unittest.main()
