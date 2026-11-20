# Modelos PP-OCRv5 (ONNX) para el OCR en Rust

Motor: `crates/ai/src/ppocr` con ONNX Runtime (crate `ort`). Sin Python en
ejecución. El pre/postprocesamiento replica RapidOCR 3.10 (`ch_ppocr_det`,
`ch_ppocr_rec`) con los mismos umbrales.

| Archivo | Tamaño | SHA256 |
| --- | --- | --- |
| `ch_PP-OCRv5_det_mobile.onnx` | 4 819 576 B | `4d97c44a20d30a81aad087d6a396b08f786c4635742afc391f6621f5c6ae78ae` |
| `ch_PP-OCRv5_rec_mobile.onnx` | 16 631 306 B | `5825fc7ebf84ae7a412be049820b4d86d77620f204a041697b0494669b1742c5` |
| `ppocrv5_dict.txt` | 74 012 B | `d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b` |

- Origen: mirror oficial de RapidOCR 3.10.0 en ModelScope
  (`RapidAI/RapidOCR`, rutas `onnx/PP-OCRv5/...` y `paddle/PP-OCRv5/...`),
  modelos PP-OCRv5 publicados por PaddlePaddle.
- Licencia de los modelos: Apache-2.0 (PaddlePaddle/PP-OCRv5). El código de
  RapidOCR es Apache-2.0.
- Descarga reproducible y verificación de hashes: `scripts/fetch-ppocrv5.ps1`.

Estos archivos se distribuyen como bundle de ejecución igual que `ffms2.dll`
y `libass-9.dll` (`runtime/downloads`). El motor los busca en
`SEARSUB_OCR_MODELS_DIR`, en `%LOCALAPPDATA%/SearSubAI/models/ppocrv5`, junto
al ejecutable o en este directorio del checkout de desarrollo.
