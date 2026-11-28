"""Generates crates/nx2-formats/src/nvn2/tables.rs from the NVN2 census
tables of the Python tool (nx2x/nvn2.py + nvn2_census.py), translating the
descriptions to English.

    python3 -I tools/nvn2_tables.py PATH/TO/nx2-extractor > crates/nx2-formats/src/nvn2/tables.rs
"""
import re
import sys

sys.path.insert(0, sys.argv[1])
from nx2x import nvn2  # noqa: E402

# Ordered: longer phrases first.
PHRASES = [
    ("los emuladores S2 hablan de QMD v3; hipótesis razonable, no verificado a nivel hardware",
     "Switch 2 emulators describe QMD v3; a reasonable guess, not verified on hardware"),
    ("CIERRE con dirección de tabla de despachos", "CLOSE with the dispatch table address"),
    ("tamaño de QMD", "QMD size"),
    ("APERTURA de sub-lista (arg = id de lista)", "sublist OPEN (arg = list id)"),
    ("CIERRE de sub-lista", "sublist CLOSE"),
    ("marcador del buffer de cierre de B", "marker of the closing buffer of B"),
    ("FIN de bloque de cierre", "END of the closing block"),
    ("marcador de cierre de programa", "program closing marker"),
    ("pareja del prólogo (a +8 de", "pair of the prologue (at +8 from"),
    ("VA idéntica a los commits", "the same VA as the commits"),
    ("máscara buffer", "buffer mask"),
    ("APERTURA", "OPEN"),
    ("pareja de", "pair of"),
    ("BIND DE PESOS por despacho", "WEIGHT BIND per dispatch"),
    ("BIND DE PESOS", "WEIGHT BIND"),
    ("primer comando tras APERTURA", "first command after OPEN"),
    ("buffers intermedios de la CNN (VAs del stream y del pool)", "intermediate buffers of the CNN (stream and pool VAs)"),
    ("sucesora de la", "successor of"),
    ("buffers intermedios", "intermediate buffers"),
    ("buffer intermedio", "intermediate buffer"),
    ("recursos globales (slot en el arg; params = offsets del buffer de pesos o VAs)",
     "global resources (slot in the arg; params = weight buffer offsets or VAs)"),
    ("offset buffer de pesos", "weight buffer offset"),
    ("zona pesos/descriptores", "weights/descriptors zone"),
    ("zona pesos", "weights zone"),
    ("setup sin commit directo (next relleno/otros setups)", "setup without a direct commit (next: padding/other setups)"),
    ("byte bajo del arg = slot siguiente en el", "low byte of the arg = next slot in"),
    ("de los pares; codificación (índice,slot) contextual", "of the pairs; contextual (index,slot) encoding"),
    ("en posición de commit", "in commit position"),
    ("familia polimórfica con", "polymorphic family with"),
    ("setups genuinos en OoT", "genuine setups in OoT"),
    ("base de familia flag", "flag family base"),
    ("records del fin del programa", "records before the end of the program"),
    ("records del fin", "records before the end"),
    ("epílogo del programa", "program epilogue"),
    ("prólogo del programa", "program prologue"),
    ("recursos globales", "global resources"),
    ("recurso global", "global resource"),
    (" a +", " at +"),
    ("cola del programa", "program tail"),
    ("param VA pool", "pool VA param"),
    ("¿palabra del descriptor de despacho compute?", "compute dispatch descriptor word?"),
    ("(¡despacho compute!)", "(compute dispatch!)"),
    ("walk del cierre", "closing walk"),
    ("el propio op", "the op itself"),
    ("commit slot-en-arg", "slot-in-arg commit"),
    ("commit corregido", "corrected commit"),
    ("censo oot", "OoT census"),
    ("re-auditado", "re-audited"),
    ("descriptores de imagen", "image descriptors"),
    ("descriptores empaquetados", "packed descriptors"),
    ("descriptores por slot", "descriptors per slot"),
    ("tras setup sampler", "after sampler setup"),
    ("bucle setup", "setup loop"),
    ("coords/direcciones", "coords/addresses"),
    ("ESCALA de imagen", "image SCALE"),
    ("stride negativo/valor con signo", "negative stride/signed value"),
    ("stride NEGATIVO", "NEGATIVE stride"),
    ("sampler fijo", "fixed sampler"),
    ("salida dims", "output dims"),
    ("valores pequeños", "small values"),
    ("valor pequeño", "small value"),
    ("palabra/campo", "word/field"),
    ("coordenadas/dims", "coordinates/dims"),
    ("texturas/descriptores", "textures/descriptors"),
    ("texturas/imagen", "textures/image"),
    ("en NDVE:", "in NDVE:"),
    ("en DKB", "in DKB"),
    ("2ª población de tensores", "second tensor population"),
    ("cte de bucle", "loop constant"),
    ("cte grande", "large constant"),
    ("lado fino+borde", "fine side+border"),
    ("tabla rara", "rare table"),
    ("multi-tabla", "multi-table"),
    ("byte-bajo", "low byte"),
    ("sin prev", "no prev"),
    ("antes de", "before"),
    ("(antes «", "(formerly «"),
    ("-paso", "-step"),
]
WORDS = {
    "PROGRAMA": "PROGRAM", "TEXTURAS": "TEXTURES", "CIERRE": "CLOSE", "FIN": "END",
    "ESCALA": "SCALE", "IMAGEN": "IMAGE", "TEXTURA": "TEXTURE", "DIVISOR": "DIVISOR",
    "cierre": "closing", "relleno": "padding", "ajustes": "settings", "campo": "field",
    "constantes": "constants", "cuenta": "count", "descriptores": "descriptors",
    "empaquetados": "packed", "empaquetado": "packed", "escala": "scale", "estado": "state",
    "magia": "magic", "mixta": "mixed", "máscaras": "masks", "máscara": "mask",
    "dominante": "dominant", "recursos": "resources", "recurso": "resource", "global": "global",
    "tabla": "table", "tablas": "tables", "textura": "texture", "texturas": "textures",
    "familia": "family", "hermanos": "siblings", "variante": "variant", "ancla": "anchor",
    "valor": "value", "índice": "index", "direcciones": "addresses", "paso": "step",
    "con": "with", "sin": "without", "tras": "after", "entre": "between", "y": "and",
    "como": "like", "constante": "constant", "zonas": "zones", "imagen": "image",
    "lado": "side", "nexts": "nexts", "en": "in", "el": "the", "de": "of",
}


