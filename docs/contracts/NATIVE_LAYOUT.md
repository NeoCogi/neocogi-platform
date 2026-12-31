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
across task invocations. The task strips the private root
before mapping Cargo's target and profile suffix to the public application.
The optional `--shader-python` switch enables the provider parser and selects
Python shaders in the examples, including dynamic clients. When switching
backends, stage a provider with the same shader support. Changing only
the backend leaves the dynamic client reusable.
The first private build can recompile dependencies already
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
During presentation, the viewer appends a joint palette for each draw and
one parameter block for each selected material. Each material retains its
current parameters across all dependent draws in the frame.
Each draw captures its mesh palette and its material's parameter version.
Both modes require `nc_viewer` and the selected importer. NCB playback uses
`nc_scene_ncb` and `nc_serialization` independently of `nc_gltf`. Conversion
requires only `nc_gltf` and `nc_serialization`. Triangle uses no scene or viewer plugins.
See [scene ownership](../../examples/native/gltf/README.md#scene-ownership-and-rendering).

## Application ownership

The application chooses its installer, destination layout and asset names.
Use contracts' `build-support` for NCIDL generation in OUT_DIR. Read artifact
paths from Cargo, install the requested files after successful compilation
including cache hits, and launch only after the application has verified
its selection. The remaining policies here apply to the repository examples.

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

## Private example inventory

The example task owns only the selected executable copies, named libraries
under `lib/` and explicit [artwork and license files](../../examples/native/gltf/artwork.rs)
under `assets/gltf/`. No task acquires a directory tree. A second application's
files and the viewer's runtime cache remain untouched. Profiling separately
prepares a fresh private draft and may include a known authored IBL cache.

The installer accepts exact portable ASCII names from this fixed list and
Cargo's selected artifact names. Every managed component must have consistent
spelling on disk, even on a case-sensitive volume. Case variants, links,
ambiguous aliases and overlapping requests fail before replacement. Source
and checkout paths retain native spelling. Keep sources stable during copies.

Only explicit absence of managed artwork in a verified Cargo profile
withdraws a file. Omission leaves siblings alone. Detached exports require
a fresh root for removal. A per-output lock coordinates cooperating tasks.
`.neocogi-examples.json` tracks exact file stamps and interrupted replacements
for this physical root. An unrecognized or edited file stops installation.
Move manual files aside first. Use a clean profile or a fresh export for
earlier layout or mirror records. Runtime loading needs no installation state.

Unix copies preserve the source mode, including executable bits. On Windows,
example copies stay writable even when the source is read-only. Changing an
installed file's read-only flag counts as a manual edit. The installer
records the volume serial number and file index from the open Windows
file. Windows can preserve a deleted file's creation time when installing
a new file at the same name. Only the pending replacement may acquire a
different creation time. Its file identity, contents, modification time
and read-only flag must still match. The installed record retains the
actual creation time. Older Windows records without file identities
require a clean profile or a fresh export.

The task prepares complete temporary siblings and records the allowed old
and new versions before renaming. Unchanged files retain timestamps. Missing
inputs or invalid mappings fail preparation. A late I/O error can leave earlier
files installed. Rerun the same command to resume from an expected version
or a missing file. A third version needs manual resolution.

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
Run the task again before launching. Both tasks verify the installed bytes.
A pre-deployment compilation failure
does not copy any new plugins or resources. After an interrupted deployment
rerun the task to finish. Missing libraries allow compilation and help.

The SDK separately opens and validates the admitted path, so admission and
loading are distinct filesystem operations. A readable corrupt or incompatible
library still terminates startup through the SDK's fatal validation policy.
glTF checks the deployment before model import or HDR preparation. Help can run
without a staged library or a graphics device.
