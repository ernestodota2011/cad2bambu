[English](README.md) · **Español**

# cad2bambu

**Describe una pieza con tus palabras y recibe el archivo para imprimirla en 3D.**

Le escribes a Claude, ChatGPT/Codex o Antigravity algo como «hazme una caja con tapa», y cad2bambu te entrega el archivo listo para imprimir en la Bambu Lab P2S, de uno o de varios colores. No tienes que saber diseñar en 3D ni programar.

[![Descargar para Windows](docs/assets/descargar.svg)](https://github.com/ernestodota2011/cad2bambu/releases/download/v0.7.0/cad2bambu-setup-0.7.0-x64.exe)

Versión 0.7.0 · Windows 10 u 11 de 64 bits · unos 19 MB · gratis

![Una caja azul y su tapa naranja sobre la placa de la impresora](docs/assets/box-with-lid.png)

## Qué necesitas

- Una PC con Windows 10 u 11 y 2,5 GB libres.
- Una cuenta en una de estas apps de IA: Claude, ChatGPT/Codex o Antigravity.
- Una impresora Bambu Lab P2S, tuya o de quien vaya a imprimir la pieza.

Si te falta Bambu Studio, la instalación te ofrece ponerlo.

## Instálalo

1. **Descárgalo** con el botón verde de arriba. El archivo queda en tu carpeta Descargas.
2. **Ábrelo** con doble clic. Si Windows muestra «Windows protegió su PC», pulsa **Más información** y luego **Ejecutar de todas formas**. Sale porque el instalador todavía no lleva la firma que busca Windows. Descárgalo solo desde esta página.
3. **Sigue los pasos.** En la última pantalla deja marcadas las dos casillas, **Verificar requisitos, instalar lo que falte y conectar tus aplicaciones de IA** y **Abrir cad2bambu**, y pulsa **Finalizar**.
4. **Se abre una ventana negra con texto.** Es normal. Te dice qué falta y te pregunta si quieres instalarlo: escribe `s` y pulsa Enter. Puede tardar varios minutos. Cuando termine, pulsa una tecla para cerrarla: se abre la ventana de cad2bambu.

   Si en un paso anterior marcaste una app de IA para instalarla, la ventana negra sale antes, durante la instalación, y en la última pantalla solo está **Abrir cad2bambu**.
5. **Cierra tu app de IA por completo**, también el icono junto al reloj de Windows, y vuelve a abrirla.

## Pide tu primera pieza

Copia este mensaje en tu app de IA y cámbialo a tu gusto:

> Usa cad2bambu para hacerme una caja de 80 × 60 × 30 mm con tapa. La caja azul y la tapa naranja, en PLA. Guárdala en mi carpeta Documentos, dentro de «Piezas 3D».

También puede llevar tu logo. Dile dónde está el archivo, en PNG, JPG o SVG:

> Usa cad2bambu para hacerme una placa de 80 × 50 mm con mi logo en sus colores. El archivo es `C:\Users\Ana\Pictures\logo.png`.

Si algo tiene que entrar en la pieza, pide antes una prueba pequeña para saber cuánta holgura necesita:

> Usa cad2bambu para hacerme una prueba de encaje de un rodamiento de 22 mm de diámetro y 7 mm de alto, en PETG.

Si ya tienes una pieza en STL, 3MF o STEP, puedes pedir un cambio:

> Usa cad2bambu para agrandar a 8 mm los dos agujeros de esta pieza: `C:\Users\Ana\Downloads\soporte.stl`. La quiero en negro, en PETG.

La primera vez tarda más. Al terminar, Windows te avisa y tu app de IA te dice dónde quedó.

## La ventana de cad2bambu

Búscala en el menú Inicio como **cad2bambu**. Desde ahí conectas tus apps de IA, ves tus últimas piezas, compruebas que todo esté en orden y eliges el idioma.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/window-conexiones-oscuro.png">
  <img alt="Ventana de cad2bambu con Claude y ChatGPT conectadas, y un botón para conectar Antigravity" src="docs/assets/window-conexiones-claro.png">
</picture>

Tus últimas piezas, con su tamaño y sus colores:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/window-piezas-oscuro.png">
  <img alt="Ventana de cad2bambu con una caja azul y su tapa naranja, y botones para abrirla en Bambu Studio o abrir su carpeta" src="docs/assets/window-piezas-claro.png">
</picture>

## Imprímela

1. En la ventana de cad2bambu, abre **Piezas** y pulsa **Abrir en Bambu Studio**. También puedes abrir el archivo que termina en `.gcode.3mf`.
2. Comprueba que el material y los colores sean los que cargaste en la impresora.
3. Pulsa **Imprimir placa**. No hace falta laminar: ya viene hecho, con soportes si la pieza los necesita.

Si otra persona imprime por ti, envíale el archivo `.gcode.3mf`.

> **Importante:** revisa siempre la pieza antes de imprimir. Esta versión se comprobó en los programas de impresión, pero todavía no con una impresión real.

## Preguntas frecuentes

**¿Me pide claves o datos de la impresora?** No. No se conecta a tu impresora ni pide contraseñas. Tú decides cuándo imprimir.

**¿Es gratis?** cad2bambu, sí. Tu app de IA puede tener sus propios límites o costos.

**Mi app de IA no encuentra cad2bambu.** Abre la ventana de cad2bambu y, en **Conexiones**, pulsa **Conectar** en tu app (o **Reparar**, si es el botón que sale). Después cierra tu app de IA por completo, también el icono junto al reloj, y ábrela de nuevo. Si sigue igual, ejecuta otra vez el instalador y deja marcadas las casillas de la última pantalla.

**¿Cómo lo actualizo?** Abre la ventana de cad2bambu. Si hay una versión nueva, te lo dice: pulsa **Actualizar** y después **Instalar ahora**. La ventana revisa antes que lleve nuestra firma. Actualiza siempre desde ahí: si la descargas desde aquí y la abres, esa comprobación no se hace. Si la ventana te avisa de que una versión no lleva nuestra firma, no la descargues tampoco desde aquí y [cuéntanoslo](https://github.com/ernestodota2011/cad2bambu/issues). No hace falta desinstalar la anterior.

**¿Cómo lo quito?** En Windows: Configuración → Aplicaciones → cad2bambu → Desinstalar.

**Tengo otro problema.** [Cuéntanoslo aquí](https://github.com/ernestodota2011/cad2bambu/issues). Necesitas una cuenta gratuita de GitHub.

## Más información

- [Manual completo](docs/manual.es.md): todas las opciones, los límites y la información para desarrolladores.
- [Todas las versiones](https://github.com/ernestodota2011/cad2bambu/releases) y qué cambió en cada una.
- [Licencia MIT](LICENSE) y [avisos de los programas de terceros](THIRD_PARTY_NOTICES.md).

cad2bambu es un proyecto independiente. No está afiliado, respaldado ni patrocinado por Bambu Lab, Anthropic, OpenAI ni Google.
