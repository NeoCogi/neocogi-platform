# What keeps a rendered frame alive?

> **Historical snapshot.** The renderer has since removed device quotas,
> accounting objects and cached command arrays. For current lifetime rules,
> see [resource ownership](RENDERER_RESOURCE_LIFETIME.md) and
> [application resource policy](../contracts/RENDER_SURFACES.md#application-resource-policy).

**Renderer at `73b7f06`** · [All objects and their owners](RENDERER_OBJECTS.md) · [Explore incoming and outgoing references offline](RENDERER_OWNERSHIP.html) · [Renderer design limits](RENDERER_LIMITS.md)

Start with the **one window, one device** tree. Then follow a single set of vertex bytes through the second diagram. The tree explains who can issue commands. The second diagram explains who can prevent reuse. These are different questions.

This describes the renderer at the design baseline and the direct Rust backend entry points where they affect ownership. It covers the objects that cross lifetime boundaries, their containers and significant temporary values. It groups scalar descriptors, error wrappers and backend-specific fields by function. Internal allocations made by a graphics driver are opaque. No change to the API or execution model is assumed.

| If you mean… | The relevant object is… | Its boundary is… |
| --- | --- | --- |
| The time between two iterations of the application loop | Application state | An application decision. The renderer has no global frame clock |
| The interval during which draws can be recorded | Recording frame and current view | End, abort or abandonment |
| The commands to replay | Block | Last owner of that command data |
| The ordered work requested from the device | Batch or single operation | One attempt, followed by retained inputs if issued |
| A display image being presented | Acquired drawable or swapchain image | Presentation and later availability of that image |
| GPU work still accessing resources | Backend submitted owners and completion evidence | Actual observed progress for those commands |
| Pixels or query results the application can still read | Device work record and live receipt | Completion plus consumer release |

## 1. Ownership tree

Indentation denotes containment or the primary owner. A dotted arrow is a borrow or weak lookup. A double arrow indicates an additional strong reference. The same object can appear under more than one strong owner. Alternatives in brackets depend on the selected backend or operation.

~~~text
Application
├─ Platform root → constructs windows and arranges input registration
├─ WindowObject                                      one per window or mounted canvas
│  ├─ input registration or browser listeners, extent observer
│  ├─ ComBox<IRenderDevice>                          sole execution owner
│  │  └─ Device<B, D>
│  │     ├─ RenderState<B>                          one CPU recorder
│  │     │  ├─ Idle | Recording(frame key, counters, current view)
│  │     │  │  └─ [Recorder | committed Rc<Block> | terminal view state]
│  │     │  └─ prepared                            reusable vector of block references
│  │     ├─ ResourceManager<B>                      one set of device-local tables
│  │     │  ├─ buffers, pages, writers, geometries
│  │     │  ├─ GPU textures, samplers, shaders, pipelines
│  │     │  ├─ attachments, image histories, surfaces, exported textures
│  │     │  ├─ frame and view registrations, sealed blocks, batch builders
│  │     │  └─ converted vertex data and blit resources
│  │     ├─ completion::Queue                       public operation records
│  │     │  └─ Work[] → state, proof while needed, optional pixels and query results
│  │     ├─ [staging] and [export]                  private asynchronous reads
│  │     ├─ account and blit_account                public and internal budgets
│  │     ├─ D                                       one concrete driver
│  │     │  ├─ ⇒ Core                               native context or device
│  │     │  ├─ executor → pending, submitted, retirement and backend caches
│  │     │  └─ presentation + [separate Vulkan offscreen commands]
│  │     └─ limits, formats, identity, compiler, extent source, cached success
│  └─ host window or DOM mount                      torn down after graphics
├─ handles → registration markers, [device identity], [specific charge]
├─ streams → block handles                          chosen by application
└─ submission receipts → report markers and acceptance information

window interfaces ···> device, host, encoder, targets, transfers, completion
table index       ···> registration marker owned by handle
extent observer   ···> extent source owned by device
completion queue  ···> public receipt marker
~~~

The window lends access to the same device through several interfaces. Returning a borrowed interface ends access through that borrow. It destroys no GPU resource. A device identity token can outlive the window but cannot run commands. Device teardown revokes the extent source. A separately retained native allocation can keep its low-level core alive without restoring the window, device tables or presentation authority.

Sources include [window fields](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/platform/implementation.rs#L200), [forwarding](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/platform/forward.rs#L59), [device fields](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/mod.rs#L157), [extent](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/execute.rs#L33) and [resource tables](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource.rs#L325).

### What the application actually owns

~~~text
app buffer handle ──owns──> registration A <··· buffer table index
                                                 │
                                                 └─ BufferObject → LinearStorage
                                                                    ├─ ⇒ version 0
app page handle ──owns──> registration B <··· page table → Page ─────┼─ ⇒ version 1
                                                                    └─ ⇒ version 2
geometry table → Geometry → vertex stream ──────────────────────────────⇒ version 1
                         └─ private indices → separate storage

block table ────┐
builder entry ──┼─⇒ Block → Draw → VertexBinding ───────────────────────⇒ version 1
pending inputs ─┘           ├─ ⇒ index version, uniform versions
                            ├─ ⇒ pipeline version ⇒ two shader versions
                            └─ ⇒ sampler + texture version, or earlier pass selection

version 1 → content identity + initialized bytes + native slot ⇒ native backing
native prepared draw ─────────────────────────────────────────⇒ same backing
backend submitted record ⇒ prepared draw
~~~

In this example, releasing the buffer handle invalidates A. The table can collect the buffer object. The page, geometry and draw still retain version 1 independently, and native commands can retain the backing after all three let go. Conversely, an otherwise idle backing can remain allocated in its parent for reuse. **Release of a name, permission to overwrite bytes, and destruction of the allocation are three distinct events.**

| Logical object | What it groups or names | What can stay alive after its public handle goes away? |
| --- | --- | --- |
| Buffer | Fixed descriptor, storage identity and one or three backing slots | Specific revisions through pages, geometry, draws, transfers or pending native use |
| Page | A registration for one version. An upload page can also have a writer | That revision and its captured byte ranges. The writer owns mutable bytes until seal |
| Geometry | Vertex spans, primitive and ranges, optional private index storage | Draws keep selected vertex and index bindings. Geometry has no ownership of the public vertex buffer handle |
| Pipeline | Vertex and fragment shader versions, fixed state, compatible target description and derived variants | A recorded draw retains the pipeline version. A prepared command retains its native variant |
| Texture and sampler | Authored or imported image versions, optional mip interval, separate immutable sampling state | Draws can keep an older revision and its sampler, or a selected interval with the source |
| Attachment | Storage identity, metadata for each mip and slice, latest stored image per plane | Surface selections and pass inputs retain private storage identity. Exports can retain image versions independently |
| Surface | A target definition for presentation, a convenience image, or a set of explicit attachment selections | Blocks and batches can retain the target. The latest convenience image can also have external owners |
| Exported `ITexture` | A specific native image or a packed snapshot, with allowed usages | An imported `IGpuTexture` may retain that payload. An export does not track later writes |
| Block | Immutable commands, target, operations and charges | Builder entries, execution inputs and prepared work retain what they captured |
| Batch | Ordered pass and blit descriptions captured at add time | An accepted operation retains selected inputs. The consumed builder is unusable |
| Submission | Acceptance, identity for lookup and access to later results | Native work can still be pending after receipt drop. A retained receipt can keep results after execution |

See [registration lookup](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource.rs#L122), [linear storage](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/buffer.rs#L149), [geometry](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/geometry.rs#L40), [bindings](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/command.rs#L10), [attachment planes](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/attachment.rs#L23) and [submission state](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/completion.rs#L20).

## 2. What is created and destroyed each frame?

The simplest example records one view, takes its block, ends recording, then calls `render_window`. See [native triangle](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/examples/native/triangle.rs#L86). The application can instead keep the block for many presentations, take several blocks in one recording, or issue a copy with no recording at all.

~~~text
CPU frame     begin_frame ── begin_view ── draw ── end_view ── take_block ── end_frame
CPU recorder                 [ mutable state       )
sealed data                                        [ Block ──────────────────────────…]
stream                                                        [ handle ──────────────…]
builder                                                               [ add … submit )
preparation                                                                   [    )
native queue                                                                      [──…]
public result                                                                     [──────…]
~~~

The timeline shows one possible order. `end_frame` submits **zero** GPU commands. The sealed block crosses this boundary only if taken. An outstanding committed view prevents a successful `end_frame`.

| Event | Fresh or temporary objects | What is transferred or reused | What ends here |
| --- | --- | --- | --- |
| `begin_frame` | Frame handle, marker, weak key, reset frame counters | Device recording enum and table capacity | Previous abandoned session on observation |
| `begin_view` | View handle and quota, recorder, bounded stack, binding arrays, scope state, command list | Target reference and detached target layout | Previous resolved view state can be replaced |
| Bind and push | Weak resource keys, byte ranges, stack entries, pass selections | Recorder slots | Pop or overwrite releases the recorded binding. Ordinary weak bindings do not pin storage |
| Draw or regional clear | Actual command, cost and selected bindings, sometimes converted data or metadata | Current versions, target and pipeline. An empty operation can produce no command | Temporary lookups and validation. Later rebinding does not rewrite earlier commands |
| `end_view` | One shared immutable block for a balanced view | Command list, operation ranges, target and charges move into it | Recorder, weak binding arrays, stack and view-local lookup state |
| `take_block` | Public block wrapper and table entry | Same block, moved out of current view | Committed slot. No pixel data is produced |
| `end_frame` or `abort_frame` | No backend frame required | Device returns to idle | Active session and any aborted private state. Taken blocks survive. Caller still owns handles |
| Read a stream or `add_pass` | Invocation checks, per-occurrence references, explicit entry storage | Synchronous scratch capacity or an owned entry list. Consumption seals referenced writers as required | Callback borrows. Stream can be released after capture |
| Submit | Preflight, tentative histories, per-pass descriptors, output versions, optional query/readback state, prepared commands | Cached backings and variants. Explicit builder list is consumed on authenticated attempt | Temporary validation. Rejection drops unissued state subject to the exceptions below |
| Backend issue | Native commands, synchronization and submitted owners as needed | Backend command slots and caches where available | Recording into that command list. Successful issue can precede presentation failure |
| Observe completion | Optional pixel, query or feedback resolution | Queue record and captured native owners | Proof and input pins when safe. Unread or repeatable results can remain |
| Drop handles and maintain | Registration scans, completion checks and destruction packets as applicable | Table, writer, vector and pool capacity | Dead registrations, retired work without a consumer and safe native releases |

Sources include [recording states](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/record.rs#L241), [view transitions](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/record.rs#L339), [recorder allocations](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/record.rs#L559), [stream capture](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/prepared.rs#L15), [batch admission](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/batch.rs#L405) and [completion collection](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/completion.rs#L339).

### Per-frame counts

For one successful recording with **V** committed and taken views, **D** nonempty draws, **C** regional clears and **P** passes, count lifetimes separately from heap allocations.

| Quantity | Count or dependency |
| --- | --- |
| Recording sessions and frame handles | 1 each. At most one active session on the device |
| Recorders, view handles, blocks and block handles | V each, at most one active recorder. Handles can accumulate after use |
| Recorded commands | D + C, plus separately recorded operations such as query ranges |
| Explicit batch entries | P plus blits. A window pass is optional and final |
| Native preparations | Depend on occurrences, including repeated use of a single block. A clear-only pass can need an output without any draw |
| Native buffer allocations | Can be zero on the hot path. Derived streams, private uniforms, missing backings or staging can add work |
| Attachment writes | Per selected plane and version, including loads, discarded aspects and resolves as applicable |
| Public receipts | Per operation returning a receipt. The ordinary triangle convenience path requests none |
| Native submissions and fences | Backend and path dependent. Uploads and transfers can add submissions. Counting passes or CPU frames gives the wrong total |

A frame handle, a recorded block, a batch, an acquired swapchain image and a submission receipt have no one-to-one correspondence.

## 3. Who can prevent reuse?

[**Ownership · 139 × 139 objects**](RENDERER_OWNERSHIP.html#ownership) · [**Runtime · 42 command groups**](RENDERER_COMMANDS.md) · [**Workbook**](RENDERER_MATRICES.xlsx)

Read down a column to see which objects can keep it alive. Read across a row to see what that object keeps alive. **O** means ownership or containment. **H** means a strong reference. A blank means no ownership recorded for that pair. The dot marks the diagonal.

| Owner ↓ · Dependency → | Registry | Builder | Entry | Block | Draw | Vertex | Version | Native | Backing |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Registry** | · | O |   | O |   |   |   |   |   |
| **Builder** |   | · | O |   |   |   |   |   |   |
| **Entry** |   |   | · | H |   |   |   |   |   |
| **Block** |   |   |   | · | O |   |   |   |   |
| **Draw** |   |   |   |   | · | O |   |   |   |
| **Vertex** |   |   |   |   |   | · | H |   |   |
| **Version** |   |   |   |   |   |   | · | O |   |
| **Native** |   |   |   |   |   |   |   | · | H |
| **Backing** |   |   |   |   |   |   |   |   | · |

For example, **Entry → Block → Draw → Vertex → Version** is one chain of references. Dropping a public block handle can free the registry's reference while a builder still keeps the entry alive. Select **Block** in the [explorer](RENDERER_OWNERSHIP.html#ownership) to inspect other incoming references.

Compare [recording a draw](RENDERER_OWNERSHIP.html#runtime/G16), [adding a pass](RENDERER_OWNERSHIP.html#runtime/G22), [submitting a batch](RENDERER_OWNERSHIP.html#runtime/G23) and [collecting completed work](RENDERER_OWNERSHIP.html#runtime/G33). The [object directory](RENDERER_OBJECTS.md) gives individual release conditions. [`Inputs::Batch`](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/transfer.rs#L74) retains entries and outputs, `Render` retains images, `Read` retains a source with optional staging, `Copy` and `Feedback` retain specific versions and transfer charges, and `Fence` carries no transfer data.

### Example A · three upload slots over four recordings

Assume an upload buffer, one new page per recording, and a uniform draw reading each page. The application releases each page after recording but caches each block in a stream. In this example the GPU finishes immediately and the device collects retired work before the next recording.

| Recording | Slot 0 | Slot 1 | Slot 2 | Next acquisition |
| --- | --- | --- | --- | --- |
| 1 | Block A | Free | Free | Succeeds |
| 2 | Block A | Block B | Free | Succeeds |
| 3 | Block A | Block B | Block C | No idle slot |
| 4, after releasing A and collecting | Available for a new revision | Block B | Block C | Succeeds if no other pin remains |

A single frame could also consume all three. Several appends to **one** open page use disjoint ranges in one slot. New pages consume slots. Releasing A would be insufficient if an earlier batch still owned it, a geometry still referenced its vertex version or a prepared draw retained the backing. No fixed number of polls or frames makes another owner's strong reference disappear. See [page acquisition](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/page.rs#L196) and [slot selection](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/buffer.rs#L149).

The actual selection predicate in [`LinearStorage::fresh`](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/buffer.rs#L186) is equivalent to the following.

~~~rust
(!preserve || i != self.current)
    && Rc::strong_count(v) == 1
    && Rc::weak_count(v) == 0
    && v.native.idle()
~~~

The storage itself is the one remaining strong owner. A copy destination can also require preserving the current slot in case preparation fails. [`NativeSlot::idle`](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/native.rs#L199) accepts unprepared storage or an exclusively owned ready backing with zero weak references. An outstanding conflicting borrow also prevents reuse.

This is a subtle distinction in the interaction matrix. A weak reference cannot keep the value alive, **but even a weak reference to the exact version would prevent exclusive reuse here**. A weak registration token is a different allocation. This explains why the [conversion cache](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/fetch.rs#L1) saves a source content key and span instead of a pointer to the source slot.

### Example B · an offscreen pass followed by a window pass

~~~text
Surface A ⇒ selection (storage X, mip 0, slice 0)
                 │
                 └···> device image table → plane → previous stored image
Pass 0 writes X     → tentative new image N → PassImages[0]
Pass 1 samples X    → producer 0 + attachment identity → resolve N for this execution
Window presentation → acquired display image, separate from N
~~~

A load can retain the previous image while a new destination exists. The device stages heads during batch preparation. Accepted success advances the visible history according to store and discard actions. Rejection discards tentative history. Work that may have issued can still occupy slots even if its new contents cannot be published. An older export keeps its exact version. Replaying a block with a pass input resolves its producer in the new batch. See [staged heads](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/attachment.rs#L466), [pass inputs](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/command.rs#L53) and [batch execution](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/batch.rs#L405).

There are also two target checks. A pipeline stores a compatible layout by value. A block keeps the actual target. [Submission validation](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/target.rs#L106) accepts a framebuffer view of the same device for a window. An independent image requires the exact same target identity. Two surfaces with equal sizes and formats need not be interchangeable.

One pass can have up to **four different color outputs**, subject to device and format checks. Each selected plane has **three weak image entries** counting outstanding physical versions, including its current head when present. Two Vulkan window slots govern command reuse for presentation. None of those counts sets the number of render passes.

### Example C · receipt and execution finish in either order

| Receipt | Proof and result status | What remains |
| --- | --- | --- |
| Live | Pending | Device work, exact inputs, native owners, any reserved result |
| Dropped | Pending | The same required owners. Caller loses lookup access |
| Live | Completed and resolved | Readable results and report. Input proof can be released |
| Dropped | Completed and resolved | Device can collect the record. Other captures can still pin storage |
| Either | Accepted with unknown completion | Keep potentially used owners until safe proof or teardown. A failure status alone cannot prove completion |

The public queue and the driver's submitted records have separate jobs. The first answers a caller's question about a particular operation and its data. The second protects native commands, uploads and destinations, including work without a public receipt. A pending query or map can require additional progress after GPU execution. [Completion transitions](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/completion.rs#L46) and [query readers](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/query.rs#L262) show both constraints.

### What maintenance actually does

| Step | Code | What becomes eligible for release |
| --- | --- | --- |
| 1 | [Reclaim recording](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/mod.rs#L232) | Abandoned recording, obsolete private staging and export reads when safe |
| 2 | [Remove dropped handles](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource.rs#L495) | Builders and blocks before data, then geometry, pages, buffers, other resources, surfaces and exported images. Removing a page or indexed geometry seals its open writer |
| 3 | [Drain releases](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/mod.rs#L221) | Destruction can release another registration. Repeat while a packet drained or another resource expired |
| 4 | [Maintain public work](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/completion.rs#L339) | Advance completion, release proven inputs, remove retired records with no live receipt |
| 5 | [Retire native work](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/mod.rs#L294) | Check backend owners and drain safe native releases. Recheck abandoned recording after callbacks |

This is the full cleanup path used by `maintain_result`. Individual calls can perform a subset. A new receipt reservation also services the public queue. Retirement at the end can expose new work for a later collection. A maintenance call is not a guarantee of GPU completion.

## 4. What persists between frames?

**A reusable allocation** holds capacity for future work. **A cache** keeps something derived to avoid recomputing it. **In-flight owners** protect existing work. All three can occupy memory when the CPU is idle.

| Stored object | Key or capacity | Strongly retained | When it changes |
| --- | --- | --- | --- |
| Device tables, writer free list, stream scratch | High-water capacity | Container memory. Live entries follow separate rules | Collection or guard clears elements. Reuse capacity on later calls |
| Buffer slots | Fixed byte length, 1 or 3 | Allocated versions and backing | Idle slots get new revisions. No per-frame resize |
| Geometry index sets | Private per geometry, immutable or reusable | Validated indices and set metadata | Select or append independently of vertex streams |
| Texture storage | Static 1, Dynamic up to 2, Streamed 3, Device current plus 2 weak history checks | Current and policy-specific spares | Dynamic preserves untouched content. Streamed replaces with zero outside update. Device tracks earlier use |
| Plane images and packed exports | 3 weak image slots per plane, 3 weak snapshot slots per storage | Stored head, external readers and work independently | Store, discard or publish a new revision. Weak slots enforce occupancy |
| Converted vertex streams | Up to 64 per device, layout, source revision, span or constant | Derived version. Pipeline lookup is weak | Revision discard, expired pipeline collection, eviction |
| Pipeline specialization and variants | Immutable linked stages at creation and up to 64 native variants per pipeline version | Compiled programs and native pipelines | Last pipeline release or variant eviction. Prepared commands can retain native variants |
| Selected mip ranges | Texture revision, base and count | Lookup is weak. A live selected version retains its source | Revision change or selected value expires |
| Private presentation and blit resources | Window plus per output format | Target, pipeline and samplers | Reuse for future calls. Temporary import, uniform, frame and block are separate |
| Procedural indices and metadata | Latest index sequence, last metadata per stage | Sequence strong, metadata weak | **View only**. Draws retain their own captures |
| Padded GL uniform copies | 16 per native buffer, content key and range | Padded backing | Epoch change or oldest eviction |
| Vulkan descriptor pools | 32 idle, aggregate 8192 per category | Empty pool capacities | Return only after last prepared clone. Reset at checkout or destroy excess |
| Vulkan stencil and wgpu clear pipelines | 64 per executor cache | Native pipeline state | Clear respective lookup on miss at capacity |
| Pending work, receipts, query results | By operation and quotas | Actual inputs, outputs, command references or results | Proof, result resolution and consumer release. These are not an eviction cache |

Follow [storage policy](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/storage.rs#L36), [conversion](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/fetch.rs#L31), [variants](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource.rs#L1001), [uniform copies](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/native.rs#L248), [private blits](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource.rs#L1109) and [descriptor reuse](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/vulkan/generic.rs#L1197).

## 5. Backend lifetime matrix

| Path | Persistent owner | Per-use state | What proves reuse is safe? |
| --- | --- | --- | --- |
| Vulkan with a window pass | Swapchain generation, 2 command slots with fences and acquire semaphores, separate per-image depth, framebuffer and presentation semaphore | Acquired image, prepared prefix, final commands, optional capture, submitted record with a unique generation | Observe that slot's fence and retire generation before reuse. Presentation consumption is separate from graphics completion |
| Vulkan standalone offscreen | Lazily created offscreen command pool, pass, command buffer and fence on the same core | Pending prepared blocks or batch, attachments, completion wait | Successful observation returns the command buffer to ready. Failed observation can hold owners until teardown |
| Vulkan transfer or initialization | Same core and executor | Staging, commands, backing, separate fence or dependency as applicable | Observe that operation's completion. It can run independently of presentation |
| wgpu | Device, queue, surface configuration, depth, clear cache | Encoder, acquired texture when presenting, bind groups, uploads, submitted arrays and callback state | Ordered completion callback and collection. Mapped staging must also return to writable state |
| GLES 3 through glow | Current context, object names and executor | Active VAO, binds, framebuffer attachments, uploads and pending owner lists | GL calls issue in order. A sync protects retained work until observed. Native mapping can be available |
| WebGL 2 through glow | One mounted context generation | Same broad command path, browser uploads and sync | Progress may require yielding to the browser. No synchronous client mapping of GPU storage |
| Direct Rust backend frame | Borrowed renderer and independently cloneable prepared data | Per-target frame and prepared references | Frame finish or abandonment ends the borrow. An escaped prepared clone can still prevent reuse |

See [Vulkan window submission](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/vulkan/mod.rs#L654), [offscreen](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/vulkan/offscreen.rs#L16), [wgpu executor](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/wgpu/generic.rs#L678), [glow executor](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/glow/generic.rs#L586) and the [WebGL 2 specification on sync objects and buffer access](https://registry.khronos.org/webgl/specs/latest/2.0/).

## 6. Where the baseline design breaks its usual lifetime rules

These are observed paths in the implementation under review. They are **not** promises that an application should rely on. The B numbers refer to the buffer review of `73b7f06`.

| Finding | Boundary to inspect | Consequence for the diagrams |
| --- | --- | --- |
| B1 | [wgpu initialization](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/wgpu/generic.rs#L692) versus backing charge | Unused initialized buffers can leave queued native work after accounting is returned. Immediate submission is a subsequent decision, absent from this snapshot |
| B2 | [Batch preparation](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/batch.rs#L405) versus acquisition and uploads | Fallible preparation can run after a native side effect. A failed return does not establish a clean rollback |
| B3 | [Vulkan offscreen pending owners](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/vulkan/offscreen.rs#L16) versus issue | Even a command list that never reached the queue can retain output slots. No future fence for that list can clear them |
| B4 | [Standalone proof](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/completion.rs#L352) versus issue status | Errors can be mistaken for evidence about issue. Distinguish what ran from what was reported |
| B5 | [Conversion cache](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/fetch.rs#L31) versus source lifetime | A conversion made from an already retained source after its registration vanished can miss normal invalidation |
| B6 | [Builder list](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/batch.rs#L46) versus pending bytes | Vector capacity and charged entry bytes can diverge |
| B7 | [Standalone stream consumption](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/prepared.rs#L15) versus load validation | A caller callback can already have run when an invalid load is rejected |
| B8 | [Convenience image result](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/resources.rs#L7) versus execution | Creating a result registration can still fail after rendering |
| B9 | [Blit and sampled inputs](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/blit.rs#L66) versus aspect selection | Packed depth must be traced by the selected aspect as well as storage identity |

For any proposed simplification, trace five events for a specific object. **Who can change it? Who keeps its contents alive? When can it be overwritten? Who can still read the result? What happens on rejection before and after native issue?** The answers above are independent of a preferred replacement API.
