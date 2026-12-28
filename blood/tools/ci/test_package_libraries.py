"""Compare the libraries that programs open by name with the lists of the packages."""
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
# It asks for a library that no machine has.
FAKES = {"libvulkan-that-is-not-there.so.1": "freemix-gpu-probe"}


def opened(root):
    """Every such name in the code of pkgs/ and apps/, without comments and tests, with the files that have it."""
    found = {}
    for part in ("pkgs", "apps"):
        for path in sorted(Path(root, part).rglob("*.blood")):
            if path.name.endswith("_tests.blood"):
                continue
            tested = False
            for line in path.read_text(encoding="utf-8").splitlines():
                tested = line != "}" if tested else line.startswith("test ")
                if tested or line.lstrip().startswith("//"):
                    continue
                for name in NAME.findall(line.split(" // ")[0]):
                    found.setdefault(name, []).append(str(path.relative_to(root)))
    return found


class Libraries(unittest.TestCase):
    def test_every_library_opened_by_name_is_listed(self):
        found = opened(package.ROOT)
        # An empty walk must not pass.
        self.assertIn("libGLEW.so.2.2", found)
        self.assertIn("libpipewire-0.3.so.0", found)
        for name, program in FAKES.items():
            self.assertEqual({p.split("/")[1] for p in found.pop(name)}, {program})
        listed = [row[0] for row in package.rows("libraries.tsv", 4)]
        self.assertEqual(len(listed), len(set(listed)))
        self.assertEqual({n: found[n] for n in found if n not in listed}, {}, "add a row to tools/package/libraries.tsv")
        self.assertEqual([n for n in listed if n not in found], [], "tools/package/libraries.tsv names what nothing opens")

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

    def test_the_packages_suggest_what_has_them(self):
        for kind, glew, egl in (("deb", "libglew2.2", "libegl1"), ("rpm", "libGLEW", "mesa-libEGL")):
            names = package.suggested(kind).split(", ")
            self.assertEqual(names[:2], ["libreoffice-impress", "pipewire"])
            self.assertEqual(len(names), len(set(names)))
            self.assertIn(glew, names)
            self.assertIn(egl, names)
            self.assertNotIn("-", names)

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
                self.assertIn("\nSuggests: %s\n" % package.suggested(kind), seen[kind])
                self.assertIn("2.36", seen[kind])


if __name__ == "__main__":
    unittest.main()
