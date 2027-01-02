# NeoCogi Platform contracts

`neocogi-platform-contracts` owns the canonical NCIDL sources and generated Rust
bindings in `render::abi`, `audio`, `render::shader::ir`, `render::backend::abi`,
`render::platform` and `render::platform::assembly`, together with shared types,
limits and backend-neutral validation. `render::shader` contains typed shader
snapshots and bounded readers; the remaining render modules provide frame and
image constraints, traits, upload producers and typed buffer conveniences. It
contains no renderer implementation, Naga, SDL or native graphics loader.

Dynamic applications depend on these contracts and load a platform library.
Static applications use `neocogi-platform`, which exposes the same contract types
and supplies concrete renderers and their owned shader compilers.

## Renderer selection

Every backend includes the full renderer. Query the device for limits and
supported operations. The Python shader frontend remains optional through
`shader-python` on the provider.

When updating Rust callers, replace `ShaderReader<true>` with `PreparedShader`
and `ProgramView::for_writer(header, tables, true)` with
`ProgramView::new(header, tables)`. Use `BindingLimits::MAX` for compiler
limits and the device report for the available slots.

## Device ownership

Window creation returns a single `ComBox<IPlatformWindowAbi>`. A raw result
transfers it once through `take_window()`. Poll between exclusive rendering
phases. Borrow `window.device()` to synchronize and submit, `window.host()`
for setup and `window.encoder()` to draw. Dropping the window ends execution.
A saved extent then returns `NC_E_DROPPED`.
Graphics-only attachment returns just the device. Rebuild callers and plugins
together for this breaking contract.

Borrow `IRenderHost` from the owner for setup and `begin_frame`. Lend an
`IRenderEncoder` and a view to each painter. Call `end_view` before
`take_block` and `end_frame` before submitting through the device. On errors,
discard a healthy view with `cancel_view` or abandon a failed frame with
`abort_frame`. A saved `IRenderExtent` can report sizes during callbacks.

The encoder receives resource, buffer and view handles as arguments. A typed
buffer retains only the registered buffer and its layout. Supply a fresh
encoder borrow for creation and each transfer. Keep the group owner alive
until submission. Closing or dropping it revokes subsequent operations.

Build scripts enable `build-support` and use `build::{Module, sources, build}`
for consumer-owned projections. The application decides how to deploy the
resulting binaries and resources, including when Cargo reuses a cached build.
All authored schemas live in this archive, are embedded by the helper and
are reconstructed in each consumer's own `OUT_DIR`. The helper maintains only
the reserved `neocogi-shared-sources` directory. An alias for the outer
`OUT_DIR` is supported. An existing file, link or junction at the reserved
entry fails generation before any pruning. This checkout pins the IDL compiler to
`0.5.0-alpha.1`. Generated Rust refers to the `neocogi_com_sdk` crate.
An independent generator consumer declares `neocogi-com-sdk` directly at the
same version. Rebuild providers and generated consumers together when changing
the toolchain. The schema determines declaration identities and exact signatures.
The sibling `neocogi.renderer`, `neocogi.audio`, `neocogi.shader`,
`neocogi.backend`, `neocogi.platform`, `neocogi.application` and `neocogi.assembly` namespaces
live in matching schema folders. For example, pass
`sources(&[(Module::Audio, "app_projection::audio")])`, declare
`extern crate self as app_projection`, and include `IDL_NEOCOGI_AUDIO` in `audio`.
With all seven namespaces selected, generated cross-namespace references use those
local paths and Contracts is only a build dependency. Reachable namespaces left
out of the selection use their canonical Rust definitions and require Contracts
as a regular dependency. Platform imports its audio service types from the audio
namespace in either case. The application namespace imports the platform window.
Adding callbacks leaves existing window and clipboard identities unchanged.

`render::app::ApplicationSession` owns an exclusive `IApplication` and its window.
Each callback borrows the window, which in turn lends the device. Keep every
device-bound object inside the application. The host drops it before its window,
even on failed initialization or forced release. Linked Rust applications use
`SingleWindow` with the same shutdown order and may return detached CPU results.

`build` publishes `IDL_NEOCOGI_RENDERER`, `IDL_NEOCOGI_AUDIO`, `IDL_NEOCOGI_SHADER`,
`IDL_NEOCOGI_BACKEND`, `IDL_NEOCOGI_ASSEMBLY`, `IDL_NEOCOGI_APPLICATION` and `IDL_NEOCOGI_PLATFORM` for the corresponding canonical modules when generated.
For a consumer-owned module, look up its exact dotted name in the returned
`BuildOutput` values and publish `include` with an alias chosen by the consumer.
This build-script example defines an include for a module with no shared imports.

```rust
use neocogi_platform_contracts::build::{build, sources};

fn main() {
    let request = sources(&[]).unwrap()
        .include_root("schemas")
        .module("app.widgets", "app_projection::widgets");
    let outputs = build(request).unwrap();
    let widgets = outputs.iter().find(|output| output.module_name == "app.widgets").unwrap();
    println!("cargo::rustc-env=APP_WIDGETS_IDL={}", widgets.include.display());
}
```

Declare `extern crate self as app_projection` in the consumer and use
`include!(env!("APP_WIDGETS_IDL"))` inside its `widgets` module. The dotted IDL
name determines its identities independently of the include alias and Rust path.

Generated data values implement `ComSerialize` and `ComDeserialize` when their
fields support persistence. Live COM capabilities cannot be reconstructed
automatically. Callers select a format through `neocogi_com_sdk::serialization::Format`.
The application supplies its chosen codec from `neocogi-com-serialization`.
Tests exercise NCB and JSON, including malformed
documents and owned source/field diagnostics. Deserialization checks representation;
callers still apply the subsystem's semantic validation before admitting resources.

## COM 0.5 ownership and results

Regenerate the bindings and rebuild every caller and provider for ABI v4.
A generated fallible method returns `ComResult<T, NcStatus>`. Use
`.into_result()?` in Rust callers and `ComResult::from_fn` for implementations
that use `?`. The selected error case carries its original status. Creation
reports still own their operation outcome and transfer a successful payload once.

`ComArc` shares a capability. `ComBox` transfers sole ownership. A stream's
`view` and a typed buffer's `underlying_buffer` return a `ComRef` tied to the
receiver. Keep the box in the provider for the entire borrow. Texture uploads
take `InitialGpuData::Some(source.as_com_ref())` or `InitialGpuData::None`
for transparent black. Clipboard operations accept a shared owner borrow so
asynchronous implementations can retain the completion until delivery.
