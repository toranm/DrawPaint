# DrawPaint

App de dibujo y pintura digital open source, escrita en Rust, para Windows y Linux. Su flujo de trabajo está inspirado en las apps de ilustración para tableta: pinceles sensibles a la presión, capas, reglas, estabilizador y timelapse.

> **Estado: fase 2 del plan completa, pendiente de publicar como v0.2.** Ya se puede hacer un dibujo completo, guardarlo y reabrirlo, pero faltan herramientas (reglas, formas, texto, filtros…). El camino hasta la 1.0 está en [docs/PLAN.md](docs/PLAN.md).

## Qué hay ahora

- **Pinceles**: pluma, lápiz, aerógrafo, rotulador, borrador, difumino y desenfoque, con tamaño, opacidad, flujo, dureza, estabilizador y curva de presión ajustables.
- **Capas**: crear, duplicar, borrar, fusionar, reordenar, ocultar, renombrar, opacidad, 17 modos de fusión, recorte a la capa inferior y bloqueo de alfa. **Carpetas** para agruparlas, con su propia opacidad y modo de fusión.
- **Galería de inicio** con los dibujos recientes y sus miniaturas.
- **Degradado** lineal o radial.
- **Cubo de relleno** con tolerancia, referencia a todas las capas o solo a la activa, y expansión bajo el borde de las líneas.
- **Selección**: rectángulo, lazo y varita mágica; añadir, quitar, invertir. Pinceles, cubo y borrado respetan la selección.
- **Transformación**: mover, escalar, rotar y voltear el contenido de la capa o de la selección.
- **Copiar, cortar y pegar** dentro de la app; lo pegado llega como capa nueva lista para colocar.
- **Deshacer y rehacer** de todo lo anterior, limitado por memoria y no por número de pasos.
- **Archivos**: formato propio `.dpaint` (conserva las capas), abrir PNG y JPEG, exportar a PNG y JPEG.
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
| Pincel / borrador / cubo / degradado | B / E / G / D |
| Selección: rectángulo / lazo / varita | M / L / W |
| Añadir a / quitar de la selección | Mayús / Ctrl al seleccionar |
| Seleccionar todo / deseleccionar / invertir | Ctrl+A / Ctrl+D / Ctrl+Mayús+I |
| Borrar lo seleccionado | Supr |
| Transformar (aplicar / cancelar) | Ctrl+T (Intro / Esc) |
| Copiar / cortar / pegar | Ctrl+C / Ctrl+X / Ctrl+V |
| Tamaño del pincel | `[` y `]` |
| Deshacer / rehacer | Ctrl+Z / Ctrl+Y |
| Zoom | Rueda |
| Rotar la vista | Mayús + rueda |
| Mover la vista | Botón central, o Espacio + arrastrar |
| Ajustar a la ventana / zoom al 100 % | Ctrl+0 / Ctrl+1 |
| Nuevo / abrir / guardar / guardar como | Ctrl+N / Ctrl+O / Ctrl+S / Ctrl+Mayús+S |
| Exportar imagen | Ctrl+E |

También se puede abrir un archivo pasándolo como argumento: `drawpaint dibujo.dpaint`.

## Aviso de Windows al ejecutar

El ejecutable no está firmado, así que Windows SmartScreen avisa la primera vez que se abre una copia descargada con el navegador. Para evitarlo, antes de descomprimir el zip: clic derecho → *Propiedades* → marcar *Desbloquear* → *Aceptar*. Compilar la app en el propio equipo tampoco produce el aviso. La firma de las versiones publicadas está preparada pero pendiente de alta: ver [docs/SIGNING.md](docs/SIGNING.md).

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
