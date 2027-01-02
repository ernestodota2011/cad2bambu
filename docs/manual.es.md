[English](manual.md) · **Español** · [Volver al inicio](../README.es.md)

# Manual de cad2bambu

cad2bambu es una herramienta local para Windows. Conecta Claude, ChatGPT/Codex y Google Antigravity con un motor de diseño 3D (`cad` 0.11.30). Convierte una pieza paramétrica en un proyecto para Bambu Lab P2S (`.3mf`) y en un archivo laminado (`.gcode.3mf`). No se conecta a la impresora, no pide su IP ni su código de acceso, y no usa Bambu Cloud.

![Rust 1.101.0](https://img.shields.io/badge/Rust-1.101.0-orange?logo=rust)
![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%2F11_x64-0078D6?logo=windows)
![Licencia MIT](https://img.shields.io/badge/Licencia-MIT-green)

![Una caja azul y su tapa naranja sobre la placa de la P2S](assets/box-with-lid.png)

## Contenido

- [Qué hace](#qué-hace)
- [Requisitos](#requisitos)
- [Instalación](#instalación)
- [Idioma](#idioma)
- [La ventana de cad2bambu](#la-ventana-de-cad2bambu)
- [Uso](#uso)
- [Cómo imprimir](#cómo-imprimir)
- [Prueba de encaje](#prueba-de-encaje)
- [Protección contra piezas incompletas](#protección-contra-piezas-incompletas)
- [Vistas con medidas y letras](#vistas-con-medidas-y-letras)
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
2. Empaqueta el modelo en un proyecto P2S con el perfil aplanado de la Bambu Lab P2S: boquilla de 0,4 mm, Textured PEI Plate, proceso `0.20mm Standard @BBL P2S` y el filamento del material que elijas, Bambu PLA Basic si no dices otro.
3. Lamina el proyecto con Bambu Studio, sin abrir su ventana, y pone soportes solo donde hacen falta. Con 2 o más colores, coloca el diseño entero en la cama con torre de purga. El resultado queda listo para imprimir.
4. Ofrece el mismo trabajo como CLI y como servidor MCP por stdio, con ocho herramientas.
5. Tiene una ventana para conectar tus apps de IA, ver tus últimas piezas, revisar esta PC y cambiar los ajustes.

```mermaid
flowchart LR
    U["Claude, ChatGPT/Codex o Antigravity"] -->|"MCP stdio"| M["cad2bambu mcp"]
    C["CLI de cad2bambu"] --> CORE["cad2bambu-core"]
    M --> CORE
    CORE -->|"build"| CAD["cad 0.11.30"]
    CAD -->|"<nombre>.cad.3mf + vistas PNG"| CORE
    CORE -->|"CLI de Bambu Studio"| BS["<nombre>.3mf + <nombre>.gcode.3mf"]
```

## Requisitos

Windows 10 u 11 x64, con al menos 2,5 GiB libres en la unidad donde se instala cad2bambu. `cad2bambu doctor` revisa estos seis puntos:

1. Windows 10/11 x64 y espacio libre en disco.
2. Microsoft Visual C++ 2015–2022 Redistributable (x64).
3. Al menos una app o CLI de IA compatible: Claude Desktop, Claude Code CLI, ChatGPT Desktop, Codex CLI, Antigravity App o la CLI `agy`.
4. Bambu Studio instalado, con el perfil de máquina P2S (`Bambu Lab P2S 0.4 nozzle.json`).
5. La guía de primer uso de Bambu Studio terminada.
6. Las herramientas que usa, presentes en la carpeta de instalación: uv 0.14.0 viene en el instalador; `cad2bambu setup` descarga cad 0.11.30.

`cad2bambu doctor` además pregunta a cad si ya descargó sus componentes y comprueba que cad2bambu esté conectado a tus apps de IA. Termina con código 0 cuando todo está listo y 1 si no.

## Instalación

Descarga `cad2bambu-setup-0.7.0-x64.exe` desde la [última versión publicada](https://github.com/ernestodota2011/cad2bambu/releases/latest).

El instalador no lleva la firma que busca Windows, así que SmartScreen puede mostrarte un aviso. Antes, compara el archivo con el SHA-256 publicado en la página de la versión. En PowerShell, desde la carpeta donde lo guardaste:

```powershell
Get-FileHash .\cad2bambu-setup-0.7.0-x64.exe
```

Si los dos valores coinciden, elige **Más información** y luego **Ejecutar de todas formas**. Si no coinciden, no ejecutes el archivo.

### Qué trae el instalador

- `cad2bambu.exe` y `cad2bambu-panel.exe`, la ventana, con un acceso directo en el menú Inicio.
- uv 0.14.0, en `bin\uv.exe`.
- `LICENSE`, `THIRD_PARTY_NOTICES.md` y `THIRD_PARTY_LICENSES.txt` (textos de licencia de uv y de las bibliotecas Rust de los dos programas).

No trae Bambu Studio ni las apps de IA. El instalador pregunta el idioma, permite usar cad2bambu también desde una terminal (lo agrega al PATH de tu usuario) y ofrece las apps de IA (desmarcadas por defecto). Si marcas alguna, durante la instalación se abre una ventana de consola que ejecuta `cad2bambu setup` e instala ahí esas apps. Si no marcas ninguna, la última pantalla ofrece **Verificar requisitos, instalar lo que falte y conectar tus aplicaciones de IA**, que ejecuta `cad2bambu setup`, y **Abrir cad2bambu**, que abre la ventana. Las dos vienen marcadas.

El instalador no necesita permisos de administrador.

### Qué hace setup en tu PC

`cad2bambu setup` (también `cad2bambu install`):

- Revisa los seis requisitos. Lo que falte se instala después de tu confirmación, con winget o con los scripts oficiales de instalación. Al confirmar, aceptas los acuerdos de licencia de esos programas y de winget; el instalador hace lo mismo con las apps de IA que marques. Cuando algo debe hacerse a mano, imprime los pasos y el enlace oficial. Con `--clients`, setup instala además las apps de IA que nombres si faltan. Sin esa opción, si no encuentra ninguna app de IA, ofrece instalar Claude Desktop.
- Instala cad 0.11.30 en `tools\cad\` con uv. uv descarga en esa carpeta un Python 3.14 gestionado. El lanzador `cad.exe` queda en `tools\cad\.bin\`. Este paso también pide confirmación.
- Apaga la telemetría de cad y sus actualizaciones automáticas (`cad telemetry off`, `cad update auto off`).
- Define tres variables para tu usuario de Windows: `CAD_TELEMETRY=0`, `CAD_UPDATE_CHECK=0` y `DO_NOT_TRACK=1`, cada una solo si todavía no existe. El instalador escribe las mismas tres con la misma regla, así que desinstalar no borra un valor que ya tenías.
- Registra el servidor MCP (`cad2bambu mcp`) en los archivos de configuración de las apps de IA detectadas. Se conservan los servidores y comentarios que ya estén en esos archivos. También instala la skill `cad2bambu` en `~/.claude/skills`, `~/.agents/skills` o `~/.gemini/config/skills`, según las apps que detecte. Una carpeta que creaste o cambiaste se deja como está. Al actualizar cad2bambu, el instalador pone al día esa skill donde ya estaba; cierra y abre la app de IA para que la lea.

Setup termina con código 0 si todo está listo, 1 si algo falló y 2 si algo quedó pendiente.

### Internet y primer uso

La instalación necesita internet, porque uv descarga Python 3.14 y las dependencias de cad. Justo después de instalar cad, setup descarga el entorno de cad, unos 240 MB. Primero te pregunta, salvo que uses `--yes`. Si no confirmas, o si la descarga falla, cad la descarga la primera vez que pidas un modelo. Ese primer pedido tarda más; cad2bambu espera hasta 30 minutos.

### Instalación silenciosa

El instalador también funciona sin ventanas, con `/VERYSILENT /NORESTART`. Agrega `/LANG=es` o `/LANG=en` para el idioma, y `/TASKS=` con las opciones que quieras, separadas por comas: `add_to_path`, `client_claude_desktop`, `client_claude_cli`, `client_openai_desktop`, `client_codex_cli`, `client_antigravity_desktop` y `client_agy_cli`.

En este modo el instalador instala cad2bambu y las apps de IA que elegiste (con `cad2bambu install-clients`), pero nunca ejecuta setup: ejecuta después `cad2bambu setup`.

| Código de salida del instalador | Significado |
|---|---|
| 0 | La instalación terminó. |
| 1 | Se detuvo antes de cambiar algo, por ejemplo porque cad2bambu estaba abierto o había un trabajo en curso. |
| 20 | Instaló cad2bambu, pero no pudo instalar alguna app de IA elegida. |

El motivo queda en el registro del instalador, en tu carpeta temporal.

### Actualizar

**Desde la ventana.** Cuando hay una versión nueva, la ventana lo dice abajo. Pulsa **Actualizar** para descargarla y después **Instalar ahora**. La ventana se cierra y vuelve a abrirse al terminar. Si la actualización se cancela o falla, vuelve la versión que tenías. Si se corta, por ejemplo porque se apagó la PC, abre cad2bambu y pulsa **Terminar de instalar**, o abre otra vez el instalador.

- **Qué consulta.** Cuál es la última versión, en `api.github.com`. Si pulsas **Actualizar**, descarga el instalador de `github.com`.
- **Cuándo.** Al abrir la ventana, como mucho una vez cada 24 horas, y cuando pulsas **Buscar actualizaciones**. No descarga ni instala nada hasta que pulsas el botón.
- **Qué envía.** Nada sobre ti, tu PC ni tus piezas. Como en cualquier página, GitHub ve tu dirección IP.
- **Qué comprueba.** Que el instalador lleve la firma de AetherLogik para esa misma versión, además del tamaño y el SHA-256 que publica GitHub. La clave que firma no está en GitHub: con acceso solo a esa página, nadie puede hacer pasar por nuestro un instalador falso. Si la firma falta o no coincide, no se abre y la ventana te avisa. Esta firma es distinta de la que Windows busca al abrir un programa.
- **Qué cierra.** Las apps de IA que estén usando cad2bambu, y solo si pulsas **Cerrar y actualizar**: la ventana te dice cuáles son. Al terminar las vuelve a abrir, también si la actualización falla o se cancela. Si una solo se esconde junto al reloj de Windows, termina de cerrarla; si te pregunta algo, no la fuerza. Las sesiones de terminal o editor no se cierran, pero tienes que abrirlas de nuevo para usar cad2bambu en ellas.

**A mano.** Descarga el instalador de la [página de versiones](https://github.com/ernestodota2011/cad2bambu/releases) y, antes de abrirlo, compara su SHA-256 como se explica en [Instalación](#instalación). Ejecútalo encima de la versión anterior; no hace falta desinstalar. Así la firma no se comprueba sola, por eso conviene actualizar desde la ventana. Así no se cierra nada por ti: antes de empezar, cierra por completo tus apps de IA, también el icono junto al reloj de Windows. Si algo sigue abierto, el instalador lo dice antes de cambiar nada.

Tus ajustes se conservan en los dos casos. Si hay un trabajo en curso, no se cierra ni se cambia nada: espera a que termine.

### Desinstalar

El desinstalador borra la carpeta del programa, `tools\cad\`, la entrada del PATH y las tres variables que creó el instalador. También quita las entradas de cad2bambu y la skill. Deja sin tocar una skill que hayas cambiado y cualquier archivo que no pudo leer, y te indica cuáles. Si hay un trabajo en curso o cad2bambu está abierto, primero te pide que esperes o que lo cierres.

No borra tus piezas. Sí borra tus ajustes, las holguras que probaste y la lista de últimas piezas que enseña la ventana. Deja `~/.cache/cad`, la carpeta de descargas de cad (hasta cerca de 1 GB), porque otra instalación de cad puede usarla; si no usas cad para nada más, puedes borrarla.

### Pedir ayuda

Abre un caso en [github.com/ernestodota2011/cad2bambu/issues](https://github.com/ernestodota2011/cad2bambu/issues) con la salida de `cad2bambu doctor`. Antes léela y borra los datos personales: muestra rutas de carpetas, que incluyen tu nombre de usuario de Windows.

## Idioma

El instalador pregunta si quieres español o inglés y guarda la elección en `%USERPROFILE%\.local\state\cad2bambu\config.json`, el archivo de ajustes que comparten la ventana y todas tus apps de IA. Para cambiarla después, usa los ajustes de la ventana o ejecuta `cad2bambu language es` o `cad2bambu language en`; sin valor, `cad2bambu language` muestra el idioma activo y de dónde sale. La variable `CAD2BAMBU_LANG=es` o `CAD2BAMBU_LANG=en` tiene prioridad sobre la elección guardada. Si no hay elección, cad2bambu usa español cuando Windows está en español y, si no, inglés. Después de cambiar el idioma, reinicia tu app de IA para que el servidor MCP lo tome.

## La ventana de cad2bambu

Ábrela desde el menú Inicio con **cad2bambu**. Tiene cuatro partes:

- **Conexiones.** Conecta, repara o desconecta Claude, ChatGPT/Codex y Antigravity. **Copiar datos de conexión** copia lo que necesita otra app compatible con MCP. No hay clave ni contraseña: tu app de IA ejecuta cad2bambu en esta PC. Después de un cambio, cierra la app de IA por completo y vuelve a abrirla.
- **Piezas.** Muestra las últimas piezas, con sus medidas, colores, tiempo y peso, y botones para abrir cada una en Bambu Studio, abrir su carpeta o verla de cerca. Arrastra por la regla de capas para ver el corte a cualquier altura. Solo salen las piezas creadas desde la versión 0.2.0.
- **Estado.** Comprueba lo que cad2bambu necesita en esta PC y ofrece **Reparar** en lo que falte.
- **Ajustes.** Filamentos que puedes cargar, idioma, apariencia (clara, oscura o como Windows) y avisos de Windows.

Tus apps de IA y los comandos funcionan igual con la ventana cerrada. La ventana dibuja con la tarjeta gráfica, a través de DirectX 11, y también funciona sin ella.

## Uso

### Conecta tu app de IA

| Familia | App o CLI | Dónde registra cad2bambu el servidor |
|---|---|---|
| Claude | Claude Desktop | `%USERPROFILE%\.claude.json` y `claude_desktop_config.json` (instalación estándar y MSIX) |
| Claude | Claude Code CLI | `%USERPROFILE%\.claude.json` |
| OpenAI | ChatGPT Desktop y Codex Desktop | `%USERPROFILE%\.codex\config.toml` |
| OpenAI | Codex CLI | `%USERPROFILE%\.codex\config.toml` |
| Google | Antigravity App y CLI `agy` | `%USERPROFILE%\.gemini\config\mcp_config.json` |

Después de instalar una app de IA nueva, abre la ventana de cad2bambu y pulsa **Conectar** en **Conexiones**. Desde una terminal sirven también `cad2bambu setup` y `cad2bambu register-mcp`, que solo conecta cad2bambu con las apps que encuentra.

### Comandos

| Comando | Qué hace |
|---|---|
| `cad2bambu doctor [--json]` | Revisa los seis requisitos, los componentes de cad, las apps de IA conectadas y las herramientas. Termina con código 0 si todo está listo y 1 si no. |
| `cad2bambu install [--yes] [--clients <apps>] [--no-notify]` | Revisa, instala lo que falte y registra el servidor MCP. `--yes` omite la confirmación. |
| `cad2bambu setup [--yes] [--clients <apps>] [--no-notify]` | Igual que `install`. El instalador lo ejecuta. |
| `cad2bambu install-clients <apps>` | Solo instala las apps de IA de la lista que falten, sin preguntar. No las conecta. La usa el instalador silencioso; `help` no la muestra. |
| `cad2bambu register-mcp [--exe <ruta>]` | Registra el servidor MCP en las apps de IA que detecta. |
| `cad2bambu build --script <archivo.py> --out <dir> [--name <nombre>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--expected-fit <D,P>]... [--expected-distance <N,N,mm>]... [--json]` | Ejecuta un script de build123d/cad, escribe las vistas PNG y revisa la cama. Con las medidas en milímetros y la cantidad de cuerpos separados que quieres, también rechaza una pieza que salió distinta. `--expected-fit 22.2,7` pide un agujero de 22,2 mm de diámetro y 7 mm de profundidad donde entra otra pieza; repítela por cada agujero. Con la forma delante pide otras: `hexagon:5.5,2.5` (entre caras, profundidad), `slot:12,4,3` y `rectangle:20,10,5` (largo, ancho, profundidad) y `d:6,5,10` (diámetro, ancho hasta la cara plana, profundidad). `peg:` delante pide una espiga. `--expected-distance 1,2,31` pide 31 mm entre el centro del primer encaje y el del segundo. Escribe el resultado en `validation.json`. |
| `cad2bambu convert --input <archivo.3mf> --out <dir> --colors <#RRGGBB,...> [--name <nombre>] [--layer-height <mm>] [--material <nombre>] [--strength <normal|strong>] [--json] [--no-notify]` | Empaqueta el `.3mf` como proyecto P2S y lo lamina. Rechaza un modelo cuyo `validation.json` dice que no pasó. |
| `cad2bambu filaments [N]` | Muestra cuántos filamentos puedes cargar, o guarda ese número (de 1 a 20) como `filament_slots` en `config.json`; por defecto, 8. Una conversión que pide más colores se entrega con un aviso, y una con más de 20 se rechaza. |
| `cad2bambu mcp [--no-notify]` | Inicia el servidor MCP por stdio. |
| `cad2bambu language [es\|en]` | Muestra el idioma activo y de dónde sale. Con `es` o `en`, guarda ese idioma en `config.json`. |
| `cad2bambu help`, `cad2bambu version` | Muestra la ayuda o la versión. |

`<apps>` es una lista separada por comas de: `claude-desktop`, `claude-cli`, `chatgpt-desktop`, `codex-cli`, `antigravity-desktop`, `agy-cli`. Por ejemplo, `cad2bambu setup --clients claude-desktop,codex-cli`.

Los colores se escriben como `#RRGGBB`, uno por filamento. Usa un color para una pieza de un color y dos o más para una pieza multicolor. Escribe cada color una sola vez: un color repetido se rechaza. El primer color es el filamento 1, el segundo es el filamento 2, y así sucesivamente.

`--layer-height` va de 0,08 a 0,28 mm. Sin esa opción, la capa es de 0,20 mm.

`--material` lamina con el perfil de Bambu Studio de ese material: Bambu PLA Basic, Bambu PLA Matte, Bambu PLA Silk+, Bambu PLA Tough+, Bambu PETG Basic, Bambu PETG HF, Bambu ABS, Bambu ASA, Bambu TPU for AMS, Bambu TPU 95A HF, Generic PLA, Generic PLA Silk, Generic PETG, Generic ABS, Generic ASA o Generic TPU. Toda la pieza usa el mismo. Para otra marca, usa el que empieza por `Generic`. Sin esa opción, usa Bambu PLA Basic. Bambu TPU 95A HF y Generic TPU no pasan por el AMS, así que solo admiten un color.

`--strength strong` refuerza una pieza que aguanta peso, golpes o tornillos: 6 paredes y 25 % de relleno, los valores del perfil «Strength» de Bambu Studio. Tarda más y gasta más filamento. Sin esa opción, la pieza lleva 2 paredes y 15 % de relleno. Desde una app de IA, di para qué es la pieza.

Con un solo AMS de 4 ranuras, ejecuta `cad2bambu filaments 4`. Desde una app de IA no hace falta: antes de tu primera pieza de varios colores te pregunta cuántos AMS tienes y lo guarda.

### Herramientas MCP

Cuando una app de IA se conecta, ve ocho herramientas:

- `check_environment`: revisa Windows, Bambu Studio y el perfil P2S.
- `build_parametric_model`: construye el modelo con cad, revisa la cama y devuelve las cuatro vistas como imágenes, para que la IA vea la pieza.
- `convert_to_bambu_p2s`: empaqueta un `.3mf` existente como proyecto P2S y lo lamina.
- `design_and_convert_p2s`: construye y valida el script y, solo si pasa y cabe en el volumen de impresión de 256 × 256 × 256 mm, genera el proyecto y el archivo laminado. Si la validación falla, devuelve los hallazgos sin laminar. Los dos casos incluyen las cuatro vistas. El modelo y su `validation.json` se guardan antes de laminar, así que no se pierden si el laminado falla o la app corta la espera.
- `inspect_logo`: lee el archivo PNG, JPG, WebP o SVG de un logo o un dibujo y devuelve su alto para el ancho que elijas, sus colores, cuántos cuerpos salen de cada uno y qué se pierde por ser más fino que 0,8 mm.
- `inspect_part`: abre una pieza que ya existe, en STL, 3MF o STEP, y devuelve su tamaño, sus cuerpos, sus agujeros con sus medidas y las cuatro vistas. Con eso la app puede agrandar un agujero, cortarla, añadirle algo o cambiarle la escala.
- `make_fit_test`: hace una placa pequeña con cinco huecos, o espigas, numerados para un objeto real, como un rodamiento, un imán o un eje. Cada número es 0,1 mm más holgado que el anterior.
- `save_fit_result`: guarda qué número dice la persona que le sirvió y cómo entra. `check_environment` lo recuerda en las piezas siguientes.

Las herramientas que construyen un modelo no reemplazan una pieza que ya está lista para imprimir: una corrección va con otro nombre, como `caja-v2`, y la anterior queda intacta. `convert_to_bambu_p2s` tampoco lo hace si le das otro archivo; con el modelo de esa misma pieza la lamina de nuevo. Los comandos `build` y `convert` sí la reemplazan.

Las vistas forman parte de la respuesta a tu app de IA, así que llegan a su servicio de IA igual que el resto del chat. Si son demasiado grandes para una sola respuesta, o un archivo no se puede leer, la respuesta da la ruta de cada vista que falta.

## Cómo imprimir

1. Abre `<nombre>.gcode.3mf` en Bambu Studio, o pulsa **Abrir en Bambu Studio** en la ventana de cad2bambu. Si otra persona imprime por ti, dale ese archivo.
2. Comprueba la impresora (Bambu Lab P2S, boquilla de 0,4 mm), la placa (Textured PEI Plate) y que el material sea el que vas a usar.
3. Pulsa **Imprimir placa**. Ya está laminado.

Bambu Studio pone soportes debajo de lo que no se sostiene. Si la pieza los lleva, un aviso lo dice: quítalos con cuidado al terminar.

Una pieza larga tiende a levantarse por las esquinas al enfriarse. Si apoya más de 200 mm en diagonal (100 mm en ABS o ASA), cad2bambu le pone alrededor un borde de una capa que la sujeta a la placa, y un aviso lo dice: arráncalo a mano cuando se enfríe. Al TPU no se lo pone. Si el borde no cabe en la placa, la pieza sale sin él y un aviso lo dice.

El resumen dice también qué preparar para cada material: cerrar la puerta y la tapa con ABS o ASA, secar el PETG o el TPU si la bobina lleva tiempo abierta, y usar el portabobinas exterior con el TPU que no pasa por el AMS.

Para cambiar algo, como el relleno o la posición, abre el proyecto `<nombre>.3mf`, haz el cambio y pulsa **Laminar placa**. Para imprimir con otro material, pide que la pieza se lamine con ese.

Los filamentos se numeran en el orden de tus colores, y el resumen dice en qué ranura del AMS cargar cada uno. Si los tienes en otras, elígelas en Bambu Studio al enviar la impresión.

## Prueba de encaje

Un imán, un rodamiento o un eje entra o no entra por una o dos décimas de milímetro, y eso depende de tu filamento y de tu impresora. Con una prueba lo sabes antes de imprimir la pieza entera.

1. Pídesela a tu app de IA: «hazme una prueba de encaje para un rodamiento de 22 mm en PETG». Mide el objeto real con un calibre.
2. Imprime la placa. Lleva cinco huecos con su número grabado, cada uno 0,1 mm más holgado que el anterior. Si es tu pieza la que entra en el objeto, lleva cinco espigas.
3. Mete el objeto por la cara de los números, del 5 al 1 y sin forzar. Sale empujando desde abajo.
4. Dile a la app cuál entra y cómo: «el 2 a presión y el 3 a mano».

cad2bambu guarda esa holgura con su material. Tu app la usa en las piezas siguientes y te lo dice, también en un chat nuevo. Si no entra en ninguno, o queda flojo en todos, pide otra prueba más holgada o más apretada.

- Usa el mismo filamento, la misma altura de capa y la misma resistencia que tendrá la pieza.
- Sirve para objetos de 1 a unos 75 mm, redondos, hexagonales, rectangulares, con forma de ranura o de D. No sirve para roscas.
- El hueco se prueba de pie, como sale en la placa. Uno tumbado en la pieza puede quedar distinto.
- Las holguras se guardan en `%USERPROFILE%\.local\state\cad2bambu\fits.json`, para que las vean todas tus apps de IA. Actualizar las conserva y desinstalar las borra. No salen de tu PC, salvo en la respuesta a tu app de IA.

## Protección contra piezas incompletas

cad2bambu revisa una pieza de tres formas mientras la construye.

Primero, vigila cada unión y cada corte del script de build123d (las operaciones `+` y `-`). Si una operación deja un volumen imposible, por ejemplo material que desaparece, una superficie rota, o no se hizo, cad2bambu la repite de otra manera. Si tampoco sale bien, la construcción se detiene. El error indica la línea del script que hizo la operación.

Segundo, compara la malla con el tamaño y la cantidad de cuerpos que pediste. El tamaño va en milímetros. En la CLI usa `--expected-size` y `--expected-bodies` con `build`; ahí son opcionales. En las herramientas MCP `build_parametric_model` y `design_and_convert_p2s` son obligatorios. La tolerancia se calcula para cada lado: 0,5 mm más 0,5 % del lado medio, y nunca más del 20 % de ese lado. Cada lado esperado debe ser mayor que 0 y de 1000 mm como máximo.

Tercero, mide los agujeros donde entra otra pieza, como el alojamiento de un rodamiento, un imán o una tuerca, y las espigas que entran en otra. Pueden ser redondos, hexagonales, rectangulares, con forma de ranura o de D. Compara sus medidas con las que pediste y rechaza la pieza si alguna se aparta más de 0,02 mm. La profundidad es la de la pared recta, sin chaflanes. También compara las distancias de centro a centro que pidas entre ellos, con 0,05 mm de margen. En la CLI usa `--expected-fit` y `--expected-distance`. En las herramientas MCP `expected_fits` es obligatorio, con una lista vacía si no hay encajes, y `expected_distances` es opcional.

Al convertir el archivo, cad2bambu también revisa esto:

- **Piezas en el aire.** Una pieza suelta que no apoya en la cama ni toca otra que sí apoye, directamente o a través de otras, se imprimiría sin nada debajo. La conversión falla y la nombra. La revisión compara las cajas que rodean a cada pieza.
- **El resultado registrado.** `convert` lee el `validation.json` que está junto al `.3mf`. Si dice que ese mismo archivo no pasó, no lo lamina. Si pasó, agrega sus hallazgos a los avisos. Un `.3mf` sin ese registro se convierte igual, con un aviso. Si el registro está dañado, el archivo se convierte y un aviso lo dice.

- **Colores que faltan.** Si nada se imprime en uno de los colores que pediste, no hay entrega: el error dice cuál falta.
- **Agujeros con encaje.** En una pieza con encajes medidos, el proyecto `.3mf` lleva activada la compensación automática de círculos de Bambu Studio, que corrige los agujeros redondos verticales de hasta 50 mm. El `.gcode.3mf` ya sale con ella.
- **Imanes y tuercas por dentro.** Si un encaje pedido queda cerrado por todos lados, la impresora se detiene sola justo antes de taparlo para que metas el imán o la tuerca, y pulsas Continuar en su pantalla. El resultado dice a qué altura para. Ese hueco se imprime sin soportes, que dentro no se podrían quitar. Un hueco tumbado y cerrado se rechaza, porque ahí no se puede meter nada. cad2bambu comprueba que la pausa esté en el `.gcode.3mf`; la holgura que necesita tu imán depende de tu impresora, así que prueba antes con una pieza pequeña.

Límites:

- Las intersecciones, los cortes por plano (split) y el uso directo de OCP solo los cubre la comparación de medidas.
- Los cuerpos que solo se tocan pueden contarse como uno.
- Las roscas, los asientos curvos o cónicos y los ángulos quedan sin medir. En una pieza con más de 1500 caras planas solo se miden los agujeros redondos.
- Se mide el modelo, no la pieza impresa. El encaje real depende también del material y de la impresora.
- Un script que guarda su propio `.3mf` no deja geometría exacta: con encajes pedidos, la pieza se rechaza. Tampoco recibe la malla fina, de 0,02 mm, con la que se exporta el resto.
- `convert` no repite la comparación de medidas, cuerpos y encajes. Eso ocurre al construir el modelo.
- Revisa siempre las vistas.

## Vistas con medidas y letras

Las vistas de frente, de la derecha y de arriba llevan el tamaño de la pieza y una letra en cada agujero y en cada espiga, con sus medidas reales. Los iguales comparten letra y se numeran: A1, A2, A3. El resultado repite la lista con el centro de cada uno.

Con eso puedes corregir hablando: «haz B 2 mm más ancho» o «mueve A2 5 mm a la izquierda». Las letras se reparten de nuevo en cada construcción, así que usa siempre las de la última vista.

Hay hasta 12 letras por pieza, y de más de 12 agujeros iguales solo se marca uno. La vista inclinada, la que enseña la ventana, va sin medidas.

## Carpeta de salida de cada trabajo

Cada trabajo escribe en su propia carpeta, `<salida>/<nombre>/`. El nombre debe ser sencillo:

- Hasta 80 caracteres.
- Sin `< > : " / \ | ? *`, sin caracteres de control y sin `..`.
- Sin empezar con `-`, sin espacios al inicio o al final, y sin terminar en punto.
- Sin ser un nombre reservado de Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, `CONIN$`, `CONOUT$`).

La ruta completa de esa carpeta puede tener hasta 221 caracteres, o menos si el nombre pasa de 5. Solo un trabajo a la vez puede usarla: un segundo trabajo falla enseguida.

Archivos de la carpeta:

| Archivo | Para qué sirve |
|---|---|
| `<nombre>.cad.3mf` | El 3MF genérico que produce cad: la fuente del modelo. Se guarda aparte del proyecto para que el proyecto nunca sobrescriba su fuente. `build` lo escribe. `convert` lo copia cuando la entrada está fuera de la carpeta. |
| `validation.json` | El resultado de revisar el modelo: si pasó y sus hallazgos. `build` lo escribe. `convert` lo copia junto con el modelo cuando la entrada viene de otra carpeta que lo tiene. |
| `<nombre>.py` | El script, cuando tu app de IA envió el código como texto. |
| `<nombre>.png` | Vista previa. Una vista isométrica desde `build`, o una vista de la placa tomada del proyecto cuando no existe. |
| `<nombre>.front.png`, `<nombre>.right.png`, `<nombre>.top.png` | Vistas extra de `build`, con medidas y letras. Existen solo cuando `build` las generó. |
| `<nombre>.3mf` | El proyecto editable para Bambu Studio: el perfil P2S, la placa, los filamentos y los soportes permitidos. |
| `<nombre>.gcode.3mf` | El archivo listo para imprimir, con tiempo y uso de filamento. No lleva el modelo editable, para que Bambu Studio lo abra listo; para editar la pieza, abre el `.3mf`. |
| `manifest.json` | Descripción del trabajo. Ver la siguiente sección. |

El script se ejecuta en una carpeta temporal de preparación, dentro de la carpeta del trabajo, que se borra al final. Los demás archivos que el script escriba ahí también se entregan, salvo los que usen el nombre de un archivo del trabajo.

Un trabajo entrega sus archivos juntos, al final. Si la construcción o la conversión se detiene con un error, o si cancelas, no se guarda nada nuevo y los archivos anteriores siguen completos. Hay una excepción: en `design_and_convert_p2s`, cuando el modelo se construyó y solo falla el laminado, se guarda el modelo nuevo con su `validation.json`.

Un modelo nuevo reemplaza al anterior: se quitan el proyecto, el laminado, el manifiesto y las vistas anteriores. Esto pasa también cuando el modelo nuevo no pasa la revisión, porque se guarda igual, con sus vistas y `validation.json`.

El manifiesto es el último archivo en llegar. Una carpeta sin `manifest.json` no tiene una conversión terminada. La carpeta se puede mover o subir tal cual, porque cada archivo está nombrado en relación con ella.

## manifest.json

Este es un ejemplo real con dos colores (un trabajo llamado `f-02`, con dos piezas pequeñas). Los avisos salen en el idioma que elegiste.

```json
{
  "schema_version": 1,
  "job_id": "0939a563-d2c6-4afa-bc42-e7d609f269f2",
  "job_name": "f-02",
  "printer": {
    "model_name": "Bambu Lab P2S",
    "nozzle_mm": 0.4,
    "plate_name": "Textured PEI Plate",
    "process_profile_name": "0.20mm Standard @BBL P2S"
  },
  "filament_colors": ["#E6194B", "#3CB44B"],
  "is_multicolor": true,
  "object_names": ["c00", "c01"],
  "bounds_mm": [28.0, 10.0, 2.6],
  "summary": {
    "estimated_seconds": 1871,
    "total_weight_grams": 8.02,
    "filament_changes": 13,
    "filaments": [
      {
        "filament_id": 1,
        "filament_type": "PLA",
        "hex_color": "#E6194B",
        "used_grams": 3.3,
        "used_meters": 1.09
      },
      {
        "filament_id": 2,
        "filament_type": "PLA",
        "hex_color": "#3CB44B",
        "used_grams": 4.72,
        "used_meters": 1.56
      }
    ],
    "warnings": [
      "2 colores y 13 cambios de filamento: al enviar la impresión, comprueba que cada color salga de la ranura del AMS donde lo cargaste. De los 8.0 g, 7.5 g se gastan en cambiar de color. Cada capa con dos colores es un cambio: si un color llega más hondo de lo que se ve, déjalo en 1 mm de fondo y gastarás menos plástico y tiempo.",
      "Laminado para Bambu PLA Basic. Para imprimir con otro material, pide que se lamine con ese."
    ],
    "printer_model_id": "N7",
    "filament_maps": "1 1"
  },
  "files": {
    "source_3mf": "f-02.cad.3mf",
    "project_3mf": "f-02.3mf",
    "sliced_gcode_3mf": "f-02.gcode.3mf",
    "preview_png": "f-02.png",
    "extra_views": ["f-02.front.png", "f-02.right.png", "f-02.top.png"]
  }
}
```

- `job_id` identifica el trabajo. La CLI y las herramientas MCP no lo reciben, así que cada conversión obtiene un UUID v4 nuevo.
- `files` nombra los archivos en relación con la carpeta del trabajo. El manifiesto no contiene rutas absolutas.
- `summary.filaments` indica los gramos y metros usados por cada filamento.
- `summary.warnings` reúne los avisos de Bambu Studio y los propios de cad2bambu.
- `printer_model_id` es el código de la impresora: `N7` para la P2S.
- `filament_maps` tiene una entrada por filamento: la boquilla que usa. La P2S tiene una sola boquilla, así que todas las entradas son `1`.
- `schema_version` es `1`.

## Proyecto de Bambu: mapas de filamento

En un proyecto multicolor, `filament_map` y `filament_map_2` se escriben como listas de texto, por ejemplo `["1","2"]`, no como números. Bambu Studio se cierra cuando esas claves contienen números JSON, así que cad2bambu las escribe como texto.

## Avisos de Windows

cad2bambu muestra avisos nativos de Windows (notificaciones emergentes) solo en estos casos:

- **Pieza lista.** Después de un `convert`, `convert_to_bambu_p2s` o `design_and_convert_p2s` correctos. Su título depende del idioma: «Tu pieza está lista» en español y «Your part is ready» en inglés. El texto indica el nombre del trabajo. `build` no avisa.
- **Instalación.** Si un paso falla, el aviso indica el componente, o dice que la instalación no terminó. Si al terminar setup siguen faltando requisitos, el aviso los enumera.

El aviso sale a nombre de «Windows PowerShell», porque cad2bambu usa el PowerShell del sistema para mostrarlo. El aviso es local: un proceso de PowerShell oculto y de corta duración lo muestra, y cad2bambu no envía telemetría. Si no se puede mostrar el aviso, el error va a stderr y el resultado del trabajo no cambia.

Para apagar los avisos:

- Desmarca **Avisos** en los ajustes de la ventana: apaga el de pieza lista.
- Agrega `--no-notify` a `install`, `setup`, `convert` o `mcp`.
- Define `CAD2BAMBU_NO_NOTIFY=1` (solo cuenta el valor `1`) para todos los comandos.

La entrada MCP que escribe `register-mcp` ejecuta `cad2bambu mcp` sin opciones. Para silenciar el servidor MCP, usa los ajustes de la ventana o define `CAD2BAMBU_NO_NOTIFY=1` en el entorno de la app de IA.

## Variables de entorno

| Variable | Uso |
|---|---|
| `CAD2BAMBU_CAD_EXE` | Ruta completa a `cad.exe`, que debe ser la versión 0.11.30. Si está definida y el archivo no existe, o es otra versión, cad2bambu falla; no usa la copia detectada. |
| `CAD2BAMBU_BAMBU_EXE` | Ruta completa al ejecutable de Bambu Studio. Por defecto lo busca en `Program Files\Bambu Studio` y en `%LOCALAPPDATA%\Programs\Bambu Studio`. |
| `CAD2BAMBU_BAMBU_PROFILES_DIR` | La carpeta `profiles\BBL` con los perfiles P2S. Por defecto es `resources\profiles\BBL` junto al ejecutable de Bambu Studio. |
| `UV_INSTALL_DIR`, `UV_PYTHON_INSTALL_DIR`, `UV_TOOL_DIR`, `UV_CACHE_DIR`, `UV_TOOL_BIN_DIR` | Carpetas de uv. cad2bambu se las pasa a `cad`. Si no están definidas, usa las carpetas `.uv-tools`, `.uv-cache`, `.uv-python` y `.bin` junto a `cad.exe`. `UV_INSTALL_DIR` toma por defecto la carpeta `bin` que contiene `uv.exe`. |
| `CAD2BAMBU_NO_NOTIFY=1` | Apaga los avisos de Windows. |
| `CAD2BAMBU_LANG=es` o `en` | Define el idioma. Tiene prioridad sobre la elección guardada. |

El instalador y setup también definen `CAD_TELEMETRY`, `CAD_UPDATE_CHECK` y `DO_NOT_TRACK` para cad, si todavía no existen; ver [Qué hace setup en tu PC](#qué-hace-setup-en-tu-pc).

## Límites conocidos

- **Logos de colores lisos.** Cada tono del logo pasa al filamento más parecido. Una foto o un degradado se reduce a pocos colores lisos. Un fondo liso no se imprime, salvo que lo pidas. En un SVG, el texto tiene que estar convertido en trazos; si no, guárdalo como PNG. Pegar la imagen en el chat no basta: da la ruta del archivo.
- **Piezas de otra persona.** Un STEP se modifica como si la pieza fuera tuya. Un STL o un 3MF solo tiene triángulos: se puede cortar, perforar, unir y escalar, y se miden sus agujeros redondos, pero no cambiar el radio de una curva. Admite hasta 60 000 triángulos, y una pieza cerca del tope tarda unos tres minutos. Sus colores no se conservan: dile a la app cuáles quieres. Si la malla está rota o pesa demasiado, el error explica cómo arreglarla en Bambu Studio.
- **Los scripts se ejecutan con tus permisos de Windows.** La protección contra piezas incompletas detecta errores; no contiene un script malicioso. Ejecuta solo scripts en los que confíes. Las dos herramientas que ejecutan un script lo declaran así, y tu app de IA puede pedirte permiso cada vez que las usa. Codex lo hace, según cómo tengas sus permisos.
- **Sin rutas de red.** Las herramientas de la app de IA rechazan las que empiezan por `\\servidor`: con solo abrirlas, Windows le manda a ese servidor una prueba de tu contraseña. Copia el archivo a tu PC. Una unidad de red con letra, como `Z:`, sí vale. Los comandos de la terminal no lo comprueban, y un script puede abrir la ruta que quiera.
- **Un extrusor por pieza.** Cada pieza usa un filamento, el que coincide con su color. No hay colores por cara. Si pides 2 o más colores, una pieza con un color que no pediste, o a la que el script no le dio ninguno, se rechaza. Solo en un `.3mf` de otro origen que no guarda colores se reparten por orden, con un aviso.
- **Una sola placa.** Las piezas conservan la posición que tienen en el diseño, una respecto a otra. Si el conjunto entero empieza por encima de la cama, baja hasta apoyarse. Por eso el diseño entero debe caber en una placa de la P2S (256 × 256 × 256 mm). Con 2 o más colores, la torre de purga también ocupa sitio. Si algo no cabe, `build` lo rechaza y `convert` no lo lamina. Un `.3mf` de otro origen, sin `validation.json`, lo acomoda el laminador: puede girarlo o bajarlo a la cama, y un aviso lo dice.
- **Los cambios de color gastan plástico.** Cada capa con dos colores es un cambio, y el resultado dice cuántos gramos se van en ellos. Gasta menos un color que solo tiene el fondo que se ve. En una placa de 60 × 40 × 10 mm, una franja que la atraviesa entera lleva el laminado a 40 g y 1 h 49 min; con 0,6 mm de fondo se queda en 13 g y 27 min.
- **Sin conexión con la impresora.** cad2bambu no envía nada a la impresora. No usa LAN, MQTT, FTP, Bambu Cloud ni MakerWorld. Enviar los archivos a la impresora depende de ti.
- **Solo la P2S.** El perfil es el de la Bambu Lab P2S con boquilla de 0,4 mm. Solo se admite Windows 10/11 x64.
- **Un material por pieza.** Todos los colores de una pieza usan el mismo material.
- **Sin pruebas físicas.** Este repositorio no tiene pruebas contra una P2S real.
- **La desinstalación deja algunas cosas.** Conserva `~/.cache/cad`, cualquier skill que hayas cambiado y cualquier archivo que no pudo leer. Ver [Desinstalar](#desinstalar).

## Para desarrolladores

Requisitos: el toolchain de Rust fijado en `rust-toolchain.toml`, y para el instalador, Inno Setup 7 y Bambu Studio instalado.

- `cargo xtask check`: revisa las reglas del repositorio (archivos obligatorios, versiones de dependencias y comentarios) y luego ejecuta `cargo fmt --check`, `cargo clippy --workspace --all-targets` y `cargo test --workspace`.
- `cargo xtask dist`: ejecuta `check` y luego compila `cad2bambu.exe` y `cad2bambu-panel.exe` en modo release con el runtime de C estático, en `dist\`, sustituyendo las rutas locales por nombres fijos, y genera `dist\THIRD_PARTY_LICENSES.txt`. Falla si un binario aún necesita `VCRUNTIME140.dll`, si contiene tu carpeta de usuario, tu nombre de usuario o la ruta del repositorio, o si una crate enlazada no trae el texto de su licencia.
- `cargo xtask installer`: ejecuta `dist`, luego las pruebas con `cad` y Bambu Studio de verdad, y después las de instalación, actualización y desinstalación en carpetas temporales. Solo si pasan compila `installer\cad2bambu.iss` con Inno Setup 7, en `dist\installer\cad2bambu-setup-0.7.0-x64.exe`. `cargo xtask installer --fast` usa una compresión más rápida.
- `cargo xtask sign`: firma ese instalador con [minisign](https://jedisct1.github.io/minisign/) 2 y deja al lado `cad2bambu-setup-0.7.0-x64.exe.minisig`. Falla si la firma no corresponde a `installer\cad2bambu.pub`, la clave que lleva la ventana. Los dos archivos se publican juntos: sin el segundo, la ventana no instala esa versión. Necesita `CAD2BAMBU_MINISIGN_EXE` y `CAD2BAMBU_SIGNING_KEY`, las rutas de `minisign.exe` y de la clave privada, que nunca se guarda en el repositorio.

`cargo xtask installer` necesita estas variables:

- `CAD2BAMBU_UV_EXE`: ruta a `uv.exe` 0.14.0. La tarea comprueba su versión con `uv --version`.
- `CAD2BAMBU_CAD_EXE`: ruta a `cad.exe` 0.11.30, para las pruebas reales. La tarea comprueba su versión.
- `CAD2BAMBU_ISCC`: ruta opcional a `ISCC.exe`. Si no se define, la tarea busca en `%LOCALAPPDATA%\Programs\Inno Setup 7`, `Program Files` y `Program Files (x86)`.

La salida de compilación va a la carpeta `target/` habitual de cargo. Define `CARGO_TARGET_DIR` para usar otra.

## Licencias

- **cad2bambu:** MIT. Ver [LICENSE](../LICENSE).
- **text-to-cad (`cad` 0.11.30):** MIT, de Thompson Labs LLC. Se ejecuta como programa externo de línea de comandos.
- **uv 0.14.0:** MIT o Apache-2.0, de Astral Software Inc. y OpenAI. Se incluye sin modificar en `bin\`.
- **Bibliotecas Rust:** enlazadas en `cad2bambu.exe` y `cad2bambu-panel.exe`. Sus textos de licencia están en `THIRD_PARTY_LICENSES.txt`, junto a ellos.
- **Bambu Studio:** no se incluye. Instálalo tú, o deja que setup lo instale con winget después de tu confirmación.

Ver [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) para los avisos completos.

cad2bambu es un proyecto independiente. No está afiliado, respaldado ni patrocinado por Bambu Lab, Anthropic, OpenAI ni Google.
