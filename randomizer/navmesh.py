"""Which remake rooms the game's own navmesh joins: a check of the room
graph against the walkable surface (empirical, from the game's data).

Input: the dungeons' collision GLBs from `nx2 collision NUP -s SCENE -o DIR`
(mesh `<Scene>_NavMesh`, same coordinates as the Banc Translate) and the
romfs with the Banc. The navmesh is cut in pieces (welded here by shared
triangle edges and vertices closer than WELD); each room actor that is not
a door, lock or marker is put on the piece of its nearest vertex (closer
than SNAP). Two rooms with at least MIN_ACTORS actors on one piece are
joined by walkable floor.

The navmesh ignores doors, shutters and blocks (they move), so a piece may
run under a closed door: these links say "same floor", not "open way".
regions.py only uses them to tell apart the sides of a key door whose
entrance boxes touch three rooms.

Needs numpy and scipy:
    python3 navmesh.py COL_DIR --romfs ROMFS -o ../../../salidas/randomizer/navmesh
"""
import argparse
import collections
import json
import os
import re
import struct

import numpy as np
from scipy.spatial import cKDTree

import rooms

WELD = 0.3
SNAP = 2.5
MIN_ACTORS = 3
NOT_ROOM = re.compile(r"Door|Lock|Shutter|DungeonRoom|Area|Anchor|Camera|Sound|Light|Navi|Point|Sensor|Trigger")


def load_glb(path, mesh_suffix="NavMesh"):
    b = open(path, "rb").read()
    n = struct.unpack("<I", b[12:16])[0]
    j = json.loads(b[20:20 + n])
    off = 20 + n
    blen = struct.unpack("<I", b[off:off + 4])[0]
    data = b[off + 8:off + 8 + blen]

    def acc(i):
        a = j["accessors"][i]
        v = j["bufferViews"][a["bufferView"]]
        comp = {5126: "f4", 5125: "u4", 5123: "u2", 5121: "u1"}[a["componentType"]]
        k = {"SCALAR": 1, "VEC3": 3}[a["type"]]
        start = v.get("byteOffset", 0) + a.get("byteOffset", 0)
        arr = np.frombuffer(data, dtype="<" + comp, count=a["count"] * k, offset=start)
        return arr.reshape(-1, k) if k > 1 else arr

    m = next(m for m in j["meshes"] if m["name"].endswith(mesh_suffix))
    p = m["primitives"][0]
    return acc(p["attributes"]["POSITION"]).astype(float), acc(p["indices"]).astype(int).reshape(-1, 3)


def links(scene, glb, romfs):
    pos, idx = load_glb(glb)
    parent = list(range(len(pos)))

    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    def join(u, v):
        u, v = find(u), find(v)
        if u != v:
            parent[u] = v

    for a, b, c in idx:
        join(a, b)
        join(b, c)
    tree = cKDTree(pos)
    for i, j in tree.query_pairs(WELD):
        join(i, j)
    acts, _ = rooms.load(scene, romfs)
    on = collections.defaultdict(collections.Counter)
    for a in acts.values():
        r = rooms.room_of(a)
        if r is None or "Translate" not in a or NOT_ROOM.search(a.get("Gyaml", "")):
            continue
        dist, i = tree.query(np.array(rooms.vec(a["Translate"])))
        if dist < SNAP:
            on[find(i)][r] += 1
    out = set()
    for rooms in on.values():
        rs = sorted(r for r, k in rooms.items() if k >= MIN_ACTORS)
        out |= {(a, b) for i, a in enumerate(rs) for b in rs[i + 1:]}
    return sorted(out)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("col", help="directory with <Scene>.glb from nx2 collision")
    ap.add_argument("--romfs", required=True)
    ap.add_argument("-o", "--out", required=True)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    for scene in rooms.DUNGEONS:
        glb = os.path.join(a.col, f"{scene}.glb")
        ls = links(scene, glb, a.romfs)
        json.dump({"dungeon": scene, "links": ls, "weld": WELD, "snap": SNAP, "min_actors": MIN_ACTORS},
                  open(os.path.join(a.out, f"{scene}.json"), "w"), indent=1)
        print(f"{scene:24} {len(ls)} navmesh links")


if __name__ == "__main__":
    main()
