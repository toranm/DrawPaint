# DrawPaint

App de dibujo y pintura digital open source, escrita en Rust, para Windows y Linux. Su flujo de trabajo está inspirado en las apps de ilustración para tableta: pinceles sensibles a la presión, capas, reglas, estabilizador y timelapse.

> **Estado: fase 3 del plan implementada (v0.3), pendiente de probar con tableta.** Ya se puede hacer un dibujo completo, guardarlo y reabrirlo, pero faltan herramientas (texto, PSD, máscaras de capa…). El camino hasta la 1.0 está en [docs/PLAN.md](docs/PLAN.md).

## Qué hay ahora

- **Pinceles**: pluma, lápiz, aerógrafo, rotulador, borrador, difumino, desenfoque, carboncillo, pincel seco, esponja y caligrafía.
- **Editor de pinceles**: forma de la punta (redonda, cuadrada o con textura), redondez, ángulo, giro con el trazo, espaciado, variación al azar de giro, tamaño y dispersión, respuesta a la presión y textura de papel. Cualquier imagen sirve como punta o como papel. Los pinceles propios se guardan con nombre y se comparten como archivos `.dpbrush`.
- **Reglas**: líneas paralelas, puntos de fuga, círculos y elipses, hasta cuatro a la vez, con ajustes de **perspectiva** de 1, 2 y 3 puntos de fuga. **Simetría**: espejo, espejo doble, rotación y caleidoscopio. Sus tiradores se mueven sobre el lienzo.
- **Formas**: línea, rectángulo y elipse, con el contorno trazado por el pincel actual o rellenas.
- **Filtros** con vista previa: brillo y contraste, tono/saturación/luminosidad, desenfoque gaussiano, enfocar, mosaico, posterizar, mapa de degradado, escala de grises e invertir.
- **Interfaz con iconos**: barra de comandos, columna de herramientas, círculo cromático con cuadrado de saturación y brillo, y **navegador** con la vista general del dibujo.
- **Página de inicio** con la galería de dibujos recientes y un botón + para empezar uno nuevo eligiendo tamaño estándar y color del papel.
- **Paleta de colores** propia (compatible con las paletas `.gpl` de GIMP), colores recientes y **ventana de referencia** para tener una imagen a la vista y tomar colores de ella.
- **Capas**: crear, duplicar, borrar, fusionar, reordenar, ocultar, renombrar, opacidad, 17 modos de fusión, recorte a la capa inferior, bloqueo de alfa y **máscaras** para ocultar partes sin borrarlas. **Carpetas** para agruparlas, con su propia opacidad y modo de fusión.
- **Degradado** lineal o radial, que se ve mientras se arrastra.
- **Cubo de relleno** con tolerancia, referencia a todas las capas o solo a la activa, expansión bajo el borde de las líneas y cierre de huecos entre líneas que no llegan a tocarse.
- **Selección**: rectángulo, lazo y varita mágica; añadir, quitar, invertir. Pinceles, cubo y borrado respetan la selección.
- **Transformación**: mover, escalar, rotar y voltear el contenido de la capa o de la selección.
- **Copiar, cortar y pegar** dentro de la app; lo pegado llega como capa nueva lista para colocar.
- **Deshacer y rehacer** de todo lo anterior, limitado por memoria y no por número de pasos.
- **Archivos**: formato propio `.dpaint` (conserva las capas); abrir PNG y JPEG y exportar a ellos; abrir y exportar **PSD** (Photoshop) y **ORA** (OpenRaster, el de Krita y MyPaint) con sus capas, carpetas y modos de fusión.
- **Timelapse**: graba el proceso mientras dibujas, se guarda con el documento y se exporta a GIF o a fotogramas sueltos.
- **Gestos táctiles**: dos dedos para mover, ampliar y rotar; toque con dos dedos para deshacer y con tres para rehacer. Sin probar todavía en una pantalla táctil real.
- **Copias de recuperación** automáticas: si la app se cierra de forma inesperada, al volver a abrirla ofrece recuperar el trabajo.
- **Lápiz en Windows** (Windows Ink): presión, inclinación, borrador y todos los puntos intermedios que envía la tableta. Probado con una XP-Pen Deco 01 V3.
- Lienzo con zoom, rotación y desplazamiento; cuentagotas; aviso antes de perder cambios sin guardar.

