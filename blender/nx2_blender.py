"""Put nx2 outputs together in Blender and render them offline.

Stages (`nx2 scene`), terrain (`nx2 terrain`) and any glTF are imported
as they are; a cutscene (`nx2 cutscene`) brings its cameras, cut into
shots on the timeline, its animated actors, depth of field and sound.

    blender -b -P nx2_blender.py -- [options]      render without a window
    blender -P nx2_blender.py -- [options]         set up the scene to work on

Options:
    --glb FILE...            glTF files to import (stage, terrain, models)
    --cutscene DIR           a folder written by `nx2 cutscene`
    --origin X Y Z [YAW]     where the cutscene's root is in the game's
                             coordinates (metres, Y up; YAW in degrees about Y)
    --origin-placement NAME  take the root from a placement of a stage
                             (`<stage>.json` next to its --glb): an actor
                             name (Gyaml) or instance name; `NAME#2` for the
                             second match
    --shot NAME              only this camera (`C27-0`), at its own frames
    --frames A-B             frame range (default: the whole cutscene)
    --resolution WxH         default 1920x1080
    --engine NAME            eevee, cycles or workbench (default eevee)
    --samples N              render samples
    --no-dof                 no depth of field
    --render DIR             render PNG frames into DIR
    --video FILE             render a video (H.264 + AAC with the sound)
    --save FILE.blend        save the scene

Coordinates: glTF is Y up; Blender is Z up. The importer turns game
(x, y, z) into Blender (x, -z, y), the same for every file, so stages,
terrain and cutscenes line up. The game runs at 30 frames per second and
cutscene frames are timeline frames (the first is 0).

The camera and actors of a cutscene are relative to its root, which the
game sets when the event starts; it is not stored with the event. Without
--origin the root is the world origin. Actors the event places in the
world (`world` in the cutscene's JSON) are put there, whatever the root.
"""

import json
import math
import os
import sys

import bpy
from mathutils import Matrix

FPS = 30


def parse_args(argv):
    opts = {
        "glb": [],
        "cutscene": None,
        "origin": None,
        "origin_placement": None,
        "shot": None,
        "frames": None,
        "resolution": (1920, 1080),
        "engine": "eevee",
        "samples": None,
        "dof": True,
        "render": None,
        "video": None,
        "save": None,
    }
    i = 0
    takes_list = {"--glb"}
    while i < len(argv):
        a = argv[i]
        i += 1

        def value():
            nonlocal i
            if i >= len(argv):
                raise SystemExit(f"{a} needs a value")
            i += 1
            return argv[i - 1]

        if a in takes_list:
            while i < len(argv) and not argv[i].startswith("--"):
                opts["glb"].append(argv[i])
                i += 1
        elif a == "--cutscene":
            opts["cutscene"] = value()
        elif a == "--origin":
            nums = []
            while i < len(argv) and len(nums) < 4:
                try:
                    nums.append(float(argv[i]))
                except ValueError:
                    break
                i += 1
            if len(nums) < 3:
                raise SystemExit("--origin needs X Y Z [YAW]")
            yaw = math.radians(nums[3]) if len(nums) > 3 else 0.0
            opts["origin"] = (nums[:3], [0.0, yaw, 0.0])
        elif a == "--origin-placement":
            opts["origin_placement"] = value()
        elif a == "--shot":
            opts["shot"] = value()
        elif a == "--frames":
            lo, _, hi = value().partition("-")
            opts["frames"] = (int(lo), int(hi))
        elif a == "--resolution":
            w, _, h = value().lower().partition("x")
            opts["resolution"] = (int(w), int(h))
        elif a == "--engine":
            opts["engine"] = value().lower()
        elif a == "--samples":
            opts["samples"] = int(value())
        elif a == "--no-dof":
            opts["dof"] = False
        elif a == "--render":
            opts["render"] = value()
        elif a == "--video":
            opts["video"] = value()
        elif a == "--save":
            opts["save"] = value()
        else:
            raise SystemExit(f"unknown option {a} (see the top of {os.path.basename(__file__)})")
    return opts


