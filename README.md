# OzvyX Studio

OzvyX Studio is a Rust + Bevy 3D game editor. The MVP uses Lua as the first scripting adapter through a shared `ScriptAdapter`-style runtime boundary.

## Stage 1 controls

- **W / E / R**: Translate / rotate / scale gizmo mode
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

Open `index.html` directly in a modern browser to inspect and interact with the editor layout without compiling Bevy. The browser preview includes a syntax-colored Lua editor, keyboard-resizable panels, primitive creation, hierarchy, Inspector, drag-and-drop assets, editor/console panels, local autosave, JSON project import/export, and basic undo/redo.

On narrow portrait screens, the preview automatically rotates its layout to landscape.

The browser page is a visual preview, not the game runtime: Lua execution, native `.ozvyx` archives, and Android APK builds are provided by the Rust app and later build stages.
