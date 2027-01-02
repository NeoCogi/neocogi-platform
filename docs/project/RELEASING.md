# Preparing and publishing Platform packages

The provisional Platform candidate is **0.5.0-alpha.1**. Confirm the version,
registry availability and tag before release. A local version change does
not publish a crate or create a tag. The release set contains three packages.

1. `neocogi-platform-contracts`: schemas, generated bindings, shared types, limits, validation and build support.
2. `neocogi-platform`: renderer SDK with optional backends, owned compiler and hosting.
3. `neocogi-platform-dylib`: final platform libraries including renderer-owned compilation.

All example, test and tool packages remain `publish = false`. This supersedes
the eleven-package release layout. The contracts archive supplies schema generation. Applications own deployment. Implementation
modules belong to the SDK archive. There are no private path
or Git dependencies hidden behind a facade. All internal registry requirements
pin the same exact release version.

`check-packages` verifies literal requirements before resolving the extracted
manifests. It checks normal, build, dev and target dependencies by real package
name, including aliases and both test consumers. Keep all eight marked README
examples as complete TOML blocks. Registry examples have no source override.
Checkout examples add the matching relative path while retaining the pin.
The SDK and shim each need an unconditional normal dependency on the previous
crate in release order. A matching Cargo.lock alone cannot prove these rules.

Platform `0.5.0-alpha.1` uses COM/IDL `0.5.0-alpha.1`. Upgrade contracts, SDK and
shims together, regenerate consumers against `neocogi-com-sdk` and rebuild all
hosts and providers. The platform shim exports `nc_get_plugin_descriptor`.
The host validates the ABI v4 descriptor and service tables before acquisition.
Acquire a typed root through the registered plugin using the exact interface
identity and signature.
See the [release history](HISTORY.md) for previous COM baselines.

## Renderer ABI transition

