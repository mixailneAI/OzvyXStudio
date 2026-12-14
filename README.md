# OzvyX Studio

OzvyX Studio is a Rust + Bevy 3D game editor. Lua, embedded JavaScript, and embedded Python are executable project scripting languages; unsupported language values are reported to the Console instead of being silently ignored.

## Stage 1 controls

- **W / E / R**: Translate / rotate / scale gizmo mode
- **Ctrl/Cmd+P**: Open the Command Palette
- **Right mouse**: Orbit viewport
- **Middle mouse**: Pan viewport
- **Mouse wheel**: Zoom viewport
- **Ctrl+Z / Ctrl+Y**: Undo / redo
- **Delete**: Delete selected entity

## Run

```bash
cargo run -p ozvyx-studio
```

## Browser UI preview

Open `index.html` directly in a modern browser to inspect and interact with the editor layout without compiling Bevy. The viewport uses WebGL to render actual box, sphere, cylinder, and plane meshes with perspective, lighting, a ground grid, selection outline, and transform gizmos. The browser preview also includes a syntax-colored Lua editor, primitive creation, hierarchy, Inspector, drag-and-drop assets, local autosave, JSON project import/export, and basic undo/redo.

The refreshed interface uses Vue 3 for the start-screen template picker when the pinned CDN build is available; built-in template cards remain usable offline. The layout adapts to both portrait and landscape phone screens; portrait mode keeps the viewport and Inspector usable without rotating the page. Right-drag (or one-finger drag on empty viewport space) orbits the camera, middle/Shift-drag pans, and the mouse wheel or trackpad scroll zooms. In Translate mode, drag a colored gizmo axis to move the selected entity only along that world axis; dragging back moves it in the negative direction.

The browser preview exports real stored `.ozvyx` ZIP archives containing `project.json`, `scene.json`, `scripts/`, and `assets/`. It imports browser-created ZIPs, native `.ozvyx` archives when the browser supports raw-DEFLATE decompression, and legacy JSON project files.

The browser page is a visual preview, not the game runtime: Lua execution, native `.ozvyx` archives, and Android APK builds are provided by the Rust app.

## Android APK export

The editor and CLI build a debug APK from the same Bevy application/runtime used by Playtest. The APK embeds the complete `.ozvyx` bundle, starts its project automatically in landscape, and carries project assets into app-private storage. The Android package contains an arm64-v8a native runtime and is built through `cargo-ndk` plus Gradle (there is no simulated export fallback).

Install Rust's `aarch64-linux-android` target, Android SDK platform/build tools 35, Android NDK, `cargo-ndk`, Gradle 8.9 through 8.x, and Java 17-22 (17 recommended). Set `ANDROID_SDK_ROOT` (or `ANDROID_HOME`) to the SDK location; if the NDK is not under the SDK's `ndk` directory, set `ANDROID_NDK_ROOT`.

```bash
cargo install cargo-ndk
rustup target add aarch64-linux-android
cargo run --bin ozvyx -- build path/to/game.ozvyx \
  --name "My Game" \
  --package-id com.example.mygame \
  --version 1.0.0 \
  --icon path/to/icon.png \
  --output dist/my-game.apk
```

`--name`, `--package-id`, `--version`, and `--icon` are optional; project metadata, version `1.0.0`, and the built-in OzvyX vector icon are used when omitted. `--icon` accepts a PNG. The editor's **Export APK** panel exposes the same settings, streams cargo/Gradle output into its Console, and displays the generated APK path. The current Android target is arm64-v8a; the APK is debug-signed by Gradle for installation/testing, not Play Store release.

## Stage 2 runtime API

Scripts execute in the native Bevy playtest. Add a `RigidBody` and `Collider` to an entity to enable gravity and collision resolution; imported planes act as static ground. Collision shapes are axis-aligned boxes or spheres, and trigger colliders report contacts without resolving them.

