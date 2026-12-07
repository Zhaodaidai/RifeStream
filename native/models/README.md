# DistilDRBA v2_lite export assets

These are persistent model assets, not engine caches. Packaging copies them to
`resources/models`. Keep them when deleting `.engines`.

- `distildrba-v2-lite.safetensors`: 98 named F32 parameter tensors (21,204,912 raw bytes).
- `distildrba-v2-lite.graph.pb`: ONNX architecture and tensor schemas, with parameter data removed.
- `distildrba-v2-lite.json`: asset SHA256 checksums and 56 spatial constant recipes.

Provenance: weights and architecture were recovered losslessly from the existing
archived ONNX, SHA256 `f68077ad5e0f1ae9d54460df258ff0198ef8d738c242864fe5af6ad7cb8569ee`.
The original PyTorch checkpoint was absent. All 98 parameter tensors are identical
across the separately exported 1472x1088, 1920x832 and 3840x2176 reference models.
The Rust exporter builds the requested spatial constants, restores initializers
from safetensors and writes ONNX directly; no Python or Torch is used at runtime.

This is a fixed-architecture model exporter, not a general `.pth` interpreter.
Checksums reject modified/corrupted assets before an ONNX file is committed.
