# nx2kit

nx2kit es un conjunto de herramientas para los archivos de los juegos de
Nintendo Switch 2. Lee los paquetes de juego (`.nup`) y los formatos que
contienen, los convierte a formatos estándar (PNG, glTF, WAV, MP4, YAML,
JSON) y vuelve a montar los archivos editados en un mod que el juego carga.

Se compone de una herramienta de línea de comandos (`nx2`), una interfaz
gráfica (beta) y un conjunto de bibliotecas en Rust. Una de ellas también
funciona en el navegador como WebAssembly.

La mayor parte del trabajo se ha hecho con The Legend of Zelda: Ocarina of
Time para Nintendo Switch 2, y parte con Mario Kart World. Otros juegos
que usen los mismos formatos deberían funcionar en buena medida. Cuando un
formato o una función es propio de un juego, la
[referencia](docs/reference.md) lo indica.

[English](README.md)

## Funciones

**Paquetes**
- Listar, extraer y verificar paquetes `.nup`, comprobando el SHA-256 de
  cada archivo. El juego base, las actualizaciones y los contenidos
  adicionales se combinan en orden de carga.
- Leer paquetes desde archivos locales, desde servidores HTTP(S) que
  admitan peticiones por rangos o desde volúmenes RAR5. Solo se leen los
  bytes que el comando necesita, así que listar un paquete de 25 GB o
  sacar una textura transfiere unos pocos megabytes.
- `nx2 dump` extrae y convierte un paquete entero en una sola pasada,
  en paralelo y reanudable, y deja un informe de lo que no pudo convertir.

**Conversión**
- Modelos (BFRES) a glTF con esqueleto, skinning, texturas, animaciones
  esqueléticas y de UV y todos los LOD, o a OBJ.
- Texturas (BNTX, incluido el swizzle de Switch 2 y ASTC/BCn) a PNG o DDS.
- Audio (BWAV en PCM, DSP-ADPCM y Opus; bancos de sonido BARS) a WAV.
- Cinemáticas (WebM/AV1) a MP4 con su pista de sonido aparte.
- Datos (BYML, AINB, MSBT, BFEVFL, ASB, BAEV, interfaces) a YAML o JSON, y
  fuentes a TTF/OTF.
- Colocaciones, terreno y colisión a glTF: escenarios completos con cada
  actor en su sitio, terreno de mapas de altura con la iluminación
  precalculada, y colisión y navmesh de Havok.

**Modding**
- `nx2 pack` convierte una carpeta de archivos editados en archivos del
  juego. Admite:
  - BYML desde YAML, y archivos contenedores reconstruidos desde carpetas;
  - textos desde JSON, y texturas desde PNG;
  - audio desde WAV, FLAC u OGG, y bancos de sonido con pistas nuevas;
  - cinemáticas desde cualquier vídeo, y flujos de eventos desde JSON.
- Cada archivo se comprime igual que el original y las tablas de tamaños
  de recursos se actualizan.
- `nx2 merge` combina varios mods en uno. Los contenedores se fusionan
  miembro a miembro, el BYML nodo a nodo y los textos etiqueta a etiqueta,
  y se informa de los conflictos.
- Edición de modelos:
  - `import` devuelve a un modelo del juego las mallas editadas en Blender;
  - `retarget` pasa un personaje a otro esqueleto;
  - `cloth` redimensiona telas de Havok y edita sus colisionadores.

**Render e investigación**
- `nx2 cutscene` y el script de Blender de `blender/` reconstruyen
  cinemáticas en tiempo real (cortes de cámara, profundidad de campo,
  actores animados, sonido) para renderizarlas offline.
- Archivos de shaders (BFSHA): qué programa usa cada material,
  desensamblado de SASS de Ampere y descompilación a pseudo-GLSL.
- Ejecutables: descompresión de NSO (LZ4 y el códec ZBIC de Switch 2).
- El escalador neuronal NDVE que incluyen los juegos de Switch 2,
  ejecutado en la GPU del PC mediante wgpu.

## Instalación

nx2kit se compila desde el código fuente. Necesita Rust 1.87 o posterior.

```sh
git clone https://github.com/<usuario>/nx2kit
cd nx2kit
cargo build --release
```

Esto compila la herramienta de línea de comandos (`target/release/nx2`) y
la interfaz gráfica (`target/release/nx2-gui`). `cargo build --release -p
nx2-cli` compila solo la de línea de comandos.

Dependencias opcionales en tiempo de ejecución:

| Dependencia | Para qué |
|-------------|----------|
| ffmpeg (con libsvtav1) | Convertir vídeo y codificar cinemáticas de reemplazo |
| libopus | Codificar voces en Opus, como las guarda el juego |
| GPU con Vulkan, Metal o DX12 | `ndve` |
| nvdisasm (CUDA toolkit) | Desensamblado SASS en `shader` |
| Blender 4.2 o posterior | `blender/nx2_blender.py` |

## Primeros pasos

```sh
nx2 info game.nup                          # paquetes, versiones y títulos
nx2 ls game.nup --summary                  # archivos y tamaño por categoría
nx2 ls game.nup --tree 2                   # árbol de carpetas, dos niveles
nx2 extract game.nup -i audio -o out/      # extraer, verificando hashes
nx2 dump game.nup -o dump/                 # extraer y convertir todo
nx2 model --glb -t dump/romfs/Tex Model/Player_Adult.Player_Adult.bfres.zs
```

La entrada también puede ser una URL o una lista de volúmenes RAR:

```sh
nx2 ls https://example.com/game.nup --summary
nx2 extract part1.rar part2.rar part3.rar -i Model -o out/
```

