# Native application staging

`neocogi-platform-dylib` supplies one normal platform shared-library target, including
its built-in S-expression COM shader compiler. Build the selected library
with `cargo build -p neocogi-platform-dylib --no-default-features --features glow`
(or vulkan/wgpu). Cargo features select the backend inside the `nc_platform` library.
The application build script stages that normal library from the same Cargo
profile's output directory. The native examples declare `nc-serialization`
as a target artifact dependency with `artifact = "cdylib"`. Cargo builds the
plugin with the application's profile and supplies only the file to the loader.
On Linux these libraries are `libnc_platform.so` and `libnc_serialization.so`.
The native examples also declare three private target artifacts in both
Platform modes. These are `nc_gltf`, `nc_scene_ncb` and `nc_viewer`. All libraries use the
target's prefix and extension. No build script invokes Cargo.

Build dynamic applications with only `dynamic`. Static implementations select
their backend with Cargo features. At startup the executable initializes its
linked COM host. Dynamic assembly checks serialization and Platform for
readability before loading either library. The host
loads serialization first and then Platform through `nc_get_plugin_descriptor`,
checking the `NCBA` marker and ABI version 4. The loader validates the
`nc.serialization` identity and typed factory for NCB and JSON. It reads
the backend from the Platform descriptor. Optional `--backend NAME` verifies
that choice before native initialization or asset work. Neither library has
a fallback. The compiler lives in Platform and emits the selected backend's
required format.

