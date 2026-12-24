"""Names for the addresses that perf(1) finds in a stripped Blood executable. The executable keeps the source position
of each runtime check in .blood_blame; a function is called after the positions that its own code refers to."""
import bisect, collections, re, struct, subprocess


class Names:
    def __init__(self, path):
        with open(path, "rb") as f:
            self.data = f.read()
        self.at = {}
        for l in subprocess.run(["readelf", "-SW", path], capture_output=True, text=True).stdout.splitlines():
            m = re.match(r"\s*\[\s*\d+\]\s+(\S+)\s+\S+\s+([0-9a-f]+)\s+([0-9a-f]+)\s+([0-9a-f]+)", l)
            if m:
                self.at[m[1]] = tuple(int(x, 16) for x in m.groups()[1:])
        # .eh_frame_hdr is a sorted table of function starts: (start, description), relative to itself.
        base, off, _ = self.at[".eh_frame_hdr"]
        count = struct.unpack_from("<I", self.data, off + 8)[0]
        self.starts = sorted(base + struct.unpack_from("<i", self.data, off + 12 + 8 * i)[0] for i in range(count))
        self.known = {}

    def function(self, address):
        i = bisect.bisect_right(self.starts, address) - 1
        return self.starts[i], self.starts[i + 1] if i + 1 < len(self.starts) else address + 1

    def said(self, start, end):
        """The positions that the code from start to end refers to, the most frequent first."""
        text, toff, _ = self.at[".text"]
        blame, boff, bsize = self.at[".blood_blame"]
        code, said = self.data[start - text + toff:end - text + toff], collections.Counter()
        for i in range(len(code) - 4):
            to = start + i + 4 + struct.unpack_from("<i", code, i)[0]
            if blame <= to < blame + bsize and (to == blame or self.data[boff + to - blame - 1] == 0):
                words = self.data[boff + to - blame:boff + to - blame + 200].split(b"\0")[0].decode("utf8", "replace")
                said[words.split("#")[0].split(":")[-1]] += 1
        return "; ".join(w for w, _ in said.most_common(4))

    def name(self, address):
        start, end = self.function(address)
        if start not in self.known:
            words, i = self.said(start, end), bisect.bisect_left(self.starts, start)
            if not words:
                # A small function without checks: the nearest ones that have some, on both sides.
                near = []
                for step in (-1, 1):
                    for k in range(1, 40):
                        j = i + step * k
                        if not 0 <= j < len(self.starts) - 1:
                            break
                        found = self.said(self.starts[j], self.starts[j + 1])
                        if found:
                            near.append("%+d %s" % (step * k, found.split(";")[0]))
                            break
                words = "near " + ", ".join(near)
            self.known[start] = "%x+%d %s" % (start, end - start, words)
        return self.known[start]
