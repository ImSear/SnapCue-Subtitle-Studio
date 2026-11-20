Español · [English](README.md)

# SnapCue: Subtitle Studio

Editor de subtítulos **ASS/SSA** para Windows x64 con OCR local, transcripción de voz local y automatización con
guiones Lua (Automation 4), **sin Python en ejecución**. Escrito en Rust (egui/wgpu); los subtítulos se dibujan con
libass.

> Antes «SearSub AI». La marca está descrita en [`docs/brand/BRAND.md`](docs/brand/BRAND.md); el ejecutable es
> `snapcue.exe`. Los crates de Rust conservan sus nombres internos `searsub-*`.

## Funciones

- **OCR**: PP-OCRv5 (ONNX Runtime en Rust) y Google Lens, seleccionables.
- **Voz**: transcripción local con `whisper.cpp` (modelos `tiny`/`base`/`small`…) y motores sherpa-onnx
  (Parakeet TDT v3, Qwen3-ASR 0.6B, Moonshine, SenseVoice), más **VAD** (Silero o por energía).
- **Automatización**: host LuaJIT de **Automation 4** (macros, filtros, formularios, MoonScript) con el modelo ASS
  completo en `subs`.
- **Vídeo y audio**: FFMS2 para indexar con precisión de fotograma, decodificador Direct3D 11 por hardware para
  reproducir 4K, audio WASAPI.
- **Nube** (opcional): Gemini y DeepL con tus propias claves.
- **Estilos**: biblioteca global, copiar entre guiones, resolución guardada y remuestreo del guion y de sus estilos.
- **Herramientas visuales sobre el vídeo**: posición, movimiento, rotación, escala, recorte rectangular y vectorial,
  fundido.
- **36 animaciones** (rótulos, texto, karaoke, movimiento) con vista previa en vivo.
- **Tiempos**: desplazar/escalar, sincronizar con dos puntos y diferencia entre guiones.
- **Varios documentos en pestañas**, varias pistas de audio y subtítulos incrustados (MKV y MP4) para elegir y editar.
- **Interfaz** en español e inglés (Preferencias ▸ Idioma).

## Compilar

Requisitos: Rust (edición 2024, estable) con toolchain MSVC, PowerShell 5.1+ y, solo para compilar `whisper.dll`,
[mingw64](https://www.mingw-w64.org/).

```powershell
cargo build --release -p searsub
```

Los componentes nativos **no** forman parte del repositorio. Se descargan o compilan con los scripts (cada uno verifica
lo que baja):

| Artefacto | Script |
| --- | --- |
| `ffms2.dll` (FFMS2 5.0) | `scripts\fetch-ffms2.ps1` |
| Bundle libass + dependencias | `scripts\fetch-libass-msys2.ps1` |
| Modelos PP-OCRv5 | `scripts\fetch-ppocrv5.ps1` |
| FFmpeg compartido (LGPL) para reproducir por GPU — opcional | `scripts\fetch-ffmpeg.ps1`, luego `SNAPCUE_FFMPEG_DIR=runtime\downloads\ffmpeg-8.1-lgpl-shared` |
| `whisper.dll` (whisper.cpp) | `scripts\build-whisper-mingw.ps1` |
| Modelos de Whisper y VAD Silero | `scripts\fetch-whisper-model.ps1 [-Model base\|small] [-Vad]` |
| Motores y modelos sherpa-onnx | `scripts\fetch-sherpa.ps1` |
| WiX 3.14 (solo instalador) | `scripts\fetch-wix3.ps1` |

Sin FFmpeg la aplicación compila igual y reproduce solo con FFMS2.

## Ejecutar

```powershell
target\release\snapcue.exe                 # documento nuevo
target\release\snapcue.exe video.mkv subs.ass
```

Con `SNAPCUE_TRACE=1` se imprimen tiempos por consola (abrir un vídeo, fotogramas lentos, cambios de pestaña, fotogramas
por segundo de la reproducción).

## Rendimiento

Las cifras medidas, el método y la máquina de la que salen están en [`docs/performance.md`](docs/performance.md).

## Atajos de teclado

La lista completa está en Ayuda ▸ Atajos de teclado y cada combinación se puede cambiar ahí. La tecla Alt derecha
ejecuta los mismos atajos que la Alt izquierda; en un campo de texto, la Alt derecha sigue escribiendo el carácter.

## Estructura

```
crates/
  contracts/   tipos y traits compartidos (Time, Document, submodelo ASS, …)
  editor/      modelo de documento ASS, deshacer, estilos, parser/escritor
  media/       FFMS2 (vídeo/audio), análisis, caché de fotogramas, PCM mapeado
  hwdec/       decodificador libavcodec + Direct3D 11 (opcional, FFmpeg LGPL)
  render/      libass + proveedor de fuentes
  storage/     proyecto ASS atómico, caché en disco SQLite
  platform/    rutas, monitor/DPI, captura GDI, credenciales, audio WASAPI
  automation/  host Automation 4 / LuaJIT (macros, filtros, formularios, MoonScript)
  ai/          PP-OCRv5, Google Lens, nube (Gemini/DeepL), whisper.cpp, sherpa-onnx, VAD
  app/         servicios y cola de trabajos (automatización, OCR, voz)
  ui/          vista por puertos (independiente de egui)
  searsub/     ejecutable eframe/egui y paneles
scripts/       descarga/compilación de artefactos y empaquetado
runtime/       artefactos nativos (se descargan, no se versionan) y sus textos de licencia
docs/          marca, guía de i18n, informe de licencias de modelos
```

## Empaquetado

```powershell
powershell -ExecutionPolicy Bypass -File scripts\make-portable.ps1                    # dist\SnapCue-portable
powershell -ExecutionPolicy Bypass -File scripts\make-installer.ps1 -Version X.Y.Z    # MSI (WiX 3.14)
```

El paquete incluye `README.txt`, `licenses/`, `LICENSE` y `THIRD-PARTY.md`.

## Contribuir

Ver [`CONTRIBUTING.md`](CONTRIBUTING.md). Problemas de seguridad: [`SECURITY.md`](SECURITY.md).

## Licencias

- **Código fuente** (crates, scripts, docs): **MIT** — [`LICENSE`](LICENSE).
- **Binario distribuido**: **GPLv3**, porque el paquete incluye `ffms2.dll` (FFMS2 5.0, que incorpora componentes
  GPLv3). Ver [`THIRD-PARTY.md`](THIRD-PARTY.md) y [`LICENSES/GPL-3.0-or-later.txt`](LICENSES/GPL-3.0-or-later.txt).
- Las licencias nativas (libass/ISC, whisper.cpp/MIT, PP-OCRv5/Apache-2.0, MoonScript y LPeg/MIT…) se conservan y viajan
  en `licenses/` del paquete.