Rebuild the provider, contracts, generated consumers and all examples together.
Removing the renderer budget, changing resource constructors and extending
`GpuLimits` with the append buffer and graphics submission counts changed the
generated signatures. The nominal interface IDs and COM runtime ABI remain
unchanged. Verify the digest pins in
`crates/platform-contracts/tests/application_identity.rs`, require rejection
of older providers (see [acceptance checks](../contracts/RENDER_SURFACES.md#acceptance-checks))
and run the independently generated and mixed canonical archive consumers.
A matching nominal interface ID alone is insufficient.

## Package inputs and verification

The contracts archive owns all authored NCIDL files, its generation build.rs,
compiled Rust bindings, shared helpers and optional build-support APIs. The SDK
archive owns implementations and focused tests without a build script or copies
of generated bindings. Dynamic/build consumers use only the contracts crate; it has
no SDK, Naga, SDL or graphics dependency in any feature configuration. The shim
archive exposes one normal `nc_platform` cdylib target. Its selected backend
feature controls the implementation while its filename remains backend-independent.

All packages include their README and combined license notices. The SDK and shim
also include `docs/images`, screenshot credits/license notices and the saved
limited shader benchmark in `docs/benchmarks`. Their READMEs contain standalone
static/dynamic setup, feature selection and repository example commands. Release
inspection rejects either archive if any required documentation asset is missing.
Before building either consumer, qualification compares all eight shared files
in the extracted SDK and shim byte for byte. If one differs, update the shim
from the canonical SDK copy and rebuild both archives.
The root README links directly to the SDK's images and measurement report.

Each package ships its own README. Keep links to external repository guides
absolute and use package-local paths for included assets. For a release,
every repository link in the SDK and shim guides must use the exact
`v<version>` tag. A development version ending in `-wip` uses its
`<major>.<minor>-wip` branch. The checker verifies each required destination
and heading against the local tree after inspecting the packaged READMEs.
It performs no network lookup for these links.
The [documentation index](../README.md) points to current contracts and
architecture, examples, tools and maintainer release/history records in the
repository. Git source archives include these tracked documents. Keep worked
examples with their current contract and record replaced APIs in
[history](HISTORY.md), retiring separate migration guides after preserving their
useful content.

Run:

```sh
cargo fetch --locked
cargo check --locked --workspace --all-targets
cargo test --locked -p neocogi-platform-contracts --features build-support,test-support
cargo test --locked -p neocogi-platform --features test-support
cargo test --locked -p xtask
cargo xtask check-packages --offline --stable-toolchain stable --allow-dirty
```

Omit `--allow-dirty` for release qualification. The checker constructs all three real
archives together, rejects unexpected release packages and duplicate schema
ownership, extracts them outside this checkout and uses only extracted contents
for internal registry patches. Archive membership is checked by path component
on Linux and Windows, including the manifest and nested documentation files.
Only regular files satisfy required entries. Duplicate normalized names across
files and directories are rejected. A literal backslash in a Unix file name
stays part of that name.

The checker selects the source workspace from the
invocation directory and uses Cargo configuration from that directory. A direct
tools executable can select the workspace and Cargo configuration directory with
`--workspace PATH`. Qualification resolves the OS temporary parent and rejects
locations inside the selected checkout, including aliases that resolve there,
before packaging or building consumers. If the temporary parent is inside it, set
`TMPDIR` on Unix or `TMP`/`TEMP` on Windows to a directory outside it.
The extracted Cargo commands use that same canonical parent for temporary files.
The checker retains inherited Cargo registry, cache and toolchain configuration.
Each run packages the entire release set in one Cargo command with a private
target and build directory. It reads each compressed archive once and inspects
and unpacks those owned bytes. The run keeps its build outputs under Cargo's
configured target in a private directory and removes that directory and the
extracted workspace when it finishes. It checks the effective Cargo resolution under
each qualification toolchain before compiling the extracted workspace and
rejects any internal package selected from another manifest, including
same-version developer overlays. The resolved lockfile is used for every build.
On each selected toolchain the checker also runs `cargo rustdoc --lib` for
each extracted package, including the cdylib. Broken intra-doc links in the
generated interfaces or library documentation fail qualification.
It builds the extracted workspace targets in separate disposable target and
intermediate directories owned by the qualification run,
runs the contracts and focused SDK tests, and executes independent generated COM
consumers. Both load the selected shared library by its reported path. The
mixed-projection caller also verifies retained shader data. Deployment tests
run separately in the private xtask suite. No installation helper ships in
the contracts archive.

Qualification also builds the shim as a nonmember registry-style dependency with ordinary `cargo build --lib`,
reads Cargo's artifact receipt, and inspects the actual library's descriptor
and root signature against the independently generated COM bindings. The receipt
must match the selected shim package ID, its extracted manifest and the private
output directory. The
consumer then loads the library and uses a second handle to the linked host
to acquire its root and call the built-in compiler. Both consumers also call the
packaged Platform audio service. The mixed caller uses canonical audio types and
the build-only caller uses seven local namespaces with custom Rust locators and
two consumer-owned namespaces with distinct include aliases.
The optional `--stable-toolchain stable` run builds the shim and both callers
outside the repository's nightly configuration. It also runs a locked
`cargo check -p neocogi-platform --tests` against the extracted SDK with its
default Glow backend. This catches inference errors in shipped test sources
that ordinary applications never compile. Test execution remains on the
primary toolchain.

Package CI requests that stable run on Linux and x86-64 Windows MSVC.
Windows also checks each SDK backend separately, the default shim and the
wgpu SDK test targets with default features disabled. Use the MSVC SDL2
library directory for linking and put the DLL directory on `PATH` for
executables that import SDL2 directly. For dynamic SDL2, set
`NEOCOGI_PACKAGE_SDL2_DLL` to the absolute path of the matching trusted DLL
before invoking `cargo xtask check-packages`. For example, CI uses

```powershell
$env:NEOCOGI_PACKAGE_SDL2_DLL = Join-Path $env:VCPKG_INSTALLATION_ROOT 'installed/x64-windows/bin/SDL2.dll'
```

The local projection consumer links only the COM runtime. When it opens
`nc_platform.dll` in a fresh process, the COM host searches the plugin's
directory and System32 for imports. Adding a directory to `PATH` alone
cannot supply SDL2 for that load. Qualification stages the selected file
beside each verified provider in the temporary consumer target. Omitting the
variable leaves dependency resolution to the existing loader rules.
No SDL2 binary enters the published archives. Applications remain responsible
for deploying their native dependencies.

Keep the private qualification directory names short. Cargo can repeat
long crate names in the directory and filename of a single MSVC object.
Each run owns a random `q-*` directory under the configured Cargo target
with separate `p` (package) and `c` (consumer) outputs. Windows package
CI passes `--verbose` to rustc so a failed link lists the object paths.
For unusually deep checkouts, set `CARGO_TARGET_DIR` to a short writable
path before qualification.

The independent Win32 clipboard tests still need an interactive desktop.
Local runs can omit the stable option for primary-only qualification.

Pushes to `0.5-wip` run the Rust workflow. Its Windows scene job runs
the glTF resolver and dynamic loader and converter tests on x64 MSVC in
both the test and min-size profiles. The fixtures use conflicting working
directories and local drive paths. They require no downloaded models or
display. The job also builds the min-size Platform DLL. Windows x64
requires unwind tables even with immediate abort, so its target flags
override the general min-size setting. Keep the DLL package flags free
of unwind-table overrides. Cargo passes those flags to its host build
script, which gets no target override with an explicit `--target`. On
Windows x64 the target flags also disable LLVM machine outlining to
preserve valid structured exception handling directives in the DLL.
Exercise the full DLL build because `cargo check` skips code generation.

Native builds require SDL2 development libraries; Vulkan needs its loader.
The development workspace uses the rolling nightly toolchain for build-std and its min-size
profile, independently of the package architecture. Build-only APIs use stable
Rust and have no proc-macro tracking or Cargo artifact-dependency requirement.

## Deployment and publication

Before dynamic acceptance, run `cargo xtask build --dynamic --backend glow`
(or vulkan/wgpu) with the intended target and profile. Repeat the task for
each backend switch, including a return to a cached build.

Optional runtime `--backend` verifies that choice. Qualify automatic descriptor identification and
mismatched requests before asset/HDR work. Copy the executable with its `lib` and optional assets
folders. Verify the linked host loads both `nc_serialization` and the selected
`nc_platform`, then exercise the NCB and JSON round trips. Exercise `nc_viewer`
with `nc_gltf` and `nc_scene_ncb` after relocation. Check NCB playback with
the source file and glTF importer removed. Every crate under `examples/`
remains private. The renderer owns
compilation and has no external compiler plugin dependency. See [native staging](../contracts/NATIVE_LAYOUT.md).

### Candidate and tag verification

Update the workspace version, exact internal requirements, lockfile and the
three manifests under `xtask/package-*` together. Update the root and packaged
READMEs and the history entry. Keep the COM dependency versions independent.
Qualify a clean commit including all native and browser checks. Verify the
three archives together without uploading them.

```sh
cargo publish --dry-run --locked --registry crates-io \
  -p neocogi-platform-contracts -p neocogi-platform -p neocogi-platform-dylib
```

For a pre-upload check, copy each registry example into its own workspace
outside the checkout. Temporarily patch only the required Platform crates
to the inspected, extracted archives. Check each manifest path and version
with `cargo metadata`. Run the linked program and the contracts-only host
with the library built by the deployment package. Both programs must emit
nonempty GLSL ES3. Confirm the dynamic host graph excludes the renderer SDK.

When the release owner makes the reviewed tag public, verify it before
uploading. In a fresh clone, compare the peeled tag with the recorded
candidate commit. A lightweight tag resolves directly to that commit.

```sh
tag=v0.5.0-alpha.1
git ls-remote --tags origin "refs/tags/$tag" "refs/tags/$tag^{}"
git fetch origin "refs/tags/$tag:refs/tags/$tag"
git rev-parse "refs/tags/$tag^{commit}"
```

Stop on a missing or mismatched tag. Recheck the guide destinations on
the tagged tree. Keep released tags immutable.

### Publication order

Publication remains a separate explicit action. Publish the contracts crate first, then the SDK, then the shim, waiting for each
dependency version to appear in the crates.io index before publishing its consumer.
COM, host, serialization and IDL dependencies pin the published `0.5.0-alpha.1`.
A successful `--list` or `--no-verify` alone is insufficient release evidence.
After indexing, run the README examples in fresh projects without patches
or local paths and verify all Platform sources come from crates.io.

Shader qualification includes isolated `wgpu`, `vulkan` and `glow` renderer
builds. The compiler is builtin; renderer features select their output writers.
`shader-python` is the only shader feature. Stage the normal platform library
including its compiler. Requests never select an output; results identify it for
backend validation. Rebuild generated consumers and platforms after contract or
COM/IDL toolchain changes.

Run `cargo test -p neocogi-platform --no-default-features --features wgpu
--test shader_targets` and repeat with `vulkan` and `glow`. Also run with ordinary defaults to verify Glow selection. These runs
omit `test-support` so the virtual WGSL renderer cannot mask disabled outputs.
The single backend code getter preserves encoding and ownership. Missing code
propagates without fallback, wrong targets reject before code acquisition, and
invalid UTF-8 rejects for either text target.

Invalid zero/multiple renderer selections are compile-time errors. Identical target-free
requests on different fixed-format compiler instances must keep their configured
outputs after validation and artifact size failures. Resource regressions reject an
otherwise consistent result for another backend without publishing a shader or
retaining rejected exports. The independent archive consumer generates the merged
renderer schema and exercises result-target validation through the SDK reader.