The project language selector offers Lua, JavaScript, Python, Rust/C++/Go/Kotlin modules compiled to WebAssembly. Switching the project language updates each Script component's selected runtime; the script source itself is preserved.

JavaScript scripts define `function update(dt) { ... }`; the embedded QuickJS context persists for the duration of Play and is disposed on Stop. The `ozvyx` API is available with the same method names as Lua. `scene.get_position(id)` returns `[x, y, z]`, `input.touch_position(index)` uses zero-based indexing, and collision events are returned as `{a, b}` objects.

Python scripts define `def update(dt): ...`; an embedded RustPython interpreter runs on a dedicated worker thread so the editor's Bevy resource remains thread-safe. It is stopped and joined on Stop. The runtime starts without bundled standard-library modules; game scripts can use Python built-ins and the `ozvyx` API.

The current Lua API methods are:

- `ozvyx.scene.get_position(id)` returns the entity position as three values; `ozvyx.scene.move(id, x, y, z)` queues a position change.
- `ozvyx.input.key_down(name)` and `key_pressed(name)` report held and newly pressed keys. `mouse_down(button)` accepts `left`, `right`, or `middle`; `touch_count()` returns active touches; `touch_position(index)` returns `{x, y}` or `nil` (zero-based index).
- `ozvyx.physics.get_velocity(id)` and `set_velocity(id, x, y, z)` read or set rigid-body velocity; `is_colliding(a, b)` reports current contact.
- `ozvyx.events.collisions()` returns contacts that began this frame as `{a, b}` records.
- `ozvyx.audio.play(asset_path, volume)` plays an imported audio asset once; an `AudioSource` component can instead play once or loop automatically while the game is playing.
- `ozvyx.time.delta` is the frame delta in seconds.

Use **Import asset** to copy glTF/GLB, PNG/JPEG, WAV/OGG, or compiled `.wasm` files into the project. glTF sidecar buffers and images are copied with the model, and imported files are bundled in `.ozvyx` archives.

For a Rust/C++/Go project, compile the game script to a freestanding WebAssembly module and import it as an asset. Attach it to a Script component in the Inspector. The module must export `memory`, `alloc(i32) -> i32`, and `update(i32, i32) -> i64`; `update` receives a UTF-8 JSON frame pointer and byte length and returns `(output_pointer << 32) | output_length`. The frame contains `delta`, `positions`, `keys`, `just_pressed_keys`, `mouse_buttons`, `touches`, `velocities`, `contacts`, and `collisions`. Return UTF-8 JSON shaped as `{"moves":[["entity-id",[x,y,z]]],"velocities":[["entity-id",[x,y,z]]],"audio":[["asset/path.wav",volume]]}`; each field may be omitted. This maps to the same scene, input, physics, audio, time, and collision-event data exposed as `ozvyx.*` in Lua, JavaScript, and Python. The module must not require WASI or other imported host functions. Each module is limited to 16 MiB of linear memory, 1,000,000 Wasm fuel per frame, and 1 MiB for input and output buffers. Rust/C++/Go compilation happens outside the editor; playtest runs the imported module directly.

## Stage 4

The native and browser editors open a start screen with Blank, Obby, Arena, Platformer, and Tutorial projects. Templates create real scene entities, colliders, rigid bodies, and scripts where appropriate; they can be edited, played, saved, loaded, and exported immediately.

Press **Ctrl/Cmd+P** to open the Command Palette. It provides Play, Stop, Save, Load, Export, Undo/Redo, and direct switching to all Stage 4 project templates.

The tutorial template includes a Lua movement script using `ozvyx.input` and `ozvyx.scene`; Obby contains staggered platforms and a finish zone; Arena adds a floor and barriers; Platformer creates a ground and elevated platforms.

Heavy script runtimes remain lazy: Lua, QuickJS, RustPython, or Wasmi is instantiated only for the selected project language, and adapters are dropped on Stop. Bevy primitive meshes and materials are reused across entities, and audio is only loaded when a source or script request is active.
