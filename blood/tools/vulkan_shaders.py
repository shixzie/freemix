#!/usr/bin/env python3
"""Compiles pkgs/vulkan/shaders/*.comp and compares them with pkgs/vulkan/shaders_spv.blood.
   vulkan_shaders.py check | write      (from blood/; needs glslangValidator and spirv-val)
Word 2 of a module names the compiler's build and is left out of the comparison. A different compiler may choose other
instructions for the same source: then `check` fails and says which version wrote the file."""
import pathlib, re, subprocess, sys, tempfile

HERE = pathlib.Path(__file__).resolve().parent.parent / "pkgs/vulkan"
OUT = HERE / "shaders_spv.blood"


def build(path, folder):
    out = folder / (path.stem + ".spv")
    subprocess.run(["glslangValidator", "-V", "--target-env", "vulkan1.1", "--quiet", "-o", out, path], check=True)
    subprocess.run(["spirv-val", "--target-env", "vulkan1.1", out], check=True)
    return out.read_bytes()


def main():
    version = subprocess.run(["glslangValidator", "--version"], capture_output=True, text=True).stdout.split("\n")[0].strip()
    with tempfile.TemporaryDirectory() as t:
        made = {p.stem: build(p, pathlib.Path(t)) for p in sorted((HERE / "shaders").glob("*.comp"))}
    if sys.argv[1:] == ["write"]:
        text = "namespace freemix.vulkan\n\n// Written by tools/vulkan_shaders.py with %s. Do not edit.\n" % version
        for name, code in made.items():
            h = code.hex()
            text += '\npriv const %s_SPV: str = """\n%s\n"""\n' % (name.upper(), "\n".join(h[i:i + 128] for i in range(0, len(h), 128)))
        OUT.write_text(text)
        return 0
    if sys.argv[1:] != ["check"]:
        print(__doc__)
        return 2
    held = OUT.read_text()
    words = {n.lower(): bytes.fromhex(b.replace("\n", "")) for n, b in re.findall(r'const (\w+)_SPV: str = """\n(.*?)\n"""', held, re.S)}
    plain = lambda c: c[:8] + c[12:]
    bad = [n for n in sorted(set(made) | set(words)) if n not in made or n not in words or plain(made[n]) != plain(words[n])]
    print("shaders: %d compiled with %s, %s" % (len(made), version, "DIFFERENT: " + ", ".join(bad) if bad else "all as in shaders_spv.blood"))
    if bad:
        print(re.search("// Written.*", held).group(0))
    return 1 if bad else 0


sys.exit(main())
