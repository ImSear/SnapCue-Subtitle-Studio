Español · [English](README.md)

# SnapCue Subtitle Studio

Edita subtítulos ASS, SSA y SRT en Windows. Ajusta cada frase sobre la forma de onda, coloca carteles en el vídeo y comprueba la lectura antes de exportar.

**[Descargar SnapCue 1.0.0 para Windows x64 · MSI · 195 MiB](https://github.com/ImSear/SnapCue-Subtitle-Studio/releases/download/v1.0.0/SnapCue-1.0.0-x64.msi)** &nbsp; · &nbsp; [SHA-256](https://github.com/ImSear/SnapCue-Subtitle-Studio/releases/download/v1.0.0/SnapCue-1.0.0-x64.msi.sha256) &nbsp; · &nbsp; [Notas de versión](https://github.com/ImSear/SnapCue-Subtitle-Studio/releases/tag/v1.0.0)

![Edición de subtítulos con vista del vídeo, miniaturas y forma de onda](docs/screenshots/editing.png)

## Primeros pasos

1. Abre el MSI y sigue el asistente. El instalador está sin firma digital. Windows puede mostrar un aviso de editor desconocido.
2. Abre el vídeo y los subtítulos en SnapCue. Cambia a subtitulado con **F5**, sincronización con **F6**, revisión con **F7** o montaje con **F8**.
3. Selecciona una línea para editar su texto y sus tiempos. Usa **Alt+Av Pág** para pasar al siguiente aviso de calidad.

El instalador incluye PP-OCRv5 y Whisper tiny para trabajar en local sin instalar Python. Al elegir Google Lens se envía la imagen seleccionada al servicio externo. Gemini y DeepL son opcionales y requieren claves propias.

## Capturas de pantalla

| Subtitulado e inspector | Posición de un cartel |
|---|---|
| [![Subtitulado con forma de onda](docs/screenshots/subtitling.png)](docs/screenshots/subtitling.png) | [![Posición de un título sobre el vídeo](docs/screenshots/position.png)](docs/screenshots/position.png) |
| **Estilos de subtítulos** | **Reconocimiento de texto** |
| [![Estilos del documento](docs/screenshots/styles.png)](docs/screenshots/styles.png) | [![Panel de OCR local y en línea](docs/screenshots/ocr.png)](docs/screenshots/ocr.png) |

Las capturas muestran el proyecto de demostración *Horizonte*. Puedes cambiar el idioma entre español e inglés en Preferencias.

## Cambios de la versión 1.0.0

- Frame Engine reutiliza índices validados y reduce el trabajo de decodificación durante el retroceso en H.264 compatible.
- En **Archivo → Recuperar una copia de subtítulos…** se pueden rescatar filas de SRT, ASS y SSA en otra pestaña.
- La revisión admite perfiles de lectura, cortes de plano importados, glosarios y controles de posición y karaoke.
- [snapcue-sub](crates/editor/README.md) convierte archivos locales y [snapcue-qc](crates/qc/README.md) revisa los subtítulos desde la terminal.
- La conversión entre SRT y ASS conserva colores, tamaños y fuentes compatibles. Al guardar en ASS se redondea a la centésima más cercana y se evita que los diálogos breves queden con duración cero.

## Compilar

Requisitos: Rust (edición 2024) con toolchain MSVC, PowerShell y, para las
partes nativas, [mingw64] (solo para compilar `whisper.dll`).

```powershell
Remove-Item Env:NoDefaultCurrentDirectoryInExePath -ErrorAction SilentlyContinue
cargo build --locked --release --workspace --bins
```

Artefactos nativos (no se versionan; se descargan/compilan con los scripts):

| Artefacto | Script |
| --- | --- |
| Modelos PP-OCRv5 | `scripts\fetch-ppocrv5.ps1` |
| `whisper.dll` (whisper.cpp) | `scripts\build-whisper-mingw.ps1` |
| Modelos de Whisper y VAD Silero | `scripts\fetch-whisper-model.ps1 [-Model base\|small] [-Vad]` |
| Bundle libass + dependencias | `scripts\fetch-libass-msys2.ps1` |
| FFMS2 5.0 | `scripts/fetch-ffms2.ps1` |
| FFmpeg 8.1 | `scripts/fetch-ffmpeg.ps1` |
| WiX 3.14 (solo instalador) | `scripts\fetch-wix3.ps1` |

## Ejecutar

```powershell
target\release\snapcue.exe                 # documento nuevo
target\release\snapcue.exe video.mkv subs.ass
```

Autocomprobaciones sin ventana:

```powershell
target\release\snapcue.exe --cloud-selftest
target\release\snapcue.exe --lens-selftest
target\release\snapcue.exe --voice-selftest [audio.wav]
target\release\snapcue.exe --import-ocr-snap [ruta]
```

## Montaje y línea de tiempo

| Acción | Cómo |
|---|---|
| Modo Montaje (pista de diálogos ampliada sobre la onda) | Barra de modos ▸ Montaje, o `--workspace montaje` |
| Desplazarte por el tiempo | Rueda del ratón o dos dedos del trackpad (regla, pista y onda) |
| Zoom de tiempo | Ctrl + rueda, pellizco, o los botones − / + / «ver todo» de la barra flotante |
| Zoom de amplitud de la onda | Alt + rueda, o los botones de amplitud de la barra flotante |
| Alto de la pista de diálogos | Arrastrar el divisor bajo la pista, o ▲ ▼ y el botón de alternar |
| Seleccionar un tramo | Arrastrar sobre la onda; por dentro lo mueve, los bordes lo ajustan, doble clic lo quita |
| Acercar a la selección | Botón de la barra flotante (usa la línea activa si no hay selección) |
| Vídeo ampliado | Ctrl + rueda o pellizco = zoom; rueda o dos dedos = desplazar la imagen |

## Atajos de teclado

La lista completa está en Ayuda ▸ Atajos de teclado, y cada combinación se puede cambiar ahí. La tecla Alt derecha ejecuta los mismos atajos que la Alt izquierda. En un campo de texto, la Alt derecha sigue escribiendo el carácter.

| Acción | Atajo |
|---|---|
| Retroceso / avance grande | Alt+← / Alt+→, también Ctrl+Mayús+← / Ctrl+Mayús+→ |
| Buscar anterior / siguiente | Mayús+F3 / F3 |
| OCR del fotograma | Ctrl+Mayús+R |
| OCR de una zona de la pantalla | Ctrl+Mayús+G |
| Guardar / copiar el fotograma | Ctrl+Mayús+E / Ctrl+Mayús+C |
| Alternar comentario de la selección | Ctrl+Mayús+K |
| Aviso anterior / siguiente | Alt+RePág / Alt+AvPág |
| Copiar el tiempo del cabezal | Ctrl+Mayús+U |
| Espacios: subtitulado, timing, revisión, montaje | F5, F6, F7, F8 |

## Estructura

```
crates/
  contracts/   tipos y traits compartidos (Time, Document, submodelo ASS, …)
  editor/      modelo de documento ASS, deshacer, estilos, parser/escritor
  media/       ffms2 (vídeo/audio), análisis, caché de fotogramas, PCM mapeado
  render/      libass + proveedor de fuentes + wgpu
  storage/     proyecto ASS atómico, caché en disco SQLite, importación SearOCR
  platform/    rutas, monitor/DPI, captura GDI, credenciales, audio WASAPI
  automation/  host Automation 4/LuaJIT (macros, filtros, formularios, MoonScript)
  ai/          PP-OCRv5, Google Lens, cloud (Gemini/DeepL), whisper.cpp + VAD
  app/         servicios/cola de trabajos (automatización, OCR, voz)
  ui/          vista por puertos (independiente de egui)
  snapcue/     ejecutable eframe/egui y paneles
scripts/       descarga/compilación de artefactos y empaquetado
runtime/       artefactos nativos de desarrollo (ignorados por git)
docs/          marca, capturas y ejemplos
```

## Empaquetado

```powershell
powershell -ExecutionPolicy Bypass -File scripts\make-portable.ps1 -IncludeQc   # dist\SnapCue-portable
powershell -ExecutionPolicy Bypass -File scripts\make-installer.ps1 -SkipPortable  # MSI (WiX 3.14)
```

El paquete incluye `README.txt`, `licenses/`, `LICENSE` y `THIRD-PARTY.md`.

## Pruebas

```powershell
cargo test --locked --workspace
```

## Licencias

- **Código fuente** (crates): **MIT** (`LICENSE`).
- **Binario distribuido**: **GPLv3**, porque el paquete incluye `ffms2.dll`
  (FFMS2 5.0, que incorpora componentes GPLv3). Ver `THIRD-PARTY.md` y
  `LICENSES/GPL-3.0-or-later.txt`.
- Las licencias nativas (libass/ISC, whisper.cpp/MIT, PP-OCRv5/Apache-2.0,
  MoonScript y LPeg/MIT…) se conservan y viajan en `licenses/` del paquete.

[mingw64]: https://www.mingw-w64.org/
