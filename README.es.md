[English](README.md) · **Español**

# cad2bambu

**Describe una pieza con tus palabras y recibe el archivo para imprimirla en 3D.**

Le escribes a Claude, ChatGPT/Codex o Antigravity algo como «hazme una caja con tapa», y cad2bambu te entrega el archivo que se abre en Bambu Studio, preparado para la impresora Bambu Lab P2S. No tienes que saber diseñar en 3D ni programar.

[![Descargar para Windows](docs/assets/descargar.svg)](https://github.com/ernestodota2011/cad2bambu/releases/download/v0.1.1/cad2bambu-setup-0.1.1-x64.exe)

Versión 0.1.1 · Windows 10 u 11 de 64 bits · unos 160 MB · gratis

![Una caja azul y su tapa naranja sobre la placa de la impresora](docs/assets/box-with-lid.png)

## Qué necesitas

- Una PC con Windows 10 u 11 y 2,5 GB libres.
- Una cuenta en una de estas apps de IA: Claude, ChatGPT/Codex o Antigravity.
- Una impresora Bambu Lab P2S, tuya o de quien vaya a imprimir la pieza.

Si te falta Bambu Studio, la instalación te ofrece ponerlo.

## Instálalo

1. **Descárgalo** con el botón verde de arriba. El archivo queda en tu carpeta Descargas.
2. **Ábrelo** con doble clic. Si Windows muestra «Windows protegió su PC», pulsa **Más información** y luego **Ejecutar de todas formas**. Sale porque el programa todavía no tiene firma digital. Descárgalo solo desde esta página.
3. **Sigue los pasos** y, en la última pantalla, deja marcada la casilla para instalar lo que falte y conectar tus apps de IA.
4. **Se abre una ventana negra con texto.** Es normal. Te dice qué falta y te pregunta si quieres instalarlo: escribe `s` y pulsa Enter. Puede tardar varios minutos.
5. **Cierra tu app de IA por completo**, también el icono junto al reloj de Windows, y vuelve a abrirla.

## Pide tu primera pieza

Copia este mensaje en tu app de IA y cámbialo a tu gusto:

> Usa cad2bambu para hacerme una caja de 80 × 60 × 30 mm con tapa. La caja azul y la tapa naranja. Guárdala en mi carpeta Documentos, dentro de «Piezas 3D».

La primera vez tarda más. Al terminar, Windows te avisa y tu app de IA te dice dónde quedó.

## Imprímela

1. Abre en Bambu Studio el archivo que termina en `.3mf`, no el que termina en `.gcode.3mf`.
2. Revisa la impresora, la placa, el material, los colores y si la pieza necesita soportes.
3. Pulsa **Laminar placa** y después **Imprimir placa**.

> **Importante:** revisa siempre la pieza antes de imprimir. Esta versión se comprobó en los programas de impresión, pero todavía no con una impresión real.

## Preguntas frecuentes

**¿Me pide claves o datos de la impresora?** No. No se conecta a tu impresora ni pide contraseñas. Tú decides cuándo imprimir.

**¿Es gratis?** cad2bambu, sí. Tu app de IA puede tener sus propios límites o costos.

**Mi app de IA no encuentra cad2bambu.** Ciérrala por completo y ábrela de nuevo. Si sigue igual, ejecuta otra vez el instalador y deja marcada la casilla del final.

**¿Cómo lo actualizo?** Descarga la versión nueva desde aquí y ábrela. No hace falta desinstalar la anterior.

**¿Cómo lo quito?** En Windows: Configuración → Aplicaciones → cad2bambu → Desinstalar.

**Tengo otro problema.** [Cuéntanoslo aquí](https://github.com/ernestodota2011/cad2bambu/issues). Necesitas una cuenta gratuita de GitHub.

## Más información

- [Manual completo](docs/manual.es.md): todas las opciones, los límites y la información para desarrolladores.
- [Todas las versiones](https://github.com/ernestodota2011/cad2bambu/releases) y qué cambió en cada una.
- [Licencia MIT](LICENSE) y [avisos de los programas de terceros](THIRD_PARTY_NOTICES.md).

cad2bambu es un proyecto independiente. No está afiliado, respaldado ni patrocinado por Bambu Lab, Anthropic, OpenAI ni Google.
