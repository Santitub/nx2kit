"""The randomizer inside Pyodide (web version): build_mod.steps() with each
script run in this interpreter (runpy) instead of a subprocess.

The worker has written the game files to /game/game_romfs and
/game/originals, the scripts to /rando and the location lists to /data;
it calls build(seed, vanilla, minor_loose, keys) and then packs /out/mod itself
(nx2 WebAssembly). A choice the scripts refuse (sys.exit with a message)
comes back as OptionError with that message.
"""

import argparse
import contextlib
import io
import os
import runpy
import shutil
import subprocess
import sys

sys.path.insert(0, "/rando")
import build_mod  # noqa: E402


class OptionError(Exception):
    """A script refused the options; the message is for the player."""


def _run_script(args, quiet=False):
    old = sys.argv
    sys.argv = list(args)
    ctx = contextlib.redirect_stdout(io.StringIO()) if quiet else contextlib.nullcontext()
    try:
        with ctx:
            runpy.run_path(args[0], run_name="__main__")
    except SystemExit as e:
        if isinstance(e.code, str):
            raise OptionError(e.code) from None
        if e.code not in (0, None):
            raise subprocess.CalledProcessError(e.code, args)
    finally:
        sys.argv = old


def _fake_subprocess_run(cmd, check=False, stdout=None, **kw):
    """Python scripts calling Python scripts (rsdb_rows.py)."""
    args = [str(c) for c in cmd]
    if args and args[0] == sys.executable:
        args = [c for c in args[1:] if c != "-I"]
    if not args or not args[0].endswith(".py"):
        raise RuntimeError(f"cannot run {cmd} in the browser")
    _run_script(args, quiet=stdout is subprocess.DEVNULL)
    return subprocess.CompletedProcess(cmd, 0)


subprocess.run = _fake_subprocess_run


def build(seed, vanilla=None, minor_loose="no", keys="ring", progress=None):
    """vanilla: groups left as in the game (logic.GROUPS), None for the
    default; minor_loose: yes or no (the page never leaves the choice to
    the game's menu); keys: loose, dungeon or ring. progress(i, n, script)
    is called before each step."""
    a = argparse.Namespace(
        seed=int(seed), romfs="/game/game_romfs", originals="/game/originals", out="/out",
        census="/data/key_census.json", minor_loose=minor_loose, keys=keys, regions="/data/regions",
        vanilla=None if vanilla is None else ",".join(vanilla),
        locations=[f"/data/locations_{n}.json" for n in ("chests", "events", "shops", "skulltulas")])
    shutil.rmtree("/out", ignore_errors=True)
    os.makedirs("/out")
    steps = build_mod.steps(a)
    for i, step in enumerate(steps):
        if progress:
            progress(i, len(steps), os.path.basename(step[0]))
        print("+", os.path.basename(step[0]), flush=True)
        try:
            _run_script(step)
        except RuntimeError as e:
            if "no fill" in str(e):
                raise OptionError("There is no room left for the items being shuffled: "
                                  "shuffle more groups.") from None
            raise
    print(f"{build_mod.NAME} (seed {seed}): mod in /out/mod", flush=True)