# ----------------------------------------------------------------- import --


def import_glb(path, collection):
    """Imports a glTF into `collection`; returns the new objects."""
    before = set(bpy.data.objects)
    layer = bpy.context.view_layer
    layer.active_layer_collection = find_layer(layer.layer_collection, collection)
    bpy.ops.import_scene.gltf(filepath=path)
    return [o for o in bpy.data.objects if o not in before]


def find_layer(layer, collection):
    if layer.collection == collection:
        return layer
    for c in layer.children:
        found = find_layer(c, collection)
        if found:
            return found
    return None


def new_collection(name, parent=None):
    c = bpy.data.collections.new(name)
    (parent or bpy.context.scene.collection).children.link(c)
    return c


# Game (x, y, z), Y up -> Blender (x, -z, y), Z up.
TO_BLENDER = Matrix(((1, 0, 0, 0), (0, 0, -1, 0), (0, 1, 0, 0), (0, 0, 0, 1)))


def game_matrix(position, rotation):
    """A game transform (rotation: Euler radians, applied as Rz Ry Rx)
    in Blender's space."""
    rx, ry, rz = rotation
    m = (
        Matrix.Translation(position)
        @ Matrix.Rotation(rz, 4, "Z")
        @ Matrix.Rotation(ry, 4, "Y")
        @ Matrix.Rotation(rx, 4, "X")
    )
    return TO_BLENDER @ m @ TO_BLENDER.inverted()


# ---------------------------------------------------------------- origin --


def placement_origin(spec, glbs):
    """The (position, rotation) of a placement in the stages' JSON."""
    name, _, nth = spec.partition("#")
    nth = int(nth or 1)
    found = []
    for g in glbs:
        j = os.path.splitext(g)[0] + ".json"
        if not os.path.exists(j):
            continue
        with open(j, encoding="utf-8") as f:
            doc = json.load(f)
        for p in doc.get("placements", []):
            if name in (p.get("gyaml"), p.get("name")):
                found.append(p)
    if len(found) < nth:
        raise SystemExit(f"--origin-placement: {len(found)} placements named {name}")
    p = found[nth - 1]
    return (p["translate"], p.get("rotate") or [0.0, 0.0, 0.0])


def make_empty(name, matrix=None):
    e = bpy.data.objects.new(name, None)
    e.empty_display_type = "ARROWS"
    bpy.context.scene.collection.objects.link(e)
    if matrix is not None:
        e.matrix_world = matrix
    return e


def parent_tops(objs, root):
    for o in objs:
        if o.parent is None:
            o.parent = root


# --------------------------------------------------------------- cutscene --


def strip_action(obj, action, start, first, duration, name):
    """Plays `duration` frames of `action` from its frame `first` at
    timeline frame `start`, on a new NLA track of `obj`."""
    ad = obj.animation_data or obj.animation_data_create()
    track = ad.nla_tracks.new()
    track.name = name
    s = track.strips.new(name, int(round(start)), action)
    end = min(first + duration, action.frame_range[1])
    if end > first:
        s.action_frame_start = first
        s.action_frame_end = end
    s.extrapolation = "HOLD_FORWARD"
    s.blend_type = "REPLACE"
    if hasattr(s, "action_slot") and action.slots and s.action_slot is None:
        s.action_slot = action.slots[0]
    return s


def clear_nla(obj):
    ad = obj.animation_data
    if not ad:
        return
    ad.action = None
    for t in list(ad.nla_tracks):
        ad.nla_tracks.remove(t)


def action_named(name):
    a = bpy.data.actions.get(name)
    if a:
        return a
    for a in bpy.data.actions:
        if a.name.startswith(name):
            return a
    return None