def translate(s):
    for es, en in PHRASES:
        s = s.replace(es, en)
    s = re.sub(r"\ba (\d+) records", r"\1 records", s)
    s = re.sub(r"[^\W\d_]+", lambda m: WORDS.get(m.group(), m.group()), s)
    s = s.replace("=imagen", "=image")
    return re.sub(r"  +", " ", s).replace("( ", "(").strip()


SPANISH = re.compile(r"[áéíóúñ¿¡]|\b(de|del|la|el|en|los|las|tras|sin|con|y|para|por|una?)\b")


FAILED = []


def rs(s):
    t = translate(s)
    if SPANISH.search(t):
        FAILED.append(f"{s!r} -> {t!r}")
    return '"' + t.replace("\\", "\\\\").replace('"', '\\"') + '"'


out = ["//! NVN2 command tables from the census of the OoT, MKW and DKB shader",
       "//! corpora (setups, commit tables, flag and marker variants). Generated by",
       "//! tools/nvn2_tables.py; do not edit by hand.", ""]
setups = sorted(nvn2.SETUP_OPS.items())
out.append(f"pub static SETUP_OPS: [(u16, &str, &str, &str); {len(setups)}] = [")
out += [f"    (0x{k:04X}, {rs(a)}, {rs(b)}, {rs(c)})," for k, (a, b, c) in setups]
out.append("];\n")
for name, table, kt in (("MARKERS", nvn2.MARKERS, "u16"), ("TABLE_NAMES", nvn2.TABLE_NAMES, "u8"),
                        ("COMMIT_OPS", nvn2.COMMIT_OPS, "u16")):
    items = sorted(table.items())
    out.append(f"pub static {name}: [({kt}, &str); {len(items)}] = [")
    out += [f"    (0x{k:0{4 if kt == 'u16' else 2}X}, {rs(str(v))})," for k, v in items]
    out.append("];\n")
for name, table in (("FLAG_SETUPS", nvn2.FLAG_SETUPS), ("MARKER_VARIANTS", nvn2.MARKER_VARIANTS)):
    items = sorted(table.items())
    out.append(f"pub static {name}: [(u16, u16); {len(items)}] = [")
    out += [f"    (0x{k:04X}, 0x{v:04X})," for k, v in items]
    out.append("];\n")
if FAILED:
    sys.exit("untranslated:\n" + "\n".join(sorted(set(FAILED))))
print("\n".join(out).rstrip())
