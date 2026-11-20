whisper.dll â€” procedencia
=========================

Compilado desde whisper.cpp b5454 (MIT) con mingw64 (gcc/g++) por
scripts\build-whisper-mingw.ps1, sin CMake y sin dependencias del runtime de
Visual C++ (enlaza estÃ¡ticamente libgcc/libstdc++).

- Fuente: https://github.com/ggml-org/whisper.cpp (tag b5454)
- Componentes: whisper.cpp (MIT) + ggml (MIT)
- API exportada: la API C de include/whisper.h (layout verificado contra los
  valores por defecto de whisper_full_params de ese tag).
- Backends incluidos: CPU (x86_64) con kernels AVX/AVX2/FMA/AVX512 y
  llamafile sgemm; sin OpenMP, CUDA ni Metal.
- Los modelos GGML de Whisper se descargan aparte con
  scripts\fetch-whisper-model.ps1 (MIT/OpenAI Whisper weights).

Licencia completa: LICENSE-whisper.cpp.txt
