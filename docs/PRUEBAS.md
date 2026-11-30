# Pruebas pendientes

Lista de lo que está implementado y pasa las pruebas automáticas, pero **nadie ha probado todavía en Windows con la tableta**. Las pruebas automáticas usan un ratón simulado y una tarjeta gráfica por software, así que no dicen nada de la presión real, del rendimiento ni de cómo se ve en tu pantalla.

Marca cada casilla al probarla. Si algo falla, basta con decir qué punto es y qué pasó.

## Fase 2 (quedó sin probar)

- [ ] **Carpetas de capas**: crear una, meter y sacar capas, cambiar su opacidad y modo de fusión, ocultarla, borrarla con contenido y deshacer.
- [ ] **Difumino**: arrastra pintura; con más presión arrastra más.
- [ ] **Desenfoque** (pincel): suaviza solo por donde pasa.
- [ ] **Timelapse**: graba mientras dibujas, se conserva al guardar y reabrir, y exporta a GIF y a fotogramas.
- [ ] **Gestos táctiles** (solo si tienes pantalla táctil): dos dedos para mover, ampliar y rotar; toque con dos dedos deshace y con tres rehace.

## Fase 3

- [ ] **Instalador**: el `.msi` de CI (artefacto `drawpaint-windows-x64-installer`) instala, aparece en el menú Inicio y un doble clic en un `.dpaint` abre la app. Pide permisos de administrador y SmartScreen avisará porque no está firmado.
- [ ] **Zip portable** (artefacto `drawpaint-windows-x64-portable`): se descomprime y arranca.
- [ ] **Simetría con el lápiz**: espejo, espejo doble, rotación y caleidoscopio; mover y girar el eje con «Mover guías en el lienzo».
- [ ] **Reglas**: líneas paralelas, punto de fuga, círculos y elipses.
- [ ] **Varias reglas y perspectiva** (1, 2 y 3 puntos de fuga): cada trazo sigue la regla de su dirección inicial. Mira si molesta que el trazo no empiece hasta moverse unos 8 px.
- [ ] **Formas** (tecla U): línea, rectángulo y elipse, con contorno o rellenas; Mayús para formas regulares.
- [ ] **Pinceles con textura** bajo presión real: Carboncillo, Pincel seco, Esponja y Caligrafía. Los ajusté a ojo sin tableta.
- [ ] **Editor de pinceles**: cambiar punta, redondez, ángulo, dispersión y papel; guardar un pincel con nombre y que siga ahí al reiniciar; exportar e importar un `.dpbrush`.
- [ ] **Importar una imagen como punta y como papel**; exportar un pincel que la use y abrirlo en otro equipo o tras borrar los datos.
- [ ] **Filtros**: todos se ven en vivo y se aplican en un paso de deshacer; respetan la selección.
- [ ] **Desenfoque gaussiano con radio alto** en un lienzo grande: comprobar si la vista previa va con retraso.
- [ ] **Mapa de degradado**: elegir uno de serie, mover y recolorear colores, doblar la curva de mezcla, guardar uno propio y que siga ahí al reiniciar. Comprobar si la ventana cabe en tu pantalla.
- [ ] **Ventana de referencia**: abrir una imagen, hacer zoom y tomar un color con un clic.
- [ ] **Paleta y colores recientes**: añadir y quitar colores, que se conserve al reiniciar, importar y exportar `.gpl`.

## Interfaz nueva

- [ ] **Iconos**: se ven todos (ninguno como un cuadrado vacío) y se entienden; los rótulos al pasar el ratón ayudan.
- [ ] **Círculo cromático**: el anillo cambia el tono y el cuadrado la saturación y el brillo, con el lápiz.
- [ ] **Navegador**: muestra el dibujo entero, el recuadro rojo coincide con lo que se ve y arrastrar en él mueve la vista.
- [ ] **Página de inicio**: aparece al abrir, el «+» crea un lienzo y las miniaturas abren los dibujos recientes.
- [ ] **Lienzo nuevo**: tamaños estándar, girar, color del papel y vista previa.
- [ ] **Ctrl + `+` y Ctrl + `−`** amplían el lienzo y no los paneles.
- [ ] **Degradado** (herramienta): se ve mientras se arrastra y queda igual al soltar.

## Fase 4

- [ ] **PSD**: exportar un dibujo con varias capas, una carpeta y algún modo de fusión, y abrirlo en Photoshop, Clip Studio o Krita: comprobar capas, nombres (con tildes), carpetas, opacidad y que se ve igual. Y al revés: abrir en DrawPaint un PSD hecho en otro programa.
- [ ] **ORA**: lo mismo con Krita o MyPaint.
- [ ] **Cerrar huecos** (cubo y varita): con un dibujo de líneas que no cierran del todo, el relleno se queda dentro; comprobar si el clic tarda en un lienzo grande.
- [ ] **Máscaras de capa**: añadir una, ocultar con el borrador y recuperar con el pincel, desactivarla, aplicarla, quitarla; crear una desde una selección; guardar y reabrir.

## Con cuidado

- [ ] **Lienzo de más de 8192 px**: no se ha probado en ningún equipo real. Empieza con una o dos capas y vigila la memoria de vídeo; a 16384 × 16384 cada capa ocupa 1 GB.

## Sigue sin poder probarse

- **Firma con SignPath**: falta el alta (ver [SIGNING.md](SIGNING.md)); el workflow de release no se ha ejecutado nunca.
