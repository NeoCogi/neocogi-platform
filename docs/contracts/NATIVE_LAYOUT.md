# Native application staging

`neocogi-platform-dylib` supplies one normal platform shared-library target, including
its built-in S-expression COM shader compiler. Select the backend with
`cargo tools stage-platform --backend glow` (or `vulkan` or `wgpu`). This builds
the normal library and installs the exact Cargo output under the profile's
`lib/`, including when the build is fresh. The tool verifies the package,
features, shared library path and deployed bytes. Run it again to switch
backends or restore a missing deployment. Independent builds of the raw shim
remain available for library consumers and leave deployments unchanged.

The selected CPU writer and graphics implementation ship inside that same
library. Linked applications can also [supply a window or context](RENDER_SURFACES.md#linked-host-attachment).
The application-facing plugin root does not grant host assembly access.

For the workspace `min-size` platform cdylib on `x86_64-unknown-linux-gnu`,
use a linker supporting `-z pack-relative-relocs` and deploy on **glibc 2.36
or newer**. This applies to all three native renderer choices. Check
`readelf -d libnc_platform.so` for `RELR` and `readelf -V libnc_platform.so`
for `GLIBC_ABI_DT_RELR`. The opt-in is specific to this package and profile.
For older systems use a normal release build with a compatible sysroot
and verify the version requirements of every deployed library.

The native examples declare `nc-serialization`
as a target artifact dependency with `artifact = "cdylib"`. Cargo builds the
plugin with the application's profile and supplies only the file to the loader.
On Linux these libraries are `libnc_platform.so` and `libnc_serialization.so`.
The native examples also declare three private target artifacts in both
Platform modes. These are `nc_gltf`, `nc_scene_ncb` and `nc_viewer`. All libraries use the
target's prefix and extension. No build script invokes Cargo.

Build dynamic applications with only `dynamic`. After command-line parsing,
each launch uses one runtime handle from the linked COM host and resolves one
trusted `lib/` directory beside the executable. Integration tests supply Cargo's
explicit staging root. The host pins loaded code for the process lifetime.

For dynamic applications the loader checks both serialization and Platform
for readability before loading either library. Assembly loads serialization
first, checks its `nc.serialization` identity and binds the typed factory once.
The loader then checks the Platform descriptor against any `--backend NAME`
assertion before acquiring its root. Plugin loading uses
`nc_get_plugin_descriptor` and validates the `NCBA` marker and ABI version 4.
The shader compiler lives in Platform and emits the selected backend's format.

Static applications check the compiled backend before registering the linked
Platform. A static NCB viewer registers serialization before Platform. Static
triangle and glTF playback skip serialization. The headless converter and
loader-only tests prepare just the requested file provider, with serialization
for NCB reads and writes. Each document acquires its own codec format.

After Platform acquisition the example host loads the executable-relative
viewer and importer. It checks their identities and acquires typed roots.
The viewer prepares a session from a borrowed scene. The host releases both
the scene and the viewer root before running the session with its Platform.
The session keeps the first attempt's bounded diagnostic after an argument or
presentation failure. A repeat run is rejected without changing that result.
During presentation, each mesh owns its sampled palette stream and each
selected dense material owns one parameter stream. The viewer uploads every
selected material's factors, atlas tiles and frame eye before recording draws.
Each draw captures its mesh palette and its material's parameter version.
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
cargo tools stage-platform --backend glow --target "$TARGET"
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
and opaque SHA-256 fingerprints of the canonical output and package directories.
Use a clean output when migrating to resource receipt version 2. An older,
malformed or relocated receipt fails the build. A deployed copy runs normally
without receipts.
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

### Optional file inventories

`stage_file_slots(manifest, &layout, &[FileSlot { destination, source }])`
shares the resource lock and overlap rules. Each name has a distinct owner
even when absent. `Some(path)` requires a regular file. `None` explicitly
withdraws it. Omission leaves a name alone. File claims and complete subtree
claims cannot be interchanged. No claim covers unlisted siblings. A slot
can refresh from its own verified installed file. It cannot read the receipt,
another reserved file (including absent or pending claims), or any tree root
or descendant. The locked check covers every package and omitted claim before
candidate creation. Unclaimed authored siblings remain usable.

Withdrawal of an installed file requires canonical equality between the
destination root and a known Cargo profile. Aliases of that profile work.
For detached exports and split builds with an unknown profile, choose a fresh
export root when removing files. A missing file already satisfies withdrawal.

Staging checks the installed file against its recorded contents, timestamps,
permissions and available file identity before replacement or removal. Move
unexpected manual files aside and rebuild. A missing required output is
restored. Changed copies use the source modification time so watching
the output does not immediately invalidate the build. An atomic receipt
records the old and proposed stamps before publication. After interruption
retry the build to finish from either endpoint or a missing file. Other
versions fail closed. Staging assumes cooperating writers and provides
per-file publication, with no rollback across the inventory.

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
`cargo tools stage-platform --profile min-size --backend vulkan` before the
matching `cargo run --profile min-size ... --features dynamic` invocation.
Both commands default to dev and must select the same profile and target.
Use `--shader-python` to enable that frontend in the selected provider.
Use `--offline` to require cached dependencies for its build. The tool serializes
selections sharing one target root from the provider build through byte
verification. Avoid independent builds or cleans that could replace the
source during selection. A build failure preserves the previous installation.

Application builds never install Platform. For a deployment in its own Cargo
profile, the loader build script observes the source. If a clean removes the
source, the next build retires only an unchanged mirror identified by the
profile's ownership receipt. Manual and edited libraries survive this check.
When the source is absent the script watches an empty marker. Installation
invalidates the marker, even when the selected bytes are unchanged. The
marker grants no ownership. Missing libraries allow compilation and help.

For separate Cargo build and target directories, set `NEOCOGI_CARGO_PROFILE_DIR`
to the existing absolute final profile directory containing the executables.
Include the target component for explicit targets. The staging command takes
the profile from Cargo's receipt and checks any override against it. The
application build needs the override when it cannot infer that profile.

Use an absolute `NEOCOGI_NATIVE_OUTPUT_DIR` on both commands for a detached
export. Select the same destination for Platform, private plugins and artwork,
then copy the executable to the export root beside `lib/`. Exports outside the
profile persist after source cleanup. Aliases of the profile are mirrors.

The SDK separately opens and validates the admitted path, so admission and
loading are distinct filesystem operations. A readable corrupt or incompatible
library still terminates startup through the SDK's fatal validation policy.
glTF checks the deployment before model import or HDR preparation. Help can run
without a staged library or a graphics device.