def key_fov(cam_obj, start, first, duration):
    fov = cam_obj.get("fov")
    if fov is None:
        return
    fov = list(fov)
    data = cam_obj.data
    data.sensor_fit = "VERTICAL"
    lo = int(first)
    values = fov[lo : lo + int(duration) + 1] or fov[-1:]
    if max(values) - min(values) < 1e-6:
        data.angle_y = values[0]
        data.keyframe_insert("lens", frame=int(start))
        return
    for k, v in enumerate(values):
        data.angle_y = v
        data.keyframe_insert("lens", frame=int(start) + k)


def setup_dof(doc, shots_of):
    for d in doc.get("dof", []):
        start, dur = d["start"], d["duration"]
        for cam, s in shots_of:
            if s["start"] + s["duration"] <= start or s["start"] >= start + dur:
                continue
            dof = cam.data.dof
            dof.use_dof = True
            for frame, k in ((start, 0), (start + dur, 1)):
                dof.focus_distance = d["distance"][k]
                dof.aperture_fstop = max(d["fnumber"][k], 0.1)
                dof.keyframe_insert("focus_distance", frame=int(frame))
                dof.keyframe_insert("aperture_fstop", frame=int(frame))


def load_cutscene(dirname, root, opts):
    name = os.path.basename(os.path.normpath(dirname))
    path = os.path.join(dirname, f"{name}.cutscene.json")
    with open(path, encoding="utf-8") as f:
        doc = json.load(f)
    scene = bpy.context.scene
    for n in doc.get("notes", []):
        print(f"note: {n}")

    # Cameras: one object per camera scene, an NLA strip per shot.
    cams_col = new_collection("Cameras")
    cams = {}
    for o in import_glb(os.path.join(dirname, doc["camera"]), cams_col):
        if o.type == "CAMERA":
            cams[o.name.removesuffix(".camera")] = o
            clear_nla(o)
    parent_tops(list(cams.values()), root)
    shots = doc["shots"]
    if opts["shot"]:
        want = opts["shot"].removesuffix(".camera")
        if want not in cams:
            raise SystemExit(f"--shot: no camera {want} (cameras: {', '.join(sorted(cams))})")
        cam = cams[want]
        length = cam.get("frames", 1)
        shots = [{"camera": f"{want}.camera", "start": 0, "duration": length}]
    shots_of = []
    for s in shots:
        cname = s["camera"].removesuffix(".camera")
        cam = cams.get(cname)
        action = action_named(f"{cname}.camera") if cam else None
        if not cam or not action:
            print(f"warning: shot at {s['start']}: no camera {cname}")
            continue
        first = s.get("first_frame") or 0
        first = first if first and first > 0 else 0
        strip_action(cam, action, s["start"], first, s["duration"], cname)
        key_fov(cam, s["start"], first, s["duration"])
        near = s.get("near")
        if near:
            cam.data.clip_start = near
        m = scene.timeline_markers.new(cname, frame=int(s["start"]))
        m.camera = cam
        shots_of.append((cam, s))
    if shots_of:
        scene.camera = shots_of[0][0]
    if opts["dof"]:
        setup_dof(doc, shots_of)

    # Actors: their model, an NLA strip per animation clip.
    if not opts["shot"]:
        actors_col = new_collection("Actors")
        for a in doc.get("actors", []):
            glb = a.get("glb")
            if not glb:
                print(f"warning: {a['actor']}: {a.get('error', 'no model')}")
                continue
            col = new_collection(a["actor"], actors_col)
            objs = import_glb(os.path.join(dirname, glb), col)
            world = a.get("world")
            if world:
                # Placed in the world by the event, not from its root.
                rot = [math.radians(v) for v in world["rotation_degrees"]]
                anchor = make_empty(f"{a['actor']}.world", game_matrix(world["position"], rot))
                parent_tops(objs, anchor)
            else:
                parent_tops(objs, root)
            arms = [o for o in objs if o.type == "ARMATURE"]
            for arm in arms:
                clear_nla(arm)
            for c in a["clips"]:
                action = action_named(c["animation"])
                if not action:
                    print(f"warning: {a['actor']}: no animation {c['animation']}")
                    continue
                for arm in arms:
                    strip_action(arm, action, c["start"], 0, c["duration"], c["animation"])

    # Sound.
    if doc.get("audio") and not opts["shot"]:
        wav = os.path.join(dirname, doc["audio"])
        ed = scene.sequence_editor or scene.sequence_editor_create()
        strips = ed.strips if hasattr(ed, "strips") else ed.sequences
        strips.new_sound(name, wav, 1, 0)
    end = max((s["start"] + s["duration"] for s in shots), default=doc.get("frames", 1))
    return int(end)


