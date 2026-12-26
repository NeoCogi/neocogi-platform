# Native application staging

Run `cargo xtask build --backend glow` to build and deploy the native applications.
Choose `glow`, `vulkan` or `wgpu`. By default the application links Platform.
Add `--dynamic` to build the selected Platform library with the same
backend, profile and target. The application itself then has no backend feature.

~~~sh
cargo xtask fetch-gltf-examples
cargo xtask build --dynamic --backend vulkan --profile min-size
target/min-size/gltf_brainstem --backend vulkan --frames 3
~~~

The task requests Cargo JSON messages. It checks the selected workspace members,
features, target kinds, final executable paths and intermediate plugin paths.
It requires the locked registry serialization artifact. Each invocation stages
the target plugins and local artwork, including when Cargo reuses every binary.
Raw Cargo commands can replace executables and other compiler outputs in
the profile. They leave deployed libraries and artwork unchanged.
Repeat the task after changing inputs, switching configuration or cleaning
individual packages. Only explicit fetching uses the network for artwork.

Use `cargo xtask stage-platform --backend glow` to replace just the Platform
library of an existing dynamic deployment. It checks the artifact and deployed
bytes, including for a cached build. Match the application's profile and target.
This command can also prepare the library before the application exists.

Both tasks build Platform with Cargo's target and build directories set to
`.neocogi-platform/` under the active target directory. This cache is shared
across task invocations. With `--extended-rendering` both commands instead
select `.neocogi-platform/extended-rendering/`. The selected root is stripped
before mapping Cargo's target and profile suffix to the public application.
The option applies to the provider and to static examples. Dynamic examples
use the same interfaces and do not need to be rebuilt to switch providers.
Each cache's first build can recompile dependencies already
present in the application's cache. Cargo reports the selected library path.
The task preserves the target and profile directories relative to the cache
when locating the application. A full build also checks that location against
the executable paths reported by Cargo.

For example, a dynamic Linux `min-size` deployment uses
`target/min-size/lib/libnc_platform.so`. A direct
`cargo build -p neocogi-platform-dylib --profile min-size` still produces
`target/min-size/libnc_platform.so`. The tasks leave that file alone, including
one left by an older task. Package the copy under `lib/`. A full `cargo clean`
removes both caches and any deployment inside the target directory.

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
trusted `lib/` directory beside the executable. Integration tests prepare
private fixtures from the target artifacts. Relocation tests copy the explicit
deployment. The host pins loaded code for the process lifetime.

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

## Deployment tasks for SDK consumers

Enable `build-support` on the contracts dependency of a separate Rust task.
Keep NCIDL generation in the consuming application's `build.rs`. An explicit
task can use the same APIs on stable Cargo without the repository's nightly
artifact dependencies.

1. Build the requested application and inspect the resulting artifacts.
2. Select a `CargoLayout` with the actual final profile and destination.
3. Call `stage_resources(manifest, root, resources)` for exclusive trees and
   `stage_file_slots(manifest, &layout, slots)` for named files. Both return
   `io::Result<()>`. Run them every time and propagate any error.
4. Launch or distribute only after all requested stages succeed.

Cargo may skip an earlier configuration's build script even after a later
configuration changed the same directory. File timestamps cannot express all
changes, especially withdrawal. Deployment therefore has no Cargo watch list.
The task always validates source paths again, including components that
canonicalization would discard. See the [independent task](../../xtask/package-xtask/src/main.rs)
used by package qualification.

Keep the example plugins in target dependencies. Cargo's build
dependencies use host settings, including `opt-level = 0` by default even under
`min-size`. Target artifacts inherit `opt-level = "z"` and use the same
rebuilt standard library and panic strategy as the viewer.

## Cross-builds

Use `cargo xtask build --dynamic --backend glow --target "$TARGET"`.
The linker and native dependencies must be available even when checking
the example package, since Cargo produces the target cdylibs. Library names
come from the target artifacts, including Windows DLLs and macOS dylibs.

## Output selection

By default executables, `lib/` and `assets/gltf/` share the final profile
directory reported by Cargo. Split build and target directories are supported.
`NEOCOGI_CARGO_PROFILE_DIR`, when supplied, must name the same existing
absolute profile directory. Use the full path including an explicit target
triple. The optional override also supplies a profile name for loader hints
when a build script cannot infer it.

Set `NEOCOGI_NATIVE_OUTPUT_DIR` to an absolute directory for a detached export.
Choose a directory outside the private Platform cache.
The task copies the requested executables alongside their libraries and assets.
An alias for the profile selects that same deployment. A separate export persists
after Cargo cleanup. Use a fresh export for a different inventory or assembly.
Applications locate their libraries beside the running executable and receive
no build or checkout paths.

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

The tool serializes ownership checks and publication across deployment tasks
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

Unchanged snapshots preserve deployed timestamps. Every explicit deployment
restores missing members and reflects input membership changes. Use a fresh
output if a mapping is removed entirely.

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
restored. Changed copies retain the source modification time.

An atomic receipt records the old and proposed stamps before publication. After interruption
retry the task to finish from either endpoint or a missing file. Other
versions fail closed. Staging assumes cooperating writers and provides
per-file publication, with no rollback across the inventory.

File equality compares size/permissions and streams bytes through fixed 8 KiB
buffers per input. New candidates copy directly; unchanged outputs keep their
timestamps. The no-concurrent-source-mutation and per-mapping publication rules
still apply. Package qualification runs the independent deployment task with stable and
nightly Cargo. Switching `A → B → A` in a shared profile must restore A and
withdraw B's optional file even with older or equal timestamps. An unchanged
repeat must leave installed files intact.

## Missing development artifacts

Each required plugin must be a readable regular file. Failed admission returns
an owned `RenderError` with `NC_E_LOAD_FAILED` and the selected path.
Run `cargo xtask build` with the matching assembly, backend, target and profile
to restore missing plugins. A requested backend must match the deployed
descriptor. The loader embeds only a known profile name for its diagnostic.
`debug` maps to `dev`. Use `--shader-python` to enable that frontend and
`--offline` to require cached build dependencies.

The build and Platform-only tasks serialize selections sharing one target
root from compilation through deployment. Avoid concurrent raw builds or
cleans that could replace inputs. An application build cannot retire a
previous deployment. Partial Cargo cleanup may leave a working older library.
Run the task again before launching. Both tasks use `stage_library` to install
Platform in `lib/` and verify the installed bytes. They create no mirror receipt.
SDK callers can still pair `mirror_library` with `observe_library` to retire
their own unchanged copy after removing its source. Give such mirrors their
own destination so an old receipt cannot retire an identical task deployment.
A pre-deployment compilation failure
does not copy any new plugins or resources. After an interrupted deployment
rerun the task to finish. Missing libraries allow compilation and help.

The SDK separately opens and validates the admitted path, so admission and
loading are distinct filesystem operations. A readable corrupt or incompatible
library still terminates startup through the SDK's fatal validation policy.
glTF checks the deployment before model import or HDR preparation. Help can run
without a staged library or a graphics device.