Todos los comandos aceptan las mismas opciones de selección:
`-i/--include`, `-x/--exclude` (una categoría como `texture` o `audio`, o
una expresión regular), `--dir`, `--limit` y `--sample`.

## Crear un mod

Un mod es una carpeta con la estructura del romfs del juego que contiene
solo los archivos que has cambiado, en los formatos en que los escribe
`dump`. `pack` lo construye; `--game` indica el paquete original para que
cada archivo se comprima como el del juego y se actualicen las tablas de
tamaños.

```sh
nx2 dump game.nup -i 'Mals/EUes' -i 'UI_Static' -o work/

mkdir -p mod/romfs/Mals/EUes.Product.110.sarc.d/LayoutMsg
echo '{"0000": "Una nueva aventura"}' \
  > mod/romfs/Mals/EUes.Product.110.sarc.d/LayoutMsg/Title_00.msbt.json

mkdir -p mod/romfs/Sound/Resource/UI_Static.Product.111.bars.d
cp click.wav mod/romfs/Sound/Resource/UI_Static.Product.111.bars.d/SE_Sys_PlusMenu_ItemSelect00.wav

nx2 pack mod --game game.nup -o build/MiMod
nx2 merge build/MiMod build/OtroMod --game game.nup -o build/Fusionado
```

La carpeta de salida (`build/MiMod/romfs/...`) va en la carpeta de mods
del emulador o del cargador de mods. La
[referencia](docs/reference.md#mods) recoge todas las entradas admitidas
y cómo se codifica cada una.

## Renderizar una cinemática en Blender

```sh
nx2 cutscene game.nup -e '^Dm_Kokiri_0030$' -o cutscenes/
nx2 scene game.nup -s 'KokiriForest/KokiriForest_Child$' -o scenes/
blender -b -P blender/nx2_blender.py -- \
  --glb scenes/KokiriForest_KokiriForest_Child.glb \
  --cutscene cutscenes/Dm_Kokiri_0030 \
  --engine eevee --frames 9000-9500 --video kokiri.mp4
```

Los juegos colocan cada cinemática respecto a un punto que fijan al
ejecutarla, y ese punto no está guardado en los archivos. Usa `--origin` o
`--origin-placement` para alinear la cinemática con el escenario. Más
detalles en
[Cutscenes and offline rendering](docs/reference.md#cutscenes-and-offline-rendering-blender).

## Interfaz gráfica

`nx2-gui` (beta) es una interfaz de escritorio hecha con egui:
- un explorador de assets con vista previa de texturas, archivos de datos,
  textos y miembros de contenedores;
- un taller de mods que edita YAML y JSON directamente, empaqueta el mod y
  lo instala en la carpeta de mods del emulador tras hacer copia de la
  partida.

```sh
target/release/nx2-gui game.nup --mod mimod/
```

## Documentación

La documentación detallada está en inglés:

- [Reference](docs/reference.md): cada comando, formato y opción en
  detalle.
- [Ocarina of Time randomizer](docs/randomizer.md): un randomizer de
  objetos completo hecho con nx2kit, con una versión web que funciona
  entera en el navegador.
- `nx2 <comando> --help`: las opciones de cada comando.

## Estructura del proyecto

| Ruta | Contenido |
|------|-----------|
| `crates/nx2-core` | Fuentes por rangos (archivo, HTTP, RAR5), el contenedor NUP, selección y extracción de archivos |
| `crates/nx2-formats` | Lectores y escritores de los formatos del juego |
| `crates/nx2-pack` | Construcción y fusión de mods, en disco o en memoria |
| `crates/nx2-cli` | El binario `nx2` |
| `crates/nx2-gui` | El binario `nx2-gui` |
| `crates/nx2-ndve` | Inferencia NDVE en la GPU (wgpu) |
| `crates/nx2-web` | Enlaces de WebAssembly que usa el randomizer web |
| `blender/` | Script de Blender para renderizar cinemáticas y escenarios |
| `randomizer/`, `web/` | El randomizer de Ocarina of Time y su página web |
| `tools/` | Generadores de código del crate de formatos |

## Desarrollo

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Los tests generan sus propios datos de prueba, incluidos paquetes NUP
sintéticos, y no necesitan archivos de ningún juego. `crates/nx2-cli/tests`
prueba el binario de principio a fin. La CI ejecuta las mismas
comprobaciones en Linux, Windows y macOS.

Los informes de errores son bienvenidos. Incluye el comando, el error
completo y el juego y la versión con los que ocurrió. No adjuntes archivos
del juego. Consulta [CONTRIBUTING.md](CONTRIBUTING.md) para saber cómo
enviar cambios.

## Aviso legal

nx2kit no contiene datos de ningún juego, claves de cifrado ni código de
Nintendo. Trabaja sobre los archivos de juego que aportes tú; los paquetes
que lee no están cifrados, así que no descifra nada. Úsalo con juegos que
poseas.

nx2kit no está afiliado a Nintendo ni cuenta con su respaldo o patrocinio.
Nintendo Switch 2 y los títulos de juegos mencionados son marcas de sus
respectivos propietarios y solo se citan para indicar compatibilidad.

## Licencia

nx2kit se distribuye bajo la Licencia Pública General de GNU, versión 3 o
posterior. Consulta [LICENSE](LICENSE).

El script `fetch_ootr.sh` del randomizer descarga, al ejecutarlo,
archivos de datos de
[OoT Randomizer](https://github.com/OoTRandomizer/OoT-Randomizer)
(licencia MIT); esos archivos no forman parte de este repositorio.
