# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | **Español** | [العربية](README.ar.md) | [Français](README.fr.md) | [Português](README.pt.md) | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | [Deutsch](README.de.md) | [日本語](README.ja.md) | [Tiếng Việt](README.vi.md) | [한국어](README.ko.md)

**Estudio de producción de video con IA en un único binario 100% Rust (~20 MiB RSS típico, sin Electron ni WebView).**

Planifica capítulos, bloquea hojas de personajes multi-vista, valida el blocking 3D de cámara, itera sobre tomas iniciales y reparaciones cuadro por cuadro, y luego ajusta voz y BGM al video final para exportar másters BT.709 con subtítulos — todo en una aplicación nativa rápida y una CLI automatizable. Interfaz integrada en **inglés** y **coreano** (`--lang en|ko`).

![Vista general de VCUE](../assets/vcue-demo.gif)

*La reproducción de demostración utiliza metraje de muestra 100 % sintético generado con LTX-2.5.*

## Revisa todo en una sola línea de tiempo

Revisa capítulos completos con formas de onda sincronizadas de **Voice** y **Music**, guion interactivo, control de velocidad (`1x`–`1/8x`), avance cuadro a cuadro y comentarios con contexto automático.

![Pestaña Watch con ondas de voz y música](../assets/vcue-watch.png)

## Blocking espacial 3D y validación geométrica

Ubica personajes, utilería y cámaras en un escenario 3D cenital antes de usar GPU. Las reglas en vivo verifican contacto con el suelo, distancia de cámara, eje de 180° y encuadre, enrutan la vista correcta del personaje y permiten renderizar pases externos con **Blender**.

![Blocking espacial 3D y puerta de restricciones](../assets/vcue-blocking.png)

## Audio de diálogos, BGM ducking y mezcla final

Prepara los recursos de voz y BGM con antelación y ajústalos al montaje final tras planificar, generar las tomas iniciales y revisarlas iterativamente: inspecciona WAVs de voz, muestra formas de onda y sonoridad por línea, gestiona ducking de BGM y pausas de silencio, y exporta subtítulos UTF-8 `.srt`.

![Pestaña Audio con ondas de diálogo y regiones BGM](../assets/vcue-audio.png)

## Reparación anclada por cuadros en 4 pasos

En lugar de regenerar toda una toma por unos pocos cuadros con error, marca el intervalo defectuoso (`M`), elige cuadros ancla limpios antes y después, regenera solo el puente dañado, compara las uniones y adopta la mejor toma de forma no destructiva.

![Pestaña Video con versiones y reparación en 4 pasos](../assets/vcue-video.png)

## Inicio rápido

```sh
vcue                                # Abrir la aplicación nativa
vcue --lang en                      # Iniciar con idioma explícito (en | ko)
vcue --root /path/to/project        # Abrir un proyecto existente
vcue init-sample --out ./demo       # Crear un proyecto de ejemplo
vcue status --root ./demo           # Ver progreso y uso de memoria
vcue v4-export --root ./demo        # Exportar tomas + audio mezclado a MP4
vcue export-subtitles --root ./demo # Exportar subtítulos UTF-8 .srt
vcue --help                         # Listar todos los comandos CLI
```

## Compilar desde el código fuente

Requisitos: **Rust** y `ffmpeg` en `PATH`.

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## Apoyo y licencia

- **Patrocinar:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **Licencia:** [MIT](../../LICENSE)
