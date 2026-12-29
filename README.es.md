[English](README.md) · [Español](README.es.md)

# cad2bambu

cad2bambu es una herramienta local para Windows. Conecta Claude, ChatGPT/Codex y Google Antigravity con [text-to-cad](https://github.com/earthtojake/text-to-cad) (`cad` 0.11.30). Convierte una pieza paramétrica en un proyecto para Bambu Lab P2S (`.3mf`) y en un archivo laminado (`.gcode.3mf`). No se conecta a la impresora, no pide su IP ni su código de acceso, y no usa Bambu Cloud.

![Rust 1.101.0](https://img.shields.io/badge/Rust-1.101.0-orange?logo=rust)
![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%2F11_x64-0078D6?logo=windows)
![Licencia MIT](https://img.shields.io/badge/Licencia-MIT-green)

![Bambu Studio con una pieza de dos colores preparada para la Bambu Lab P2S](docs/assets/bambu-studio-p2s-two-color.png)

*Bambu Studio con una pieza de dos colores preparada para la Bambu Lab P2S (boquilla de 0,4 mm, Textured PEI Plate).*

## Contenido

- [Qué hace](#qué-hace)
- [Requisitos](#requisitos)
- [Instalación](#instalación)
- [Idioma](#idioma)
- [Uso](#uso)
- [Protección contra piezas incompletas](#protección-contra-piezas-incompletas)
- [Carpeta de salida de cada trabajo](#carpeta-de-salida-de-cada-trabajo)
- [manifest.json](#manifestjson)
- [Proyecto de Bambu: mapas de filamento](#proyecto-de-bambu-mapas-de-filamento)
- [Avisos de Windows](#avisos-de-windows)
- [Variables de entorno](#variables-de-entorno)
- [Límites conocidos](#límites-conocidos)
- [Para desarrolladores](#para-desarrolladores)
- [Licencias](#licencias)

## Qué hace

1. Ejecuta `cad` sobre un script de Python que construye la pieza. Comprueba que cada malla esté cerrada y que la pieza quepa en la cama de la P2S (256 × 256 × 256 mm).
2. Empaqueta el modelo en un proyecto P2S con el perfil aplanado de la Bambu Lab P2S: boquilla de 0,4 mm, Textured PEI Plate, proceso `0.20mm Standard @BBL P2S` y filamento `Bambu PLA Basic @BBL P2S`.
3. Lamina el proyecto. Con 1 color, el laminador de línea de comandos de Bambu Studio genera el archivo. Con 2 o más colores, Bambu Studio coloca el diseño entero en la cama con torre de purga y OrcaSlicer 2.5.5 lo lamina en modo headless.
4. Ofrece el mismo trabajo como CLI y como servidor MCP por stdio, con cuatro herramientas.

```mermaid
flowchart LR
    U["Claude, ChatGPT/Codex o Antigravity"] -->|"MCP stdio"| M["cad2bambu mcp"]
    C["CLI de cad2bambu"] --> CORE["cad2bambu-core"]
    M --> CORE
    CORE -->|"build"| CAD["cad 0.11.30"]
    CAD -->|"<nombre>.cad.3mf + vistas PNG"| CORE
    CORE -->|"1 color: CLI de Bambu Studio"| BS["<nombre>.3mf + <nombre>.gcode.3mf"]
    CORE -->|"2+ colores: CLI de Bambu Studio y luego OrcaSlicer 2.5.5"| ORCA["<nombre>.3mf + <nombre>.gcode.3mf"]
```

## Requisitos

Windows 10 u 11 x64, con al menos 2,5 GiB libres en la unidad donde se instala cad2bambu. `cad2bambu doctor` revisa estos seis puntos:

1. Windows 10/11 x64 y espacio libre en disco.
2. Microsoft Visual C++ 2015–2022 Redistributable (x64).
3. Al menos una app o CLI de IA compatible: Claude Desktop, Claude Code CLI, ChatGPT Desktop, Codex CLI, Antigravity App o la CLI `agy`.
4. Bambu Studio instalado, con el perfil de máquina P2S (`Bambu Lab P2S 0.4 nozzle.json`).
5. La guía de primer uso de Bambu Studio terminada.
6. Las herramientas que usa, presentes en la carpeta de instalación: OrcaSlicer 2.5.5 y uv 0.14.0 vienen en el instalador; `cad2bambu setup` descarga cad 0.11.30.

## Instalación

### Qué trae el instalador

- `cad2bambu.exe`.
- OrcaSlicer 2.5.5 portable, en `orca-slicer\`, sin modificar, con su `LICENSE.txt` (AGPLv3).
- uv 0.14.0, en `bin\uv.exe`.
- `LICENSE`, `THIRD_PARTY_NOTICES.md` y `THIRD_PARTY_LICENSES.txt` (textos de licencia de uv y de las bibliotecas Rust de `cad2bambu.exe`).

No trae Bambu Studio ni las apps de IA. El instalador pregunta el idioma, puede agregar cad2bambu al PATH de tu usuario y ofrece las apps de IA (desmarcadas por defecto). Al final ofrece ejecutar `cad2bambu setup` en una ventana de consola, marcado por defecto, para que veas los pasos que falten.

El instalador no necesita permisos de administrador.

### Qué hace setup en tu PC

`cad2bambu setup` (también `cad2bambu install`):

- Revisa los seis requisitos. Lo que falte se instala después de tu confirmación, con winget o con los scripts oficiales de instalación. Al confirmar, aceptas los acuerdos de licencia de esos programas y de winget; el instalador hace lo mismo con las apps de IA que marques. Cuando algo debe hacerse a mano, imprime los pasos y el enlace oficial.
- Instala cad 0.11.30 en `tools\cad\` con uv. uv descarga en esa carpeta un Python 3.14 gestionado. El lanzador `cad.exe` queda en `tools\cad\.bin\`. Este paso también pide confirmación.
- Apaga la telemetría de cad y sus actualizaciones automáticas (`cad telemetry off`, `cad update auto off`).
- Define tres variables para tu usuario de Windows: `CAD_TELEMETRY=0`, `CAD_UPDATE_CHECK=0` y `DO_NOT_TRACK=1`. El instalador escribe los mismos tres valores; escribe `DO_NOT_TRACK` solo si no estaba definida, para que la desinstalación no borre un valor que otro programa necesite.
- Registra el servidor MCP (`cad2bambu mcp`) en los archivos de configuración de las apps de IA detectadas. Se conservan los servidores y comentarios que ya estén en esos archivos. También instala la skill `cad2bambu` en `~/.claude/skills`, `~/.agents/skills` o `~/.gemini/config/skills`, según las apps que detecte. Una carpeta que creaste o cambiaste se deja como está.

### Internet y primer uso

La instalación necesita internet, porque uv descarga Python 3.14 y las dependencias de cad. Justo después de instalar cad, setup descarga el entorno de cad, unos 240 MB. Primero te pregunta, salvo que uses `--yes`. Si no confirmas, o si la descarga falla, cad la descarga la primera vez que pidas un modelo. Ese primer pedido tarda más; cad2bambu espera hasta 30 minutos.

### Desinstalar

El desinstalador borra la carpeta del programa, `tools\cad\`, la entrada del PATH y las tres variables que creó el instalador. También quita las entradas de cad2bambu y la skill. Deja sin tocar una skill que hayas cambiado y cualquier archivo que no pudo leer, y te indica cuáles.

No borra `~/.cache/cad`, la carpeta de caché de cad. Lo deja porque otra instalación de cad puede usarla.

## Idioma

El instalador pregunta si quieres español o inglés y guarda la elección en `config.json`, junto a `cad2bambu.exe`. Para cambiarla después, ejecuta `cad2bambu language es` o `cad2bambu language en`; sin valor, `cad2bambu language` muestra el idioma activo y de dónde sale. La variable `CAD2BAMBU_LANG=es` o `CAD2BAMBU_LANG=en` tiene prioridad sobre la elección guardada. Si no hay elección, cad2bambu usa español cuando Windows está en español y, si no, inglés. Después de cambiar el idioma, reinicia tu app de IA para que el servidor MCP lo tome.

## Uso

### Conecta tu app de IA

| Familia | App o CLI | Dónde registra cad2bambu el servidor |
|---|---|---|
| Claude | Claude Desktop | `%USERPROFILE%\.claude.json` y `claude_desktop_config.json` (instalación estándar y MSIX) |
| Claude | Claude Code CLI | `%USERPROFILE%\.claude.json` |
| OpenAI | ChatGPT Desktop y Codex Desktop | `%USERPROFILE%\.codex\config.toml` |
| OpenAI | Codex CLI | `%USERPROFILE%\.codex\config.toml` |
| Google | Antigravity App y CLI `agy` | `%USERPROFILE%\.gemini\config\mcp_config.json` |

Ejecuta `cad2bambu register-mcp` después de instalar una app de IA nueva.

### Comandos

| Comando | Qué hace |
|---|---|
| `cad2bambu doctor [--json]` | Revisa los seis requisitos y el toolchain. |
| `cad2bambu install [--yes] [--no-notify]` | Revisa, instala lo que falte y registra el servidor MCP. `--yes` omite la confirmación. |
| `cad2bambu setup [--yes] [--no-notify]` | Igual que `install`. El instalador lo ejecuta al final. |
| `cad2bambu register-mcp [--exe <ruta>]` | Registra el servidor MCP en las apps de IA que detecta. |
| `cad2bambu build --script <archivo.py> --out <dir> [--name <nombre>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--json]` | Ejecuta un script de build123d/cad, escribe las vistas PNG y revisa la cama. Con las medidas en milímetros y la cantidad de cuerpos separados que quieres, también rechaza una pieza que salió distinta. |
| `cad2bambu convert --input <archivo.3mf> --out <dir> --colors <#RRGGBB,...> [--name <nombre>] [--layer-height <mm>] [--json] [--no-notify]` | Empaqueta el `.3mf` como proyecto P2S y lo lamina. |
| `cad2bambu filaments [N]` | Muestra cuántos filamentos puedes cargar, o guarda ese número (de 1 a 20) como `filament_slots` en `config.json`; por defecto, 8. Una conversión que pide más colores se entrega con un aviso, y una con más de 20 se rechaza. |
| `cad2bambu mcp [--no-notify]` | Inicia el servidor MCP por stdio. |
| `cad2bambu language [es\|en]` | Muestra el idioma activo y de dónde sale. Con `es` o `en`, guarda ese idioma en `config.json`. |
| `cad2bambu help`, `cad2bambu version` | Muestra la ayuda o la versión. |

Los colores se escriben como `#RRGGBB`, uno por filamento. Usa un color para una pieza de un color y dos o más para una pieza multicolor.

Con un solo AMS de 4 ranuras, ejecuta `cad2bambu filaments 4`.

### Herramientas MCP

Cuando una app de IA se conecta, ve cuatro herramientas:

- `check_environment`: revisa Windows, los laminadores y el perfil P2S.
- `build_parametric_model`: construye el modelo con cad, revisa la cama y devuelve las cuatro vistas como imágenes, para que la IA vea la pieza.
- `convert_to_bambu_p2s`: empaqueta un `.3mf` existente como proyecto P2S y lo lamina.
- `design_and_convert_p2s`: construye y valida el script y, solo si pasa y cabe en la cama de 256 × 256 mm, genera el proyecto y el archivo laminado. Si la validación falla, devuelve los hallazgos sin laminar. Los dos casos incluyen las cuatro vistas.

Las vistas forman parte de la respuesta a tu app de IA, así que llegan a su servicio de IA igual que el resto del chat. Si son demasiado grandes para una sola respuesta, o un archivo no se puede leer, la respuesta da la ruta de cada vista que falta.

## Protección contra piezas incompletas

cad2bambu revisa una pieza de dos formas mientras la construye.

Primero, vigila cada unión y cada corte del script de build123d (las operaciones `+` y `-`). Si una operación deja un volumen imposible, por ejemplo material que desaparece, o una superficie rota, la construcción se detiene. El error indica la línea del script que hizo la operación.

Segundo, compara la malla con el tamaño y la cantidad de cuerpos que pediste. El tamaño va en milímetros. En la CLI usa `--expected-size` y `--expected-bodies` con `build`; ahí son opcionales. En las herramientas MCP `build_parametric_model` y `design_and_convert_p2s` son obligatorios. La tolerancia del tamaño es de 0,5 mm más 0,5 % del lado medio.

Límites:

- Las intersecciones, los cortes por plano (split) y el uso directo de OCP solo los cubre la comparación de medidas.
- Los cuerpos que solo se tocan pueden contarse como uno.
- `convert` no vuelve a validar el diseño: lamina el `.3mf` que recibe. No conviertas uno que fue rechazado.
- Revisa siempre las vistas.

## Carpeta de salida de cada trabajo

Cada trabajo escribe en su propia carpeta, `<salida>/<nombre>/`. El nombre debe ser sencillo:

- Hasta 80 caracteres.
- Sin `< > : " / \ | ? *`, sin caracteres de control y sin `..`.
- Sin empezar con `-`, sin espacios al inicio o al final, y sin terminar en punto.
- Sin ser un nombre reservado de Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, `CONIN$`, `CONOUT$`).

Archivos de la carpeta:

| Archivo | Para qué sirve |
|---|---|
| `<nombre>.cad.3mf` | El 3MF genérico que produce cad: la fuente del modelo. Se guarda aparte del proyecto para que el proyecto nunca sobrescriba su fuente. `build` lo escribe. `convert` lo copia cuando la entrada está fuera de la carpeta. |
| `<nombre>.png` | Vista previa. Una vista isométrica desde `build`, o una vista de la placa tomada del proyecto cuando no existe. |
| `<nombre>.front.png`, `<nombre>.right.png`, `<nombre>.top.png` | Vistas extra de `build`. Existen solo cuando `build` las generó. |
| `<nombre>.3mf` | El proyecto P2S para Bambu Studio: el perfil P2S, la placa y los filamentos. |
| `<nombre>.gcode.3mf` | El archivo laminado, con tiempo, uso de filamento y avisos. Con 2 o más colores lo genera OrcaSlicer, y Bambu Studio puede avisar al abrirlo de valores sustituidos y ajustes personalizados. Para revisar o editar la pieza, abre el `.3mf`. |
| `manifest.json` | Descripción del trabajo. Ver la siguiente sección. |

El manifiesto se escribe al final. Una carpeta sin `manifest.json` está incompleta. La carpeta se puede mover o subir tal cual, porque cada archivo está nombrado en relación con ella.

## manifest.json

Este es un ejemplo real abreviado (`dos_colores`, dos colores). El archivo real trae más filamentos y avisos.

```json
{
  "schema_version": 1,
  "job_id": "f09ac4c5-12af-4d6d-b17f-46dffe7130e7",
  "job_name": "dos_colores",
  "printer": {
    "model_name": "Bambu Lab P2S",
    "nozzle_mm": 0.4,
    "plate_name": "Textured PEI Plate",
    "process_profile_name": "0.20mm Standard @BBL P2S"
  },
  "filament_colors": ["#4A6FA5", "#D9822B"],
  "is_multicolor": true,
  "object_names": ["caja", "tapa"],
  "bounds_mm": [114.0, 35.0, 15.0],
  "summary": {
    "estimated_seconds": 5098,
    "total_weight_grams": 23.24,
    "filament_changes": 40,
    "filaments": [
      {
        "filament_id": 1,
        "filament_type": "PLA",
        "hex_color": "#4A6FA5",
        "used_grams": 12.82,
        "used_meters": 4.23
      }
    ],
    "warnings": [
      "printer_model_id está vacío en slice_info.config: Bambu Studio y OrcaSlicer no lo rellenan por línea de comandos. Verifica que la impresora elegida sea la Bambu Lab P2S."
    ],
    "printer_model_id": "",
    "filament_maps": "1"
  },
  "files": {
    "source_3mf": "dos_colores.cad.3mf",
    "project_3mf": "dos_colores.3mf",
    "sliced_gcode_3mf": "dos_colores.gcode.3mf",
    "preview_png": "dos_colores.png",
    "extra_views": [
      "dos_colores.front.png",
      "dos_colores.right.png",
      "dos_colores.top.png"
    ]
  }
}
```

- `job_id` identifica el trabajo. La CLI y las herramientas MCP no lo reciben, así que cada conversión obtiene un UUID v4 nuevo.
- `files` nombra los archivos en relación con la carpeta del trabajo. El manifiesto no contiene rutas absolutas.
- `summary.filaments` indica los gramos y metros usados por cada filamento.
- `summary.warnings` reúne los avisos de los laminadores y los propios de cad2bambu.
- `printer_model_id` puede quedar vacío. Los laminadores de línea de comandos no lo rellenan, y cad2bambu lo avisa.
- `schema_version` es `1`.

## Proyecto de Bambu: mapas de filamento

En un proyecto multicolor, `filament_map` y `filament_map_2` se escriben como listas de texto, por ejemplo `["1","2"]`, no como números. Bambu Studio se cierra cuando esas claves contienen números JSON, así que cad2bambu las escribe como texto.

## Avisos de Windows

cad2bambu muestra avisos nativos de Windows (notificaciones emergentes) solo en estos casos:

- **Pieza lista.** Después de un `convert`, `convert_to_bambu_p2s` o `design_and_convert_p2s` correctos. Su título depende del idioma: «Tu pieza está lista» en español y «Your part is ready» en inglés. El texto indica el nombre del trabajo. `build` no avisa.
- **Instalación.** Si un paso falla, el aviso indica el componente, o dice que la instalación no terminó. Si al terminar setup siguen faltando requisitos, el aviso los enumera.

El aviso sale a nombre de «Windows PowerShell», porque cad2bambu usa el PowerShell del sistema para mostrarlo. El aviso es local: un proceso de PowerShell oculto y de corta duración lo muestra, y cad2bambu no envía telemetría. Si no se puede mostrar el aviso, el error va a stderr y el resultado del trabajo no cambia.

Para apagar los avisos:

- Agrega `--no-notify` a `install`, `setup`, `convert` o `mcp`.
- O define `CAD2BAMBU_NO_NOTIFY=1` (solo cuenta el valor `1`) para todos los comandos.

La entrada MCP que escribe `register-mcp` ejecuta `cad2bambu mcp` sin opciones. Para silenciar el servidor MCP, define `CAD2BAMBU_NO_NOTIFY=1` en el entorno de la app de IA.

## Variables de entorno

| Variable | Uso |
|---|---|
| `CAD2BAMBU_CAD_EXE` | Ruta completa a `cad.exe`. Si está definida y el archivo no existe, cad2bambu falla; no usa la copia detectada. |
| `CAD2BAMBU_BAMBU_EXE` | Ruta completa al ejecutable de Bambu Studio. Por defecto lo busca en `Program Files\Bambu Studio` y en `%LOCALAPPDATA%\Programs\Bambu Studio`. |
| `CAD2BAMBU_BAMBU_PROFILES_DIR` | La carpeta `profiles\BBL` con los perfiles P2S. Por defecto es `resources\profiles\BBL` junto al ejecutable de Bambu Studio. |
| `CAD2BAMBU_ORCA_EXE` | Ruta completa a `orca-slicer.exe`. Por defecto está en `<instalación>\orca-slicer\`. |
| `UV_INSTALL_DIR`, `UV_PYTHON_INSTALL_DIR`, `UV_TOOL_DIR`, `UV_CACHE_DIR`, `UV_TOOL_BIN_DIR` | Carpetas de uv. cad2bambu se las pasa a `cad`. Si no están definidas, usa las carpetas `.uv-tools`, `.uv-cache`, `.uv-python` y `.bin` junto a `cad.exe`. `UV_INSTALL_DIR` toma por defecto la carpeta `bin` que contiene `uv.exe`. |
| `CAD2BAMBU_NO_NOTIFY=1` | Apaga los avisos de Windows. |
| `CAD2BAMBU_LANG=es` o `en` | Define el idioma. Tiene prioridad sobre la elección guardada. |

El instalador también define `CAD_TELEMETRY`, `CAD_UPDATE_CHECK` y `DO_NOT_TRACK` para cad; ver [Qué hace setup en tu PC](#qué-hace-setup-en-tu-pc).

## Límites conocidos

- **Los scripts se ejecutan con tus permisos de Windows.** La protección contra piezas incompletas detecta errores; no contiene un script malicioso. Ejecuta solo scripts en los que confíes.
- **Un extrusor por pieza.** Cada pieza usa un filamento, el que coincide con su color. No hay colores por cara. Una pieza sin color coincidente recibe filamento por orden, y cad2bambu lo avisa.
- **Una sola placa.** Las piezas se imprimen donde las pone el diseño, también en altura, así que el diseño entero debe caber en una placa de la P2S (256 × 256 × 256 mm). Con 2 o más colores, la torre de purga también ocupa sitio. Si algo no cabe, la conversión falla.
- **Sin conexión con la impresora.** cad2bambu no envía nada a la impresora. No usa LAN, MQTT, FTP, Bambu Cloud ni MakerWorld. Enviar los archivos a la impresora depende de ti.
- **Solo la P2S.** El perfil es el de la Bambu Lab P2S con boquilla de 0,4 mm. Solo se admite Windows 10/11 x64.
- **Peso del multicolor.** OrcaSlicer 2.5.5 estima el archivo multicolor, y su estimación de purga puede diferir de la de Bambu Studio. Revisa la estimación en Bambu Studio antes de imprimir.
- **Sin pruebas físicas.** Este repositorio no tiene pruebas contra una P2S real.
- **La desinstalación deja algunas cosas.** Conserva `~/.cache/cad`, cualquier skill que hayas cambiado y cualquier archivo que no pudo leer. Ver [Desinstalar](#desinstalar).

## Para desarrolladores

Requisitos: el toolchain de Rust fijado en `rust-toolchain.toml`, y para el instalador, Inno Setup 7.

- `cargo xtask check`: revisa las reglas del repositorio (archivos obligatorios, versiones de dependencias y comentarios) y luego ejecuta `cargo fmt --check`, `cargo clippy --workspace --all-targets` y `cargo test --workspace`.
- `cargo xtask dist`: ejecuta `check` y luego compila `cad2bambu.exe` en modo release con el runtime de C estático, en `dist\cad2bambu.exe`, sustituyendo las rutas locales por nombres fijos, y genera `dist\THIRD_PARTY_LICENSES.txt`. Falla si el binario aún necesita `VCRUNTIME140.dll`, si contiene tu carpeta de usuario, tu nombre de usuario o la ruta del repositorio, o si una crate enlazada no trae el texto de su licencia.
- `cargo xtask installer`: ejecuta `dist` y luego compila `installer\cad2bambu.iss` con Inno Setup 7, en `dist\installer\cad2bambu-setup-0.1.0-x64.exe`. `cargo xtask installer --fast` usa una compresión más rápida.

`cargo xtask installer` necesita estas variables:

- `CAD2BAMBU_ORCA_DIR`: carpeta con OrcaSlicer 2.5.5 portable. Debe contener `orca-slicer.exe`, `vcruntime140.dll` y `LICENSE.txt`.
- `CAD2BAMBU_UV_EXE`: ruta a `uv.exe` 0.14.0. La tarea comprueba su versión con `uv --version`.
- `CAD2BAMBU_ISCC`: ruta opcional a `ISCC.exe`. Si no se define, la tarea busca en `%LOCALAPPDATA%\Programs\Inno Setup 7`, `Program Files` y `Program Files (x86)`.

La salida de compilación va a la carpeta `target/` habitual de cargo. Define `CARGO_TARGET_DIR` para usar otra.

## Licencias

- **cad2bambu:** MIT. Ver [LICENSE](LICENSE).
- **text-to-cad (`cad` 0.11.30):** MIT, de Thompson Labs LLC. Se ejecuta como programa externo de línea de comandos.
- **OrcaSlicer 2.5.5:** AGPLv3. Se incluye sin modificar en su propia carpeta, con su `LICENSE.txt`. Se ejecuta como programa externo. Código fuente: [OrcaSlicer 2.5.5](https://github.com/OrcaSlicer/OrcaSlicer/tree/v2.5.5).
- **uv 0.14.0:** MIT o Apache-2.0, de Astral Software Inc. y OpenAI. Se incluye sin modificar en `bin\`.
- **Bibliotecas Rust:** enlazadas en `cad2bambu.exe`. Sus textos de licencia están en `THIRD_PARTY_LICENSES.txt`, junto a él.
- **Bambu Studio:** no se incluye. Instálalo tú, o deja que setup lo instale con winget después de tu confirmación.

Ver [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) para los avisos completos.

cad2bambu es un proyecto independiente. No está afiliado, respaldado ni patrocinado por Bambu Lab, Anthropic, OpenAI ni Google.