## Compilar y ejecutar

Hace falta [Rust](https://rustup.rs); la versión exacta se instala sola a partir de `rust-toolchain.toml`. En Windows se necesitan además las *Build Tools* de Visual Studio con el componente de C++.

```sh
cargo run --release -p drawpaint
```

## Controles

| Acción | Control |
|---|---|
| Pintar | Lápiz o botón izquierdo del ratón |
| Tomar color del lienzo | Alt + clic |
| Pincel / borrador / cubo / degradado / forma | B / E / G / D / U |
| Forma regular (cuadrado, círculo, línea a 45°) | Mayús al arrastrar |
| Selección: rectángulo / lazo / varita | M / L / W |
| Añadir a / quitar de la selección | Mayús / Ctrl al seleccionar |
| Seleccionar todo / deseleccionar / invertir | Ctrl+A / Ctrl+D / Ctrl+Mayús+I |
| Borrar lo seleccionado | Supr |
| Transformar (aplicar / cancelar) | Ctrl+T (Intro / Esc) |
| Filtro en curso (aplicar / cancelar) | Intro / Esc |
| Copiar / cortar / pegar | Ctrl+C / Ctrl+X / Ctrl+V |
| Tamaño del pincel | `[` y `]` |
| Deshacer / rehacer | Ctrl+Z / Ctrl+Y |
| Zoom | Rueda, o Ctrl + `+` / `−` |
| Rotar la vista | Mayús + rueda |
| Mover la vista | Botón central, o Espacio + arrastrar |
| Ajustar a la ventana / zoom al 100 % | Ctrl+0 / Ctrl+1 |
| Nuevo / abrir / guardar / guardar como | Ctrl+N / Ctrl+O / Ctrl+S / Ctrl+Mayús+S |
| Exportar imagen | Ctrl+E |

También se puede abrir un archivo pasándolo como argumento: `drawpaint dibujo.dpaint`.

## Instalar en Windows

Cada versión publicada trae dos descargas: un **instalador** (`.msi`), que añade DrawPaint al menú Inicio y asocia los archivos `.dpaint`, y un **zip portable** que basta con descomprimir. Para generarlos en el propio equipo, con el [SDK de .NET](https://dotnet.microsoft.com/download) instalado:

```sh
cargo build --release -p drawpaint
pwsh installer/build.ps1
```

## Aviso de Windows al ejecutar

El ejecutable no está firmado, así que Windows SmartScreen avisa la primera vez que se abre una copia descargada con el navegador. Para evitarlo, antes de descomprimir el zip o de abrir el instalador: clic derecho → *Propiedades* → marcar *Desbloquear* → *Aceptar*. Compilar la app en el propio equipo tampoco produce el aviso. La firma de las versiones publicadas está preparada pero pendiente de alta: ver [docs/SIGNING.md](docs/SIGNING.md).

## Estructura

| Crate | Contenido |
|---|---|
| `dp-core` | Documento, capas, historial de deshacer y matemáticas de la vista. Sin GPU. |
| `dp-brush` | Motor de pincel: de muestras del puntero a *dabs*. Sin GPU. |
| `dp-render` | Render con wgpu: capas, trazo, fusión y presentación. |
| `dp-input` | Entrada de puntero unificada y backends nativos de lápiz. |
| `dp-io` | Formato `.dpaint`, PNG y JPEG. |
| `dp-ui` | Interfaz con egui. |
| `drawpaint` | El ejecutable. |

## Contribuir

Consulta [CONTRIBUTING.md](CONTRIBUTING.md).

## Licencia

[GPL-3.0-or-later](LICENSE).
