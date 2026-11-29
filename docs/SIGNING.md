# Firma de código en Windows

El ejecutable de Windows sale sin firmar, y por eso SmartScreen avisa al abrir una copia descargada. La solución es firmar las versiones publicadas. El workflow `.github/workflows/release.yml` ya está preparado para hacerlo a través de [SignPath](https://signpath.io), que ofrece firma gratuita a proyectos de código abierto; falta darse de alta y configurar el repositorio.

> **Sin verificar.** Este documento y el paso de firma del workflow se han escrito a partir de la definición pública de la acción de SignPath (`action.yml`). No se han podido consultar las condiciones del programa para open source ni la guía de configuración de SignPath, y el paso de firma no se ha ejecutado nunca. Antes de la primera versión hay que comprobar dos cosas: la etiqueta de versión de la acción (`@v2` en el workflow; la correcta aparece en su página del Marketplace de GitHub) y los pasos de alta que indique SignPath.

## Qué hay que hacer (una sola vez)

1. **Solicitar el alta** del proyecto en el programa de SignPath para código abierto. Lo tiene que hacer quien mantiene el repositorio, con su propia identidad. Es de esperar que pidan una licencia open source (la tenemos: GPL-3.0-or-later) y un repositorio público.
2. **Configurar SignPath** siguiendo su guía para GitHub Actions: crear el proyecto, la política de firma y la conexión con este repositorio. De ahí salen los cuatro datos del paso siguiente.
3. **Guardar los datos en GitHub**, en *Settings → Secrets and variables → Actions* del repositorio:

   | Tipo | Nombre | Contenido |
   |---|---|---|
   | Secret | `SIGNPATH_API_TOKEN` | Token de la API de SignPath |
   | Variable | `SIGNPATH_ORGANIZATION_ID` | Identificador de la organización en SignPath |
   | Variable | `SIGNPATH_PROJECT_SLUG` | Nombre corto del proyecto en SignPath |
   | Variable | `SIGNPATH_SIGNING_POLICY_SLUG` | Nombre corto de la política de firma |

   El token va como *secret* y nunca en el código ni en un issue.

## Cómo se publica una versión

Al subir una etiqueta de versión (por ejemplo `v0.3.0`, que debe coincidir con la versión de `Cargo.toml`), el workflow compila y prueba en Windows, envía el ejecutable a SignPath, espera la copia firmada y publica una release de GitHub con el instalador `.msi` y el zip portable.

Se firma el ejecutable, que es lo que va dentro de ambas descargas. El archivo `.msi` en sí todavía no se firma: hacerlo requiere una segunda configuración de artefacto en SignPath y queda pendiente hasta tener el alta.

Mientras la variable `SIGNPATH_ORGANIZATION_ID` no exista, el paso de firma se salta y la release se publica **sin firmar**, con un aviso en el registro de la ejecución.

## Qué esperar después

Incluso firmado, SmartScreen puede seguir avisando durante un tiempo con un certificado nuevo, hasta que el ejecutable acumule reputación. Los ejecutables de las ejecuciones normales de CI (los artefactos de cada commit) siguen sin firmar: solo se firman las versiones etiquetadas.

Mientras tanto, para abrir una copia descargada sin aviso: clic derecho sobre el zip → *Propiedades* → marcar *Desbloquear* → *Aceptar*, y descomprimir después.
