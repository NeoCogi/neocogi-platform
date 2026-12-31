# NeoCogi Platform documentation

## Current contracts and architecture

- [Component ownership](architecture/COMPONENTS.md)
- [PCM playback, capture and typed capabilities](contracts/AUDIO.md)
- [GPU resources, commands and execution](contracts/GPU_RENDERING.md)
- [Shader compilation and reflection](contracts/SHADER_COMPILATION.md)
- [Drawing targets and resource lifetime](contracts/RENDER_SURFACES.md)
- [Native artifact and resource staging](contracts/NATIVE_LAYOUT.md)

## Renderer design baseline

The diagrams and matrices describe [`73b7f06`](https://github.com/NeoCogi/neocogi-platform/tree/73b7f06938d2bb2edf6c5a7602570b555225b096), before the renderer lifetime changes.
For the changes to ownership and submission, see the [implementation report](benchmarks/renderer-lifetime-2026-12-30.md).

- [Renderer ownership trees and frame timeline](architecture/RENDERER_OWNERSHIP.md)
- [Renderer ownership matrix](architecture/RENDERER_OBJECTS.md) · [Runtime command matrices](architecture/RENDERER_COMMANDS.md)
- [Interactive renderer explorer](architecture/RENDERER_OWNERSHIP.html) · [Matrix workbook](architecture/RENDERER_MATRICES.xlsx)
- [Renderer limits for the API design](architecture/RENDERER_LIMITS.md) · [Portable vertex layouts](architecture/RENDERER_LIMITS.md#portable-vertex-layouts) · [Shader input types](contracts/SHADER_COMPILATION.md#vertex-input-types)

## Examples and integration

- [UI workspace integration](contracts/UI_INTEGRATION.md)
- [Native example static/dynamic assembly](../examples/native/README.md)
- [Native glTF examples and arcball controls](../examples/native/gltf/README.md)

## Development and release

- [Rust repository tools and local-source overlays](../xtask/README.md)
- [Renderer qualification](contracts/RENDERER_QUALIFICATION.md) · [Direct fetch and geometry measurements](benchmarks/renderer-direct-fetch-2026-12-30.md) · [Handle release baseline](benchmarks/renderer-handle-release-2026-12-30.md)
- [Fixed slots and standard release channels](benchmarks/renderer-handle-mpsc-2026-12-30.md) · [Unified resource enum experiment](benchmarks/renderer-unified-enum-2026-12-30.md)
- [Browser regression execution](../tests/browser/README.md)
- [Release preparation and publication](project/RELEASING.md)
- [Alpha upgrade reference, dependency compatibility and history](project/HISTORY.md)
- [Direct resource ownership and backend retirement](architecture/RENDERER_RESOURCE_LIFETIME.md) · [CPU measurements](benchmarks/renderer-direct-retirement-2026-12-30.md)

The [COM SDK and IDL specification](https://github.com/NeoCogi/neocogi-com)
define the shared object, ownership and declaration mechanisms. UI-specific
layout, widgets, documents, appearance and composition contracts are maintained
with [NeoCogi UI](https://github.com/NeoCogi/neocogi-ui/tree/master/docs).