# ----------------------------------------------------------------- render --


def set_engine(scene, name):
    wanted = {
        "eevee": ["BLENDER_EEVEE_NEXT", "BLENDER_EEVEE"],
        "cycles": ["CYCLES"],
        "workbench": ["BLENDER_WORKBENCH"],
    }.get(name, [name.upper()])
    for e in wanted:
        try:
            scene.render.engine = e
            if e == "BLENDER_WORKBENCH":
                scene.display.shading.color_type = "TEXTURE"
            return
        except TypeError:
            continue
    raise SystemExit(f"--engine: {name} is not available")


def set_samples(scene, n):
    if n is None:
        return
    if scene.render.engine == "CYCLES":
        scene.cycles.samples = n
    elif hasattr(scene, "eevee"):
        scene.eevee.taa_render_samples = n


def set_video(scene, path):
    r = scene.render
    s = r.image_settings
    if hasattr(s, "media_type"):
        s.media_type = "VIDEO"
    s.file_format = "FFMPEG"
    r.ffmpeg.format = "MPEG4"
    r.ffmpeg.codec = "H264"
    r.ffmpeg.constant_rate_factor = "HIGH"
    r.ffmpeg.audio_codec = "AAC"
    r.ffmpeg.audio_bitrate = 192
    r.filepath = os.path.abspath(path)


def set_frames(scene, path):
    s = scene.render.image_settings
    if hasattr(s, "media_type"):
        s.media_type = "IMAGE"
    s.file_format = "PNG"
    os.makedirs(path, exist_ok=True)
    scene.render.filepath = os.path.join(os.path.abspath(path), "")


def main():
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    opts = parse_args(argv)
    scene = bpy.context.scene
    # The importer turns glTF seconds into frames at the scene's rate.
    scene.render.fps = FPS
    scene.render.fps_base = 1.0

    stage = new_collection("Stage") if opts["glb"] else None
    for g in opts["glb"]:
        print(f"importing {g}")
        import_glb(g, stage)

    origin = opts["origin"]
    if opts["origin_placement"]:
        origin = placement_origin(opts["origin_placement"], opts["glb"])
        print("origin: %s, rotation %s" % origin)

    end = None
    if opts["cutscene"]:
        root = make_empty("CutsceneRoot", origin and game_matrix(*origin))
        end = load_cutscene(opts["cutscene"], root, opts)

    scene.frame_start = 0
    if end:
        scene.frame_end = max(end - 1, 0)
    if opts["frames"]:
        scene.frame_start, scene.frame_end = opts["frames"]
    w, h = opts["resolution"]
    scene.render.resolution_x, scene.render.resolution_y = w, h
    scene.render.resolution_percentage = 100
    set_engine(scene, opts["engine"])
    set_samples(scene, opts["samples"])
    if scene.camera is None:
        cam = next((o for o in scene.objects if o.type == "CAMERA"), None)
        scene.camera = cam

    if opts["save"]:
        bpy.ops.wm.save_as_mainfile(filepath=os.path.abspath(opts["save"]))
        print(f"saved {opts['save']}")
    if opts["render"] or opts["video"]:
        if scene.camera is None:
            raise SystemExit("nothing to render from: no camera (pass --cutscene)")
        if opts["video"]:
            set_video(scene, opts["video"])
        else:
            set_frames(scene, opts["render"])
        bpy.ops.render.render(animation=True)
        print(f"rendered frames {scene.frame_start}-{scene.frame_end}")


if __name__ == "__main__":
    main()
