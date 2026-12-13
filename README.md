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