After Platform acquisition the example host loads the executable-relative
viewer and importer. It checks their identities and acquires typed roots.
The viewer prepares a session from a borrowed scene. The host releases both
the scene and the viewer root before running the session with its Platform.
Both modes require `nc_viewer` and the selected importer. NCB playback uses
`nc_scene_ncb` and `nc_serialization` independently of `nc_gltf`. Conversion
requires only `nc_gltf` and `nc_serialization`. Triangle uses no scene or viewer plugins.
See [scene ownership](../../examples/native/gltf/README.md#scene-ownership-and-rendering).

Resource staging and output policy live in `neocogi_platform_contracts::build::layout`,
available through the contracts crate's `build-support` feature on a build dependency.
`stage_resources(manifest, root, &[Resource { source, destination }])` returns
`StagedResources { inputs, outputs }`. Build scripts must emit
`cargo::rerun-if-changed` for both sets and track relevant environment overrides
with `cargo::rerun-if-env-changed`. SDK consumers generate normal Rust code.

The unpublished examples use nightly Cargo artifact dependencies. Cargo gives
the target artifact path to rustc while compiling the loader. The private
`neocogi-example-stage` procedural macro copies that exact file through
`stage_library` and tracks both source and destination. The macro emits no
code or paths into the executable. Published Platform packages remain independent
of this staging helper.

Keep the example plugins in target dependencies. Cargo's build
dependencies use host settings, including `opt-level = 0` by default even under
`min-size`. Target artifacts inherit `opt-level = "z"` and use the same
rebuilt standard library and panic strategy as the viewer.

## Cross-builds

With `TARGET` set to the target triple, use matching profiles on both commands.
Cargo builds the serialization, viewer and scene plugins automatically.
Even `cargo check` of the native examples package needs the target
linker and native libraries to produce the requested shared libraries.

~~~sh
cargo build --locked -p neocogi-platform-dylib --no-default-features --features glow --target "$TARGET"
cargo build --locked -p neocogi-platform-examples --no-default-features --features dynamic --target "$TARGET"
~~~

## Output selection

An absolute NEOCOGI_NATIVE_OUTPUT_DIR takes precedence and requires no build
script or OUT_DIR. A relative override rejects. Without an override, automatic
inference requires the consuming package's OUT_DIR, normally supplied by build.rs.
The closest ancestor with Cargo's .cargo-lock marker is the output root.
Missing prerequisites produce a diagnostic naming both supported choices.
No hashed Cargo path, profile name or target triple is reconstructed.

Runtime code receives library filenames only. It joins those names to the
executable-relative lib directory. Build-time absolute paths do not enter that code.

## Exclusive resource slots

Each stage_resources source => destination mapping owns its entire destination
subtree. Its successful replacement contains exactly the source's regular files
and directories, including empty directories. Removed/renamed source members
disappear from the destination. File-to-directory and directory-to-file changes
are legal for an already owned slot.

Destinations are nonempty normalized relative paths. The output root, parent
traversal, lib and .neocogi-* are reserved. Inputs must be regular files or
directories. Check every component of each supplied input path for symlinks before
canonicalizing it, including paths such as `linked/assets`, `linked/file.txt`
and `linked/.`. Destination symlink ancestry also rejects. Pruning an old child
symlink removes that link without following it. This build-input policy assumes
sources are not concurrently replaced; it is not a filesystem sandbox.

One consuming package may rebuild its exact destination slot using a different
source (including A/B/A feature changes). Different slots cannot overlap by prefix,
even across packages or staging invocations. Duplicates in one invocation reject.
A preexisting destination without an ownership receipt rejects rather than
silently acquiring authority to delete it. Use a clean staging output when
migrating from the former additive copier.

The tool serializes ownership checks and publication across build-script processes
using a filesystem lock. Typed versioned receipts contain relative destinations
and an opaque SHA-256 package-owner fingerprint, not private source paths.
Receipts belong to build output, not the runtime ABI or a plugin registry.

Every candidate is prepared before any mapped output changes. Invalid mappings,
missing sources or copy failures publish none of those candidates. Filesystem
publication errors can leave earlier complete mappings installed; staging does
not promise an atomic transaction across all mappings. Each replacement retains
its old complete output until the candidate is ready, attempts restoration on
rename failure, and preserves recovery storage if restoration also fails.

Validate the complete mapping set before creating any temporary candidate.
The parent directory used for each candidate must be outside every directory
input, including inputs from other instructions and empty input directories.
Otherwise reject with a diagnostic naming the destination and conflicting input;
installed outputs and ownership receipts remain unchanged. This prevents both
copying a candidate into another mapping and recursively copying an output
located inside its own source. Candidate directories remain siblings of their
destinations to preserve rename-based replacement on the same filesystem.
An already owned input equal to its destination is allowed when its temporary
sibling is outside that input. Validation does not reject all input/output equality.

Unchanged snapshots preserve deployed file timestamps. Cargo rerun directives
track source and output files/directories. Removing outputs or changing input
membership reruns the build script and restores the exact snapshot. Removing a
mapping entirely requires clean packaging; a build script that no longer invokes
that mapping cannot retire its old slot automatically.

File equality compares size/permissions and streams bytes through fixed 8 KiB
buffers per input. New candidates copy directly; unchanged outputs keep their
timestamps. The no-concurrent-source-mutation and per-mapping publication rules
still apply. The SDK retains the filesystem/resource regressions, and extracted
package qualification exercises a real consumer build script on stable Rust.

## Missing development artifacts

Each required plugin must be a readable regular file. Failed admission returns
an owned `RenderError` with `NC_E_LOAD_FAILED` and the selected path. For a
missing scene library, rebuild the native examples and redeploy `lib/`. For
Platform and serialization, the diagnostic includes a preparation command.
Unknown backend names reject before loading, and a mismatched requested backend
reports the actual descriptor and required rebuild.
The build-script hint records only a known Cargo profile name, without embedding
private build paths. `debug` maps to Cargo's `dev` profile. For min-size Vulkan, run
`cargo build --profile min-size -p neocogi-platform-dylib --no-default-features --features vulkan` before the
matching `cargo run --profile min-size ... --features dynamic` invocation.
Both commands default to dev and must select the same profile/target. The loader
tracks library inputs and staged outputs. Rebuilding a shim refreshes
its deployed copy, and deleting a staged output causes restoration on the next
application build. The Cargo development profile mirrors a missing shim by
retiring its exact, unchanged staged copy. A receipt identifies the file
published by this profile. If the source is missing, an unowned or edited
destination is preserved. A present or rebuilt source refreshes the staged copy.
Missing inputs allow compilation and help, and an absent deployed library
returns the preparation error at acquisition.

When Cargo stores intermediate files separately, set `NEOCOGI_CARGO_PROFILE_DIR`
to the existing absolute final profile directory that contains both the ordinary
shim artifact and Cargo's application output. Include the target directory for
explicit cross-target or host-target builds. If a final profile cannot be found,
the build warns and skips provider staging. Help remains usable, and acquisition
reports how to supply the profile. Artwork stages to the same destination as the
libraries by default. An explicit destination alone suffices for artwork and
target artifact export. Prebuilt Platform still requires a known profile.

A distinct absolute `NEOCOGI_NATIVE_OUTPUT_DIR` stages a detached export. The
export retains a prebuilt library if its Cargo input disappears. Cargo still writes
the executable into the profile directory. Copy the executable to the export
root to run with its adjacent staged `lib` directory.
The SDK separately opens and validates the admitted path, so admission and
loading are distinct filesystem operations. A readable corrupt or incompatible
library still terminates startup through the SDK's fatal validation policy.
glTF checks the deployment before model import or HDR preparation. Help can run
without a staged library or a graphics device.
