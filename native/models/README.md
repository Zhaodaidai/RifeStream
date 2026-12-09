# Native CUDA RIFE models

`rife/rife_v4.25.onnx` and `rife/rife_v4.22_lite.onnx` are copied unchanged from the user-provided Frelio distribution (`runtime/animejanai/rife`). Upstream model pack: https://github.com/the-database/animejanai-inference/releases/tag/models-rife-fp16-2 . SHA256.json locks the shipped bytes. The Rust runtime verifies the selected model before playback. These models execute through libaji native kernels; no DistilDRBA export or TensorRT engine build is used.
