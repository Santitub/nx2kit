"""Register cloned actors in the RSDB tables (rows sorted by __RowId bytes).
  python3 -I rsdb_rows.py RSDB_DIR OUT_DIR NEW=BASE ...
Each table that has a row for BASE gets a copy named NEW (__RowId and a
matching ActorName renamed), inserted in sorted position."""
import os, re, sys

src, out, pairs = sys.argv[1], sys.argv[2], [a.split("=") for a in sys.argv[3:]]
for t in ("ActorInfo", "GameActorInfo", "PouchActorInfo"):
    name = f"{t}.Product.111.rstbl.byml.yml"
    text = open(os.path.join(src, name)).read()
    head, body = text.split("\n", 1)
    rows = [r for r in re.split(r"(?m)^(?=- )", body) if r]
    rid = lambda r: re.search(r'(?m)^[- ] __RowId: "?([^"\n]+)"?$', r).group(1)
    for new, base in pairs:
        row = next(r for r in rows if rid(r) == base)
        rows.append(re.sub(rf'(?m)^([- ] (__RowId|ActorName): ){re.escape(base)}$', rf"\g<1>{new}", row))
    rows.sort(key=lambda r: rid(r).encode())
    open(os.path.join(out, name), "w").write(head + "\n" + "".join(rows))
    print(name, len(rows))

# Tag table: PathList of (dir, actor, suffix) triples sorted by full path, and a
# BitTable with one row of len(TagList) bits per triple (LSB first).
import base64

name = "Tag.Product.111.rstbl.byml.yml"
text = open(os.path.join(src, name)).read()
m = re.search(r"(?ms)^PathList:\n(.*?)^(?=[A-Za-z])", text)
lines = m.group(1).splitlines(keepends=True)
trip = [lines[i:i + 3] for i in range(0, len(lines), 3)]
val = lambda l: l.strip()[2:].strip('"')
ntags = len([l for l in re.search(r"(?ms)^TagList:\n(.*?)(?=^[A-Za-z]|\Z)", text).group(1).splitlines() if l.strip()])
bm = re.search(r"BitTable: !!binary (\S+)", text)
bits = base64.b64decode(bm.group(1))
rows = [[bits[(i * ntags + k) // 8] >> ((i * ntags + k) % 8) & 1 for k in range(ntags)] for i in range(len(trip))]
for new, base in pairs:
    i = next((i for i, t in enumerate(trip) if val(t[1]) == base), None)
    if i is None:  # the base has no tags (e.g. the ocarinas): neither does the clone
        continue
    trip.append([trip[i][0], trip[i][1].replace(base, new), trip[i][2]])
    rows.append(rows[i])
order = sorted(range(len(trip)), key=lambda i: "".join(val(l) for l in trip[i]).encode())
trip, rows = [trip[i] for i in order], [rows[i] for i in order]
flat = [b for r in rows for b in r]
nb = bytearray((len(flat) + 7) // 8)
for j, b in enumerate(flat):
    nb[j // 8] |= b << (j % 8)
assert len(nb) >= len(bits) and len(nb) - len(bits) <= (len(pairs) * ntags + 7) // 8 + 1
text = text[: bm.start(1)] + base64.b64encode(bytes(nb)).decode() + text[bm.end(1):]
m = re.search(r"(?ms)^PathList:\n(.*?)^(?=[A-Za-z])", text)
text = text[: m.start(1)] + "".join(l for t in trip for l in t) + text[m.end(1):]
open(os.path.join(out, name), "w").write(text)
print(name, len(trip))
