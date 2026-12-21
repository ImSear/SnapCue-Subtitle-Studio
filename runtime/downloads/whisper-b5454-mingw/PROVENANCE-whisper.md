whisper.dll - provenance
========================

Built from whisper.cpp b5454 (MIT) with mingw64 (gcc/g++) by
scripts\build-whisper-mingw.ps1, without CMake and without Visual C++
runtime dependencies (statically links libgcc/libstdc++).

- Source: https://github.com/ggml-org/whisper.cpp (tag b5454)
- Components: whisper.cpp (MIT) + ggml (MIT)
- Exported API: the C API of include/whisper.h (layout verified against the
  default values of whisper_full_params for that tag).
- Included backends: CPU (x86_64) with AVX/AVX2/FMA/AVX512 kernels and
  llamafile sgemm; no OpenMP, CUDA or Metal.
- The GGML Whisper models are downloaded separately with
  scripts\fetch-whisper-model.ps1 (MIT/OpenAI Whisper weights).

Full license: LICENSE-whisper.cpp.txt
