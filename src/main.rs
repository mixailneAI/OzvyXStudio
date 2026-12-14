#[cfg(not(target_os = "android"))]
#[path = "android_build.rs"]
mod android_build;

use bevy::prelude::*;
use bevy::world_serialization::WorldAssetRoot;
use bevy_egui::{EguiContexts, EguiPlugin, egui};
use mlua::Lua;
use rquickjs::{Context as JsContext, Runtime as JsRuntime};
use rustpython_vm::{Interpreter, Settings, builtins::PyStr, compiler::Mode};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Component as PathComponent, Path, PathBuf},
    sync::{Mutex, mpsc},
    thread::{self, JoinHandle},
};
use wasmi::{
    Config as WasmConfig, Engine as WasmEngine, Linker as WasmLinker, Memory as WasmMemory,
    Module as WasmModule, Store as WasmStore, StoreLimits, StoreLimitsBuilder,
    TypedFunc as WasmTypedFunc,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum PrimitiveKind {
    Box,
    Sphere,
    Cylinder,
    Plane,
}

struct WasmScript {
    id: String,
    store: WasmStore<StoreLimits>,
    memory: WasmMemory,
    alloc: WasmTypedFunc<i32, i32>,
    update: WasmTypedFunc<(i32, i32), i64>,
}

struct WasmAdapter {
    scripts: Vec<WasmScript>,
}

const WASM_FUEL_PER_FRAME: u64 = 1_000_000;
const WASM_MAX_FRAME_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TransformData {
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for TransformData {
    fn default() -> Self {
        Self {
            pos: [0.0, 0.0, 0.0],
            rot: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ComponentData {
    Mesh {
        primitive: PrimitiveKind,
        #[serde(default)]
        texture: Option<String>,
    },
    GltfModel {
        asset: String,
    },
    Light,
    Camera,
    Collider {
        #[serde(default)]
        shape: ColliderShape,
        #[serde(default)]
        is_trigger: bool,
    },
    RigidBody {
        #[serde(default = "default_mass")]
        mass: f32,
        #[serde(default = "default_true")]
        use_gravity: bool,
    },
    AudioSource {
        asset: String,
        #[serde(default = "default_volume")]
        volume: f32,
        #[serde(default)]
        looping: bool,
    },
    Script {
        lang: String,
        source: String,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub enum ColliderShape {
    Sphere,
    #[default]
    Box,
}

fn default_mass() -> f32 {
    1.0
}
fn default_true() -> bool {
    true
}
fn default_volume() -> f32 {
    1.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EntityData {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub transform: TransformData,
    pub components: Vec<ComponentData>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AssetData {
    pub path: String,
    pub name: String,
    pub kind: AssetKind,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum AssetKind {
    Gltf,
    Texture,
    Audio,
    Wasm,
}

impl EntityData {
    fn primitive(name: impl Into<String>, kind: PrimitiveKind) -> Self {
        Self {
            id: next_id(),
            name: name.into(),
            parent_id: None,
            transform: TransformData::default(),
            components: vec![ComponentData::Mesh {
                primitive: kind,
                texture: None,
            }],
        }
    }
}

fn next_id() -> String {
    format!(
        "entity-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Project {
    pub name: String,
    pub package_id: String,
    pub script_language: String,
    pub entities: Vec<EntityData>,
    #[serde(default)]
    pub assets: Vec<AssetData>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            name: "OzvyX Project".into(),
            package_id: "com.ozvyx.game".into(),
            script_language: "lua".into(),
            assets: Vec::new(),
            entities: vec![
                EntityData::primitive("Cube", PrimitiveKind::Box),
                EntityData::primitive("Ground", PrimitiveKind::Plane),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectTemplate {
    Blank,
    Obby,
    Arena,
    Platformer,
    Tutorial,
}

fn entity_with_components(
    name: &str,
    kind: PrimitiveKind,
    position: [f32; 3],
    scale: [f32; 3],
    components: Vec<ComponentData>,
) -> EntityData {
    let mut entity = EntityData::primitive(name, kind);
    entity.transform.pos = position;
    entity.transform.scale = scale;
    entity.components.extend(components);
    entity
}

fn template_project(template: ProjectTemplate) -> Project {
    let project = match template {
        ProjectTemplate::Blank => Project::default(),
        ProjectTemplate::Obby => {
            let mut project = Project {
                name: "Obby Challenge".into(),
                package_id: "com.ozvyx.obby".into(),
                script_language: "lua".into(),
                assets: Vec::new(),
                entities: Vec::new(),
            };
            project.entities.push(entity_with_components(
                "Finish",
                PrimitiveKind::Box,
                [0.0, 0.5, 12.0],
                [3.0, 1.0, 3.0],
                vec![ComponentData::Collider {
                    shape: ColliderShape::Box,
                    is_trigger: true,
                }],
            ));
            for index in 0..9 {
                let z = index as f32 * 1.5 - 6.0;
                let x = if index % 2 == 0 { 0.0 } else { 1.5 };
                project.entities.push(entity_with_components(
                    &format!("Platform {}", index + 1),
                    PrimitiveKind::Box,
                    [x, 0.25, z],
                    [2.2, 0.5, 1.2],
                    vec![ComponentData::Collider {
                        shape: ColliderShape::Box,
                        is_trigger: false,
                    }],
                ));
            }
            project.entities.push(entity_with_components(
                "Player",
                PrimitiveKind::Box,
                [0.0, 1.2, -7.5],
                [1.0, 1.0, 1.0],
                vec![
                    ComponentData::Collider {
                        shape: ColliderShape::Box,
                        is_trigger: false,
                    },
                    ComponentData::RigidBody {
                        mass: 1.0,
                        use_gravity: true,
                    },
                ],
            ));
            project
        }
        ProjectTemplate::Arena => {
            let mut project = Project {
                name: "Arena".into(),
                package_id: "com.ozvyx.arena".into(),
                script_language: "lua".into(),
                assets: Vec::new(),
                entities: Vec::new(),
            };
            project.entities.push(entity_with_components(
                "Arena Floor",
                PrimitiveKind::Plane,
                [0.0, 0.0, 0.0],
                [12.0, 1.0, 12.0],
                vec![ComponentData::Collider {
                    shape: ColliderShape::Box,
                    is_trigger: false,
                }],
            ));
            for (index, position) in [
                [-4.0, 1.0, -4.0],
                [4.0, 1.0, -4.0],
                [-4.0, 1.0, 4.0],
                [4.0, 1.0, 4.0],
            ]
            .into_iter()
            .enumerate()
            {
                project.entities.push(entity_with_components(
                    &format!("Barrier {}", index + 1),
                    PrimitiveKind::Box,
                    position,
                    [1.5, 2.0, 1.5],
                    vec![ComponentData::Collider {
                        shape: ColliderShape::Box,
                        is_trigger: false,
                    }],
                ));
            }
            project
        }
        ProjectTemplate::Platformer => {
            let mut project = Project {
                name: "Platformer".into(),
                package_id: "com.ozvyx.platformer".into(),
                script_language: "lua".into(),
                assets: Vec::new(),
                entities: Vec::new(),
            };
            project.entities.push(entity_with_components(
                "Ground",
                PrimitiveKind::Plane,
                [0.0, 0.0, 0.0],
                [18.0, 1.0, 4.0],
                vec![ComponentData::Collider {
                    shape: ColliderShape::Box,
                    is_trigger: false,
                }],
            ));
            for (index, position) in [[3.0, 1.4, 0.0], [6.0, 2.8, 0.0], [9.0, 4.2, 0.0]]
                .into_iter()
                .enumerate()
            {
                project.entities.push(entity_with_components(
                    &format!("Platform {}", index + 1),
                    PrimitiveKind::Box,
                    position,
                    [2.0, 0.35, 2.0],
                    vec![ComponentData::Collider {
                        shape: ColliderShape::Box,
                        is_trigger: false,
                    }],
                ));
            }
            project.entities.push(entity_with_components(
                "Player",
                PrimitiveKind::Sphere,
                [-5.0, 2.0, 0.0],
                [1.0, 1.0, 1.0],
                vec![
                    ComponentData::Collider {
                        shape: ColliderShape::Sphere,
                        is_trigger: false,
                    },
                    ComponentData::RigidBody {
                        mass: 1.0,
                        use_gravity: true,
                    },
                ],
            ));
            project
        }
        ProjectTemplate::Tutorial => {
            let mut project = Project {
                name: "OzvyX Tutorial".into(),
                package_id: "com.ozvyx.tutorial".into(),
                script_language: "lua".into(),
                assets: Vec::new(),
                entities: Vec::new(),
            };
            project.entities.push(entity_with_components(
                "Ground",
                PrimitiveKind::Plane,
                [0.0, 0.0, 0.0],
                [8.0, 1.0, 8.0],
                vec![ComponentData::Collider {
                    shape: ColliderShape::Box,
                    is_trigger: false,
                }],
            ));
            let player_id = next_id();
            project.entities.push(EntityData {
                id: player_id.clone(),
                name: "Moving Cube".into(),
                parent_id: None,
                transform: TransformData {
                    pos: [0.0, 0.6, 0.0],
                    rot: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                },
                components: vec![
                    ComponentData::Mesh {
                        primitive: PrimitiveKind::Box,
                        texture: None,
                    },
                    ComponentData::Collider {
                        shape: ColliderShape::Box,
                        is_trigger: false,
                    },
                    ComponentData::RigidBody {
                        mass: 1.0,
                        use_gravity: true,
                    },
                    ComponentData::Script {
                        lang: "lua".into(),
                        source: format!(
                            "function update(dt)\n  local x, y, z = ozvyx.scene.get_position(\"{player_id}\")\n  if ozvyx.input.key_down(\"d\") then ozvyx.scene.move(\"{player_id}\", x + dt * 2, y, z) end\n  if ozvyx.input.key_down(\"a\") then ozvyx.scene.move(\"{player_id}\", x - dt * 2, y, z) end\nend\n"
                        ),
                    },
                ],
            });
            project
        }
    };
    project
}

#[derive(Resource, Default)]
struct SceneState {
    project: Project,
    selected: Option<String>,
    playing: bool,
    paused: bool,
    play_snapshot: Option<Project>,
    undo: Vec<Project>,
    redo: Vec<Project>,
    lua: Option<Lua>,
    javascript: Option<JavaScriptAdapter>,
    python: Option<PythonAdapter>,
    wasm: Option<WasmAdapter>,
    physics: PhysicsRuntime,
    audio_requests: Vec<(String, f32)>,
    console: Vec<ConsoleEntry>,
    active_code_tab: CodeTab,
    gizmo_mode: GizmoMode,
    hierarchy_search: String,
    current_file: Option<PathBuf>,
    exported_game: bool,
    export_version: String,
    export_output: String,
    export_icon: String,
    show_export_panel: bool,
    build_active: bool,
    build_status: String,
    build_logs: Vec<String>,
    build_monitor: Option<BuildMonitor>,
    show_start_screen: bool,
    show_command_palette: bool,
    tutorial_seen: bool,
}

struct BuildMonitor {
    messages: Mutex<mpsc::Receiver<BuildMessage>>,
    worker: JoinHandle<()>,
    input_bundle: PathBuf,
}

enum BuildMessage {
    Log(String),
    Finished(Result<PathBuf, String>),
}

struct JavaScriptAdapter {
    _runtime: JsRuntime,
    context: JsContext,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ScriptCommands {
    moves: Vec<(String, [f32; 3])>,
    velocities: Vec<(String, [f32; 3])>,
    audio: Vec<(String, f32)>,
}

struct PythonAdapter {
    requests: mpsc::Sender<PythonRequest>,
    responses: Mutex<mpsc::Receiver<PythonResponse>>,
    thread: Option<JoinHandle<()>>,
}

enum PythonRequest {
    Frame(serde_json::Value),
    Stop,
}

enum PythonResponse {
    Started(Result<Vec<String>, String>),
    Commands(Result<ScriptCommands, String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeTab {
    Code,
    Console,
}

impl Default for CodeTab {
    fn default() -> Self {
        Self::Code
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GizmoMode {
    Translate,
    Rotate,
    Scale,
}

impl Default for GizmoMode {
    fn default() -> Self {
        Self::Translate
    }
}

#[derive(Clone, Debug)]
struct ConsoleEntry {
    kind: ConsoleKind,
    message: String,
}

#[derive(Clone, Copy, Debug)]
enum ConsoleKind {
    Info,
    Warning,
    Error,
}

#[derive(Component)]
struct OzvyEntity(String);

#[derive(Component)]
struct OzvyAudio(String);

#[derive(Resource)]
struct CameraRig {
    yaw: f32,
    pitch: f32,
    distance: f32,
    target: Vec3,
}

impl Default for CameraRig {
    fn default() -> Self {
        Self {
            yaw: -0.8,
            pitch: 0.45,
            distance: 12.0,
            target: Vec3::ZERO,
        }
    }
}

#[derive(Resource, Default)]
struct DragGizmo {
    active: bool,
}

impl SceneState {
    fn push_undo(&mut self) {
        self.undo.push(self.project.clone());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn selected_entity_mut(&mut self) -> Option<&mut EntityData> {
        let id = self.selected.clone()?;
        self.project.entities.iter_mut().find(|e| e.id == id)
    }

    fn log(&mut self, kind: ConsoleKind, message: impl Into<String>) {
        self.console.push(ConsoleEntry {
            kind,
            message: message.into(),
        });
        if self.console.len() > 1000 {
            self.console.remove(0);
        }
    }

    fn dispose_lua(&mut self) {
        self.lua.take();
        self.javascript.take();
        self.python.take();
        self.wasm.take();
    }

    fn start_play(&mut self) {
        if self.playing {
            return;
        }
        let project_language = self.project.script_language.clone();
        if !matches!(
            project_language.as_str(),
            "lua" | "javascript" | "python" | "rust-wasm" | "cpp-wasm" | "go-wasm" | "kotlin-wasm"
        ) {
            self.log(
                ConsoleKind::Error,
                format!("No script adapter is registered for '{project_language}'"),
            );
            return;
        }
        self.play_snapshot = Some(self.project.clone());
        self.playing = true;
        self.paused = false;
        self.physics = PhysicsRuntime::default();
        self.audio_requests.clear();
        let mut scripts = Vec::new();
        for entity in &self.project.entities {
            for component in &entity.components {
                if let ComponentData::Script { lang, source } = component {
                    if lang == &project_language {
                        scripts.push((entity.id.clone(), source.clone()));
                    }
                }
            }
        }
        match project_language.as_str() {
            "lua" => {
                let lua = Lua::new();
                for (id, source) in scripts {
                    if let Err(error) = lua
                        .load(&source)
                        .set_name(format!("scripts/{id}.lua"))
                        .exec()
                    {
                        self.log(ConsoleKind::Error, format_script_error(&error.to_string()));
                    }
                }
                self.lua = Some(lua);
            }
            "javascript" => match JavaScriptAdapter::new(&scripts) {
                Ok((adapter, errors)) => {
                    self.javascript = Some(adapter);
                    for error in errors {
                        self.log(ConsoleKind::Error, error);
                    }
                }
                Err(error) => {
                    self.playing = false;
                    self.play_snapshot = None;
                    self.log(
                        ConsoleKind::Error,
                        format!("JavaScript runtime failed to start: {error}"),
                    );
                    return;
                }
            },
            "python" => match PythonAdapter::new(scripts) {
                Ok((adapter, errors)) => {
                    self.python = Some(adapter);
                    for error in errors {
                        self.log(ConsoleKind::Error, error);
                    }
                }
                Err(error) => {
                    self.playing = false;
                    self.play_snapshot = None;
                    self.log(
                        ConsoleKind::Error,
                        format!("Python runtime failed to start: {error}"),
                    );
                    return;
                }
            },
            "rust-wasm" | "cpp-wasm" | "go-wasm" | "kotlin-wasm" => {
                match WasmAdapter::new(&scripts) {
                    Ok(adapter) => self.wasm = Some(adapter),
                    Err(error) => {
                        self.playing = false;
                        self.play_snapshot = None;
                        self.log(
                            ConsoleKind::Error,
                            format!("WASM runtime failed to start: {error}"),
                        );
                        return;
                    }
                }
            }
            _ => unreachable!("script language checked above"),
        }
        self.log(ConsoleKind::Info, "Play started");
    }

    fn stop_play(&mut self) {
        if !self.playing {
            return;
        }
        self.dispose_lua();
        self.physics = PhysicsRuntime::default();
        self.audio_requests.clear();
        if let Some(snapshot) = self.play_snapshot.take() {
            self.project = snapshot;
        }
        self.playing = false;
        self.paused = false;
        self.log(ConsoleKind::Info, "Stopped and restored scene");
    }
}

impl JavaScriptAdapter {
    fn new(scripts: &[(String, String)]) -> Result<(Self, Vec<String>), String> {
        let runtime = JsRuntime::new().map_err(|error| error.to_string())?;
        let context = JsContext::full(&runtime).map_err(|error| error.to_string())?;
        context.with(|ctx| {
            ctx.eval::<(), _>(
                "globalThis.__updates = [];\
                 globalThis.__frame = {};\
                 globalThis.__commands = {};\
                 globalThis.ozvyx = {\
                   scene: {\
                     get_position: id => __frame.positions?.[id] ?? [0, 0, 0],\
                     move: (id, x, y, z) => __commands.moves.push([id, [x, y, z]])\
                   },\
                   input: {\
                     key_down: key => __frame.keys?.includes(key.toLowerCase()) ?? false,\
                     key_pressed: key => __frame.just_pressed_keys?.includes(key.toLowerCase()) ?? false,\
                     mouse_down: button => __frame.mouse_buttons?.includes(button.toLowerCase()) ?? false,\
                     touch_count: () => __frame.touches?.length ?? 0,\
                     touch_position: index => __frame.touches?.[index] ?? null\
                   },\
                   physics: {\
                     get_velocity: id => __frame.velocities?.[id] ?? [0, 0, 0],\
                     set_velocity: (id, x, y, z) => __commands.velocities.push([id, [x, y, z]]),\
                     is_colliding: (a, b) => (__frame.contacts ?? []).some(pair => pair[0] === a && pair[1] === b || pair[0] === b && pair[1] === a)\
                   },\
                   audio: { play: (asset, volume = 1) => __commands.audio.push([asset, volume]) },\
                   events: { collisions: () => __frame.collisions ?? [] },\
                   time: { get delta() { return __frame.delta ?? 0; } }\
                 };",
            )
        }).map_err(|error| error.to_string())?;

        let adapter = Self {
            _runtime: runtime,
            context,
        };
        let mut errors = Vec::new();
        for (id, source) in scripts {
            let wrapped = format!(
                "(() => {{\n{source}\n; if (typeof update === 'function') __updates.push(update);\n}})();"
            );
            if let Err(error) = adapter.context.with(|ctx| ctx.eval::<(), _>(wrapped)) {
                errors.push(format!("scripts/{id}.js: {error}"));
            }
        }
        Ok((adapter, errors))
    }

    fn execute(&mut self, frame: &serde_json::Value) -> Result<ScriptCommands, String> {
        let frame_json = serde_json::to_string(frame).map_err(|error| error.to_string())?;
        let commands_json = self
            .context
            .with(|ctx| {
                ctx.eval::<(), _>(format!(
                    "globalThis.__frame = {frame_json};\
                 globalThis.__commands = {{ moves: [], velocities: [], audio: [] }};\
                 for (const update of __updates) update(__frame.delta);"
                ))?;
                ctx.eval::<String, _>("JSON.stringify(__commands)")
            })
            .map_err(|error| error.to_string())?;
        serde_json::from_str(&commands_json).map_err(|error| error.to_string())
    }
}

impl WasmAdapter {
    fn new(scripts: &[(String, String)]) -> Result<Self, String> {
        let mut config = WasmConfig::default();
        config.consume_fuel(true);
        let engine = WasmEngine::new(&config);
        let linker = WasmLinker::new(&engine);
        let mut instances = Vec::with_capacity(scripts.len());

        for (id, asset_path) in scripts {
            validate_asset_path(asset_path).map_err(|error| error.to_string())?;
            let module_path = Path::new("assets").join(asset_path);
            let bytes = fs::read(&module_path).map_err(|error| {
                format!("scripts/{id}.wasm ({}): {error}", module_path.display())
            })?;
            let module = WasmModule::new(&engine, &mut &bytes[..])
                .map_err(|error| format!("scripts/{id}.wasm: {error}"))?;
            let mut store = WasmStore::new(
                &engine,
                StoreLimitsBuilder::new()
                    .memory_size(16 * 1024 * 1024)
                    .build(),
            );
            store.limiter(|limits: &mut StoreLimits| limits);
            let pre_instance = linker
                .instantiate(&mut store, &module)
                .map_err(|error| format!("scripts/{id}.wasm: {error}"))?;
            store
                .add_fuel(WASM_FUEL_PER_FRAME)
                .map_err(|error| format!("scripts/{id}.wasm: {error}"))?;
            let fuel_before = store.fuel_consumed().unwrap_or_default();
            let instance = pre_instance
                .start(&mut store)
                .map_err(|error| format!("scripts/{id}.wasm start: {error}"))?;
            let consumed = store.fuel_consumed().unwrap_or(fuel_before) - fuel_before;
            let unused = WASM_FUEL_PER_FRAME.saturating_sub(consumed);
            if unused > 0 {
                store
                    .consume_fuel(unused)
                    .map_err(|error| format!("scripts/{id}.wasm: {error}"))?;
            }
            let memory = instance.get_memory(&store, "memory").ok_or_else(|| {
                format!("scripts/{id}.wasm must export linear memory as 'memory'")
            })?;
            let alloc = instance
                .get_typed_func::<i32, i32>(&store, "alloc")
                .map_err(|error| {
                    format!("scripts/{id}.wasm must export alloc(i32) -> i32: {error}")
                })?;
            let update = instance
                .get_typed_func::<(i32, i32), i64>(&store, "update")
                .map_err(|error| {
                    format!("scripts/{id}.wasm must export update(i32, i32) -> i64: {error}")
                })?;
            instances.push(WasmScript {
                id: id.clone(),
                store,
                memory,
                alloc,
                update,
            });
        }

        Ok(Self { scripts: instances })
    }

    fn execute(&mut self, frame: &serde_json::Value) -> Result<ScriptCommands, String> {
        let frame_bytes = serde_json::to_vec(frame).map_err(|error| error.to_string())?;
        if frame_bytes.len() > WASM_MAX_FRAME_BYTES {
            return Err("WASM frame exceeds the 1 MiB input limit".into());
        }
        let frame_len = i32::try_from(frame_bytes.len())
            .map_err(|_| "WASM frame is too large for the guest ABI".to_string())?;
        let mut combined = ScriptCommands::default();

        for script in &mut self.scripts {
            let call_result = (|| {
                script
                    .store
                    .add_fuel(WASM_FUEL_PER_FRAME)
                    .map_err(|error| error.to_string())?;
                let fuel_before = script.store.fuel_consumed().unwrap_or_default();
                let result = (|| {
                    let frame_ptr = script
                        .alloc
                        .call(&mut script.store, frame_len)
                        .map_err(|error| error.to_string())?;
                    if frame_ptr < 0 {
                        return Err("alloc returned a negative pointer".to_string());
                    }
                    script
                        .memory
                        .write(&mut script.store, frame_ptr as usize, &frame_bytes)
                        .map_err(|error| error.to_string())?;
                    script
                        .update
                        .call(&mut script.store, (frame_ptr, frame_len))
                        .map_err(|error| error.to_string())
                })();
                let consumed = script.store.fuel_consumed().unwrap_or(fuel_before) - fuel_before;
                let unused = WASM_FUEL_PER_FRAME.saturating_sub(consumed);
                if unused > 0 {
                    script
                        .store
                        .consume_fuel(unused)
                        .map_err(|error| error.to_string())?;
                }
                let packed_output = result?;
                let packed_output = packed_output as u64;
                let output_ptr = (packed_output >> 32) as u32 as usize;
                let output_len = packed_output as u32 as usize;
                if output_len > WASM_MAX_FRAME_BYTES {
                    return Err("guest output exceeds the 1 MiB limit".to_string());
                }
                let mut output = vec![0; output_len];
                script
                    .memory
                    .read(&script.store, output_ptr, &mut output)
                    .map_err(|error| error.to_string())?;
                serde_json::from_slice::<ScriptCommands>(&output)
                    .map_err(|error| format!("guest returned invalid command JSON: {error}"))
            })();

            match call_result {
                Ok(commands) => {
                    combined.moves.extend(commands.moves);
                    combined.velocities.extend(commands.velocities);
                    combined.audio.extend(commands.audio);
                }
                Err(error) => return Err(format!("scripts/{}.wasm: {error}", script.id)),
            }
        }

        Ok(combined)
    }
}

impl PythonAdapter {
    fn new(scripts: Vec<(String, String)>) -> Result<(Self, Vec<String>), String> {
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("ozvyx-python-runtime".into())
            .spawn(move || run_python_worker(scripts, request_rx, response_tx))
            .map_err(|error| error.to_string())?;
        let adapter = Self {
            requests: request_tx,
            responses: Mutex::new(response_rx),
            thread: Some(worker),
        };
        let started = adapter.receive()?;
        match started {
            PythonResponse::Started(Ok(errors)) => Ok((adapter, errors)),
            PythonResponse::Started(Err(error)) => Err(error),
            PythonResponse::Commands(_) => {
                Err("Python runtime returned an invalid startup response".into())
            }
        }
    }

    fn execute(&mut self, frame: &serde_json::Value) -> Result<ScriptCommands, String> {
        self.requests
            .send(PythonRequest::Frame(frame.clone()))
            .map_err(|error| format!("Python runtime is unavailable: {error}"))?;
        match self.receive()? {
            PythonResponse::Commands(result) => result,
            PythonResponse::Started(_) => {
                Err("Python runtime returned an invalid frame response".into())
            }
        }
    }

    fn receive(&self) -> Result<PythonResponse, String> {
        self.responses
            .lock()
            .map_err(|_| "Python response channel is unavailable".to_string())?
            .recv()
            .map_err(|error| format!("Python runtime stopped unexpectedly: {error}"))
    }
}

impl Drop for PythonAdapter {
    fn drop(&mut self) {
        let _ = self.requests.send(PythonRequest::Stop);
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

fn run_python_worker(
    scripts: Vec<(String, String)>,
    requests: mpsc::Receiver<PythonRequest>,
    responses: mpsc::Sender<PythonResponse>,
) {
    let interpreter = Interpreter::without_stdlib(Settings::default());
    interpreter.enter(|vm| {
        let scope = vm.new_scope_with_builtins();
        if let Err(error) = run_python_source(vm, &scope, PYTHON_BOOTSTRAP, "<ozvyx-api>") {
            let _ = responses.send(PythonResponse::Started(Err(error)));
            return;
        }

        let mut errors = Vec::new();
        for (id, source) in scripts {
            match run_python_source(vm, &scope, &source, &format!("scripts/{id}.py")) {
                Ok(()) => {
                    if let Err(error) = run_python_source(
                        vm,
                        &scope,
                        "if 'update' in globals(): _updates.append(update)",
                        "<ozvyx-register>",
                    ) {
                        errors.push(error);
                    }
                }
                Err(error) => errors.push(error),
            }
        }
        if responses.send(PythonResponse::Started(Ok(errors))).is_err() {
            return;
        }

        while let Ok(request) = requests.recv() {
            match request {
                PythonRequest::Stop => break,
                PythonRequest::Frame(frame) => {
                    let frame = python_literal(&frame);
                    let source = format!(
                        "_frame = {frame}\n\
                         _commands = {{'moves': [], 'velocities': [], 'audio': []}}\n\
                         for _update in _updates: _update(_frame['delta'])\n\
                         _serialized = _json(_commands)"
                    );
                    let result = run_python_source(vm, &scope, &source, "<ozvyx-update>")
                        .and_then(|()| {
                            let value = scope
                                .globals
                                .get_item("_serialized", vm)
                                .map_err(|error| python_error_text(vm, &error))?;
                            value
                                .downcast::<PyStr>()
                                .map(|value| value.to_string_lossy().into_owned())
                                .map_err(|_| {
                                    "Python adapter returned a non-string result".to_string()
                                })
                        })
                        .and_then(|serialized| {
                            serde_json::from_str(&serialized).map_err(|error| error.to_string())
                        });
                    if responses.send(PythonResponse::Commands(result)).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

fn run_python_source(
    vm: &rustpython_vm::VirtualMachine,
    scope: &rustpython_vm::scope::Scope,
    source: &str,
    filename: &str,
) -> Result<(), String> {
    let code = vm
        .compile(source, Mode::Exec, filename.to_owned())
        .map_err(|error| python_error_text(vm, &vm.new_syntax_error(&error, Some(source))))?;
    vm.run_code_obj(code, scope.clone())
        .map(|_| ())
        .map_err(|error| python_error_text(vm, &error))
}

fn python_error_text(
    vm: &rustpython_vm::VirtualMachine,
    error: &rustpython_vm::builtins::PyBaseExceptionRef,
) -> String {
    let mut formatted = String::new();
    let _ = vm.write_exception(&mut formatted, error);
    formatted
}

fn python_literal(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "None".into(),
        serde_json::Value::Bool(value) => if *value { "True" } else { "False" }.into(),
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::String(value) => {
            serde_json::to_string(value).expect("JSON string serialization is infallible")
        }
        serde_json::Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(python_literal)
                .collect::<Vec<_>>()
                .join(",")
        ),
        serde_json::Value::Object(values) => format!(
            "{{{}}}",
            values
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}:{}",
                        python_literal(&serde_json::Value::String(key.clone())),
                        python_literal(value)
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

const PYTHON_BOOTSTRAP: &str = r#"
_updates = []
_frame = {}
_commands = {'moves': [], 'velocities': [], 'audio': []}

def _namespace(**values):
    item = type('OzvyXNamespace', (), {})()
    for key, value in values.items():
        setattr(item, key, value)
    return item

def _scene_move(entity_id, x, y, z):
    _commands['moves'].append([entity_id, [x, y, z]])

def _physics_set_velocity(entity_id, x, y, z):
    _commands['velocities'].append([entity_id, [x, y, z]])

def _audio_play(asset, volume=1.0):
    _commands['audio'].append([asset, volume])

def _touch_position(index):
    touches = _frame.get('touches', [])
    return touches[index] if 0 <= index < len(touches) else None

def _is_colliding(first, second):
    return any((pair[0] == first and pair[1] == second) or
               (pair[0] == second and pair[1] == first)
               for pair in _frame.get('contacts', []))

class _OzvyXTime:
    @property
    def delta(self):
        return _frame.get('delta', 0.0)

ozvyx = _namespace(
    scene=_namespace(
        get_position=lambda entity_id: _frame.get('positions', {}).get(entity_id, [0.0, 0.0, 0.0]),
        move=_scene_move,
    ),
    input=_namespace(
        key_down=lambda key: key.lower() in _frame.get('keys', []),
        key_pressed=lambda key: key.lower() in _frame.get('just_pressed_keys', []),
        mouse_down=lambda button: button.lower() in _frame.get('mouse_buttons', []),
        touch_count=lambda: len(_frame.get('touches', [])),
        touch_position=_touch_position,
    ),
    physics=_namespace(
        get_velocity=lambda entity_id: _frame.get('velocities', {}).get(entity_id, [0.0, 0.0, 0.0]),
        set_velocity=_physics_set_velocity,
        is_colliding=_is_colliding,
    ),
    audio=_namespace(play=_audio_play),
    events=_namespace(collisions=lambda: _frame.get('collisions', [])),
    time=_OzvyXTime(),
)

def _json_quote(value):
    return '\"' + ''.join(
        '\\u%04x' % ord(char) if ord(char) < 32 else
        '\\"' if char == '\"' else
        '\\\\' if char == '\\\\' else char
        for char in value
    ) + '\"'

def _json(value):
    if value is None:
        return 'null'
    if value is True:
        return 'true'
    if value is False:
        return 'false'
    if isinstance(value, str):
        return _json_quote(value)
    if isinstance(value, (int, float)):
        return str(value)
    if isinstance(value, (list, tuple)):
        return '[' + ','.join(_json(item) for item in value) + ']'
    if isinstance(value, dict):
        return '{' + ','.join(_json(key) + ':' + _json(item) for key, item in value.items()) + '}'
    raise TypeError('Unsupported value in OzvyX script command')
"#;

#[derive(Default)]
struct PhysicsRuntime {
    velocities: HashMap<String, Vec3>,
    contacts: HashSet<(String, String)>,
}

#[derive(Clone)]
struct ColliderSnapshot {
    id: String,
    position: Vec3,
    half_extents: Vec3,
    shape: ColliderShape,
    trigger: bool,
    dynamic: bool,
    mass: f32,
}

#[derive(Clone)]
struct RuntimeInput {
    keys: HashSet<String>,
    just_pressed_keys: HashSet<String>,
    mouse_buttons: HashSet<String>,
    touches: Vec<Vec2>,
}

fn collider_for(entity: &EntityData) -> Option<(ColliderShape, bool)> {
    entity
        .components
        .iter()
        .find_map(|component| match component {
            ComponentData::Collider { shape, is_trigger } => Some((*shape, *is_trigger)),
            _ => None,
        })
        .or_else(|| {
            entity
                .components
                .iter()
                .any(|component| {
                    matches!(
                        component,
                        ComponentData::Mesh {
                            primitive: PrimitiveKind::Plane,
                            ..
                        }
                    )
                })
                .then_some((ColliderShape::Box, false))
        })
}

fn collider_extents(entity: &EntityData, shape: ColliderShape) -> Vec3 {
    let scale = Vec3::new(
        entity.transform.scale[0].abs(),
        entity.transform.scale[1].abs(),
        entity.transform.scale[2].abs(),
    );
    if shape == ColliderShape::Sphere {
        return Vec3::splat(scale.max_element() * 0.5);
    }
    let plane = entity.components.iter().any(|component| {
        matches!(
            component,
            ComponentData::Mesh {
                primitive: PrimitiveKind::Plane,
                ..
            }
        )
    });
    if plane {
        Vec3::new(scale.x * 0.5, 0.025, scale.z * 0.5)
    } else {
        scale * 0.5
    }
}

fn collider_contact(
    position_a: Vec3,
    half_a: Vec3,
    shape_a: ColliderShape,
    position_b: Vec3,
    half_b: Vec3,
    shape_b: ColliderShape,
) -> Option<(Vec3, f32)> {
    match (shape_a, shape_b) {
        (ColliderShape::Sphere, ColliderShape::Sphere) => {
            let delta = position_a - position_b;
            let distance = delta.length();
            let penetration = half_a.x + half_b.x - distance;
            (penetration > 0.0).then(|| (delta.try_normalize().unwrap_or(Vec3::Y), penetration))
        }
        (ColliderShape::Sphere, ColliderShape::Box) => {
            let closest = position_a.clamp(position_b - half_b, position_b + half_b);
            let delta = position_a - closest;
            let distance = delta.length();
            let penetration = half_a.x - distance;
            (penetration > 0.0).then(|| (delta.try_normalize().unwrap_or(Vec3::Y), penetration))
        }
        (ColliderShape::Box, ColliderShape::Sphere) => {
            collider_contact(position_b, half_b, shape_b, position_a, half_a, shape_a)
                .map(|(normal, penetration)| (-normal, penetration))
        }
        (ColliderShape::Box, ColliderShape::Box) => {
            let delta = position_a - position_b;
            let overlap = half_a + half_b - delta.abs();
            if overlap.min_element() <= 0.0 {
                return None;
            }
            let axis = if overlap.x < overlap.y && overlap.x < overlap.z {
                0
            } else if overlap.y < overlap.z {
                1
            } else {
                2
            };
            let mut normal = Vec3::ZERO;
            normal[axis] = if delta[axis] >= 0.0 { 1.0 } else { -1.0 };
            Some((normal, overlap[axis]))
        }
    }
}

fn physics_step(state: &mut SceneState, delta_seconds: f32) -> Vec<(String, String)> {
    let dt = delta_seconds.clamp(0.0, 0.05);
    if dt == 0.0 {
        return Vec::new();
    }
    let colliders: Vec<ColliderSnapshot> = state
        .project
        .entities
        .iter()
        .filter_map(|entity| {
            let (shape, trigger) = collider_for(entity)?;
            let body_mass = entity
                .components
                .iter()
                .find_map(|component| match component {
                    ComponentData::RigidBody { mass, .. } => Some((*mass).max(0.01)),
                    _ => None,
                });
            let dynamic = body_mass.is_some();
            Some(ColliderSnapshot {
                id: entity.id.clone(),
                position: Vec3::from_array(entity.transform.pos),
                half_extents: collider_extents(entity, shape),
                shape,
                trigger,
                dynamic,
                mass: body_mass.unwrap_or(f32::INFINITY),
            })
        })
        .collect();
    let body_ids: Vec<String> = state
        .project
        .entities
        .iter()
        .filter_map(|entity| {
            entity
                .components
                .iter()
                .any(|component| matches!(component, ComponentData::RigidBody { .. }))
                .then(|| entity.id.clone())
        })
        .collect();
    let mut contacts = HashSet::new();

    for body_id in body_ids {
        let Some(body_index) = state
            .project
            .entities
            .iter()
            .position(|entity| entity.id == body_id)
        else {
            continue;
        };
        let body = &state.project.entities[body_index];
        let use_gravity = body
            .components
            .iter()
            .find_map(|component| match component {
                ComponentData::RigidBody { use_gravity, .. } => Some(*use_gravity),
                _ => None,
            })
            .unwrap_or(true);
        let body_mass = body
            .components
            .iter()
            .find_map(|component| match component {
                ComponentData::RigidBody { mass, .. } => Some((*mass).max(0.01)),
                _ => None,
            })
            .unwrap_or(1.0);
        let body_shape = collider_for(body);
        let half_extents = body_shape
            .map(|(shape, _)| collider_extents(body, shape))
            .unwrap_or(Vec3::new(0.5, 0.5, 0.5));
        let velocity = state.physics.velocities.entry(body_id.clone()).or_default();
        if use_gravity {
            velocity.y -= 9.81 * dt;
        }
        let mut position = Vec3::from_array(body.transform.pos) + *velocity * dt;
        let mut velocity = *velocity;

        for collider in &colliders {
            if collider.id == body_id || (collider.dynamic && collider.id > body_id) {
                continue;
            }
            let Some((normal, penetration)) = collider_contact(
                position,
                half_extents,
                body_shape
                    .map(|(shape, _)| shape)
                    .unwrap_or(ColliderShape::Box),
                collider.position,
                collider.half_extents,
                collider.shape,
            ) else {
                continue;
            };
            let pair = if body_id < collider.id {
                (body_id.clone(), collider.id.clone())
            } else {
                (collider.id.clone(), body_id.clone())
            };
            contacts.insert(pair);
            let body_is_trigger = body_shape.is_some_and(|(_, trigger)| trigger);
            if body_is_trigger || collider.trigger {
                continue;
            }
            let correction = if collider.dynamic {
                collider.mass / (body_mass + collider.mass)
            } else {
                1.0
            };
            position += normal * (penetration * correction);
            let velocity_into_surface = velocity.dot(normal);
            if velocity_into_surface < 0.0 {
                velocity -= normal * velocity_into_surface;
            }
        }

        state.project.entities[body_index].transform.pos = position.to_array();
        state.physics.velocities.insert(body_id, velocity);
    }

    let entered = contacts
        .difference(&state.physics.contacts)
        .cloned()
        .collect();
    state.physics.contacts = contacts;
    entered
}

impl RuntimeInput {
    fn key_name(name: &str) -> String {
        let name = name.trim().to_ascii_lowercase();
        match name.as_str() {
            "w" | "a" | "s" | "d" => format!("key{name}"),
            " " | "spacebar" => "space".into(),
            "enter" => "enter".into(),
            _ => name,
        }
    }

    fn key_down(&self, name: &str) -> bool {
        self.keys.contains(&Self::key_name(name))
    }

    fn key_pressed(&self, name: &str) -> bool {
        self.just_pressed_keys.contains(&Self::key_name(name))
    }

    fn mouse_down(&self, name: &str) -> bool {
        self.mouse_buttons
            .contains(&name.trim().to_ascii_lowercase())
    }
}

fn format_script_error(error: &str) -> String {
    if let Some(start) = error.find("[string \"") {
        if let Some(end) = error[start + 9..].find("\"]") {
            let name = &error[start + 9..start + 9 + end];
            let tail = &error[start + 9 + end + 2..];
            if let Some(line) = tail.trim_start().strip_prefix(':') {
                return format!("{name}:{line}");
            }
        }
    }
    if let Some(pos) = error.find("]:") {
        let remainder = &error[pos + 2..];
        return format!("scripts/entity.lua:{remainder}");
    }
    if let Some(pos) = error.find(":[") {
        return format!("scripts/entity.lua:{}", &error[pos + 2..]);
    }
    error.to_string()
}

fn execute_lua_update(
    state: &mut SceneState,
    dt: f32,
    input: &RuntimeInput,
    collisions: &[(String, String)],
    active_contacts: &HashSet<(String, String)>,
) {
    if !state.playing {
        return;
    }
    let lua = match state.lua.take() {
        Some(lua) => lua,
        None => return,
    };
    let registry_scene: HashMap<String, (f32, f32, f32)> = state
        .project
        .entities
        .iter()
        .map(|e| {
            (
                e.id.clone(),
                (e.transform.pos[0], e.transform.pos[1], e.transform.pos[2]),
            )
        })
        .collect();
    if let Ok(ozvyx) = lua.create_table() {
        if let Ok(scene) = lua.create_table() {
            if let Ok(move_scene) =
                lua.create_function(|lua, (id, x, y, z): (String, f32, f32, f32)| {
                    let mut target = lua
                        .app_data_mut::<MoveRequest>()
                        .ok_or_else(|| mlua::Error::RuntimeError("move API unavailable".into()))?;
                    target.moves.push((id, [x, y, z]));
                    Ok(())
                })
            {
                let _ = scene.set("move", move_scene);
            }
            let registry = registry_scene.clone();
            let get_position = lua.create_function(move |_lua, id: String| {
                Ok(registry.get(&id).copied().unwrap_or((0.0, 0.0, 0.0)))
            });
            if let Ok(fun) = get_position {
                let _ = scene.set("get_position", fun);
            }
            let _ = ozvyx.set("scene", scene);
        }
        if let Ok(input_api) = lua.create_table() {
            let key_input = input.clone();
            if let Ok(fun) =
                lua.create_function(move |_lua, key: String| Ok(key_input.key_down(&key)))
            {
                let _ = input_api.set("key_down", fun);
            }
            let pressed_input = input.clone();
            if let Ok(fun) =
                lua.create_function(move |_lua, key: String| Ok(pressed_input.key_pressed(&key)))
            {
                let _ = input_api.set("key_pressed", fun);
            }
            let mouse_input = input.clone();
            if let Ok(fun) =
                lua.create_function(move |_lua, button: String| Ok(mouse_input.mouse_down(&button)))
            {
                let _ = input_api.set("mouse_down", fun);
            }
            let touches = input.touches.clone();
            if let Ok(fun) = lua.create_function(move |_lua, ()| Ok(touches.len())) {
                let _ = input_api.set("touch_count", fun);
            }
            let touches = input.touches.clone();
            if let Ok(fun) = lua.create_function(move |lua, index: usize| {
                let Some(point) = touches.get(index) else {
                    return Ok(None);
                };
                let result = lua.create_table()?;
                result.set("x", point.x)?;
                result.set("y", point.y)?;
                Ok(Some(result))
            }) {
                let _ = input_api.set("touch_position", fun);
            }
            let _ = ozvyx.set("input", input_api);
        }
        if let Ok(physics_api) = lua.create_table() {
            let velocities = state
                .physics
                .velocities
                .iter()
                .map(|(id, velocity)| (id.clone(), velocity.to_array()))
                .collect::<HashMap<_, _>>();
            if let Ok(fun) = lua.create_function(move |_lua, id: String| {
                let value = velocities.get(&id).copied().unwrap_or([0.0; 3]);
                Ok((value[0], value[1], value[2]))
            }) {
                let _ = physics_api.set("get_velocity", fun);
            }
            if let Ok(fun) = lua.create_function(|lua, (id, x, y, z): (String, f32, f32, f32)| {
                let mut target = lua
                    .app_data_mut::<MoveRequest>()
                    .ok_or_else(|| mlua::Error::RuntimeError("physics API unavailable".into()))?;
                target.velocities.push((id, [x, y, z]));
                Ok(())
            }) {
                let _ = physics_api.set("set_velocity", fun);
            }
            let contacts = active_contacts.clone();
            if let Ok(fun) = lua.create_function(move |_lua, (a, b): (String, String)| {
                let pair = if a < b { (a, b) } else { (b, a) };
                Ok(contacts.contains(&pair))
            }) {
                let _ = physics_api.set("is_colliding", fun);
            }
            let _ = ozvyx.set("physics", physics_api);
        }
        if let Ok(audio_api) = lua.create_table() {
            if let Ok(fun) = lua.create_function(|lua, (asset, volume): (String, f32)| {
                let mut target = lua
                    .app_data_mut::<MoveRequest>()
                    .ok_or_else(|| mlua::Error::RuntimeError("audio API unavailable".into()))?;
                target.audio.push((asset, volume));
                Ok(())
            }) {
                let _ = audio_api.set("play", fun);
            }
            let _ = ozvyx.set("audio", audio_api);
        }
        if let Ok(events_api) = lua.create_table() {
            let collision_events = collisions.to_vec();
            if let Ok(fun) = lua.create_function(move |lua, ()| {
                let result = lua.create_table()?;
                for (index, (a, b)) in collision_events.iter().enumerate() {
                    let event = lua.create_table()?;
                    event.set("a", a.as_str())?;
                    event.set("b", b.as_str())?;
                    result.set(index + 1, event)?;
                }
                Ok(result)
            }) {
                let _ = events_api.set("collisions", fun);
            }
            let _ = ozvyx.set("events", events_api);
        }
        if let Ok(time) = lua.create_table() {
            let _ = time.set("delta", dt);
            let _ = ozvyx.set("time", time);
        }
        let _ = lua.globals().set("ozvyx", ozvyx);
    }
    lua.set_app_data(MoveRequest::default());
    let mut sources = Vec::new();
    let project_language = state.project.script_language.as_str();
    for entity in &state.project.entities {
        for component in &entity.components {
            if let ComponentData::Script { lang, source } = component {
                if lang == project_language && lang == "lua" {
                    sources.push(source.clone());
                }
            }
        }
    }
    for source in sources {
        if let Err(error) = lua.load(&source).set_name("scripts/entity.lua").exec() {
            state.log(ConsoleKind::Error, format_script_error(&error.to_string()));
        }
        if let Ok(update) = lua.globals().get::<mlua::Function>("update") {
            if let Err(error) = update.call::<()>(dt) {
                state.log(ConsoleKind::Error, format_script_error(&error.to_string()));
            }
        }
    }
    if let Some(request) = lua.app_data_ref::<MoveRequest>() {
        for (id, pos) in &request.moves {
            if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == *id) {
                entity.transform.pos = *pos;
            }
        }
        for (id, velocity) in &request.velocities {
            state
                .physics
                .velocities
                .insert(id.clone(), Vec3::from_array(*velocity));
        }
        state.audio_requests.extend(request.audio.iter().cloned());
    }
    state.lua = Some(lua);
}

fn execute_javascript_update(
    state: &mut SceneState,
    dt: f32,
    input: &RuntimeInput,
    collisions: &[(String, String)],
    active_contacts: &HashSet<(String, String)>,
) {
    if !state.playing {
        return;
    }
    let frame = script_frame(state, dt, input, collisions, active_contacts);
    let result = match state.javascript.as_mut() {
        Some(adapter) => adapter.execute(&frame),
        None => return,
    };
    match result {
        Ok(commands) => apply_script_commands(state, commands),
        Err(error) => state.log(ConsoleKind::Error, format!("JavaScript: {error}")),
    }
}

fn execute_python_update(
    state: &mut SceneState,
    dt: f32,
    input: &RuntimeInput,
    collisions: &[(String, String)],
    active_contacts: &HashSet<(String, String)>,
) {
    if !state.playing {
        return;
    }
    let frame = script_frame(state, dt, input, collisions, active_contacts);
    let result = match state.python.as_mut() {
        Some(adapter) => adapter.execute(&frame),
        None => return,
    };
    match result {
        Ok(commands) => apply_script_commands(state, commands),
        Err(error) => state.log(ConsoleKind::Error, format!("Python: {error}")),
    }
}

fn execute_wasm_update(
    state: &mut SceneState,
    dt: f32,
    input: &RuntimeInput,
    collisions: &[(String, String)],
    active_contacts: &HashSet<(String, String)>,
) {
    if !state.playing {
        return;
    }
    let frame = script_frame(state, dt, input, collisions, active_contacts);
    let result = match state.wasm.as_mut() {
        Some(adapter) => adapter.execute(&frame),
        None => return,
    };
    match result {
        Ok(commands) => apply_script_commands(state, commands),
        Err(error) => state.log(ConsoleKind::Error, format!("WASM: {error}")),
    }
}

fn script_frame(
    state: &SceneState,
    dt: f32,
    input: &RuntimeInput,
    collisions: &[(String, String)],
    active_contacts: &HashSet<(String, String)>,
) -> serde_json::Value {
    serde_json::json!({
        "delta": dt,
        "positions": state.project.entities.iter().map(|entity| {
            (entity.id.clone(), entity.transform.pos)
        }).collect::<HashMap<_, _>>(),
        "keys": input.keys,
        "just_pressed_keys": input.just_pressed_keys,
        "mouse_buttons": input.mouse_buttons,
        "touches": input.touches.iter().map(|touch| [touch.x, touch.y]).collect::<Vec<_>>(),
        "velocities": state.physics.velocities.iter().map(|(id, velocity)| {
            (id.clone(), velocity.to_array())
        }).collect::<HashMap<_, _>>(),
        "contacts": active_contacts,
        "collisions": collisions.iter().map(|(a, b)| serde_json::json!({"a": a, "b": b})).collect::<Vec<_>>(),
    })
}

fn apply_script_commands(state: &mut SceneState, commands: ScriptCommands) {
    for (id, position) in commands.moves {
        if let Some(entity) = state
            .project
            .entities
            .iter_mut()
            .find(|entity| entity.id == id)
        {
            entity.transform.pos = position;
        }
    }
    for (id, velocity) in commands.velocities {
        state
            .physics
            .velocities
            .insert(id, Vec3::from_array(velocity));
    }
    state.audio_requests.extend(commands.audio);
}

#[derive(Default)]
struct MoveRequest {
    moves: Vec<(String, [f32; 3])>,
    velocities: Vec<(String, [f32; 3])>,
    audio: Vec<(String, f32)>,
}

#[cfg(not(target_os = "android"))]
fn choose_project_file(save: bool) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().add_filter("OzvyX project", &["ozvyx"]);
    if save {
        dialog.set_file_name("project.ozvyx").save_file()
    } else {
        dialog.pick_file()
    }
}

#[cfg(target_os = "android")]
fn choose_project_file(_save: bool) -> Option<PathBuf> {
    None
}

#[cfg(not(target_os = "android"))]
fn choose_asset_files() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .add_filter(
            "Assets",
            &["gltf", "glb", "png", "jpg", "jpeg", "wav", "ogg", "wasm"],
        )
        .pick_files()
}

#[cfg(target_os = "android")]
fn choose_asset_files() -> Option<Vec<PathBuf>> {
    None
}

#[cfg(not(target_os = "android"))]
fn choose_icon_file() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("PNG image", &["png"])
        .pick_file()
}

#[cfg(target_os = "android")]
fn choose_icon_file() -> Option<PathBuf> {
    None
}

fn save_project(state: &mut SceneState) {
    let Some(path) = choose_project_file(true) else {
        return;
    };
    if let Err(error) = write_project(&path, &state.project) {
        state.log(ConsoleKind::Error, format!("Save failed: {error}"));
        return;
    }
    state.current_file = Some(path.clone());
    state.log(ConsoleKind::Info, format!("Saved {}", path.display()));
}

fn load_project(state: &mut SceneState) {
    let Some(path) = choose_project_file(false) else {
        return;
    };
    match read_project(&path) {
        Ok(project) => {
            state.push_undo();
            state.project = project;
            state.selected = None;
            state.current_file = Some(path.clone());
            state.log(ConsoleKind::Info, format!("Loaded {}", path.display()));
        }
        Err(error) => state.log(ConsoleKind::Error, format!("Load failed: {error}")),
    }
}

fn start_android_build(state: &mut SceneState) {
    if state.build_active {
        return;
    }
    let input_bundle =
        std::env::temp_dir().join(format!("ozvyx-export-{}.ozvyx", std::process::id()));
    if let Err(error) = write_project(&input_bundle, &state.project) {
        state.log(
            ConsoleKind::Error,
            format!("Cannot prepare project bundle for Android: {error}"),
        );
        return;
    }
    let output = PathBuf::from(state.export_output.trim());
    let config = match crate::android_build::BuildConfig::from_project(
        &input_bundle,
        Some(state.project.name.clone()),
        Some(state.project.package_id.clone()),
        Some(state.export_version.clone()),
        (!state.export_icon.trim().is_empty()).then(|| PathBuf::from(state.export_icon.trim())),
        Some(output),
    ) {
        Ok(config) => config,
        Err(error) => {
            let _ = fs::remove_file(input_bundle);
            state.log(
                ConsoleKind::Error,
                format!("Android export settings invalid: {error}"),
            );
            return;
        }
    };
    let (sender, receiver) = mpsc::channel();
    let worker_input = input_bundle.clone();
    let worker = thread::spawn(move || {
        let output = config.output.clone();
        let result = crate::android_build::build_apk(&config, |line| {
            let _ = sender.send(BuildMessage::Log(line.to_owned()));
        })
        .map(|()| output)
        .map_err(|error| error.to_string());
        let _ = sender.send(BuildMessage::Finished(result));
        let _ = fs::remove_file(worker_input);
    });
    state.build_active = true;
    state.build_status = "Preparing Android build".into();
    state.build_logs.clear();
    state.build_monitor = Some(BuildMonitor {
        messages: Mutex::new(receiver),
        worker,
        input_bundle,
    });
    state.active_code_tab = CodeTab::Console;
}

fn poll_android_build(mut state: ResMut<SceneState>) {
    let mut messages = Vec::new();
    let mut channel_error = None;
    if let Some(monitor) = state.build_monitor.as_ref() {
        match monitor.messages.lock() {
            Ok(receiver) => messages.extend(receiver.try_iter()),
            Err(error) => {
                channel_error = Some(format!("Android build log channel failed: {error}"))
            }
        }
    }
    if let Some(error) = channel_error {
        state.build_active = false;
        state.build_status = "Build monitor failed".into();
        state.log(ConsoleKind::Error, error);
    }
    let mut finished = false;
    for message in messages {
        match message {
            BuildMessage::Log(line) => {
                state.build_status = line.clone();
                state.build_logs.push(line.clone());
                if state.build_logs.len() > 1000 {
                    state.build_logs.remove(0);
                }
                state.log(ConsoleKind::Info, line);
            }
            BuildMessage::Finished(Ok(path)) => {
                state.build_active = false;
                state.build_status = format!("APK ready: {}", path.display());
                state.log(
                    ConsoleKind::Info,
                    format!("Android APK created at {}", path.display()),
                );
                finished = true;
            }
            BuildMessage::Finished(Err(error)) => {
                state.build_active = false;
                state.build_status = format!("Build failed: {error}");
                let status = state.build_status.clone();
                state.log(ConsoleKind::Error, status);
                finished = true;
            }
        }
    }
    let worker_panicked = !finished
        && state
            .build_monitor
            .as_ref()
            .is_some_and(|monitor| monitor.worker.is_finished());
    if worker_panicked {
        state.build_active = false;
        state.build_status = "Build worker terminated unexpectedly".into();
        let status = state.build_status.clone();
        state.log(ConsoleKind::Error, status);
        finished = true;
    }
    if finished {
        if let Some(monitor) = state.build_monitor.take() {
            let _ = monitor.worker.join();
            let _ = fs::remove_file(monitor.input_bundle);
        }
    }
}

fn import_asset_files(state: &mut SceneState, files: &[PathBuf]) {
    let destination_root = PathBuf::from("assets/ozvyx");
    for source in files {
        let Some(extension) = source
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
        else {
            state.log(
                ConsoleKind::Error,
                format!("Asset has no supported extension: {}", source.display()),
            );
            continue;
        };
        let kind = match extension.as_str() {
            "gltf" | "glb" => AssetKind::Gltf,
            "png" | "jpg" | "jpeg" => AssetKind::Texture,
            "wav" | "ogg" => AssetKind::Audio,
            "wasm" => AssetKind::Wasm,
            _ => {
                state.log(
                    ConsoleKind::Error,
                    format!("Unsupported asset type: {}", source.display()),
                );
                continue;
            }
        };
        let Some(original_name) = source
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            state.log(
                ConsoleKind::Error,
                format!("Invalid asset filename: {}", source.display()),
            );
            continue;
        };
        let unique_folder = format!(
            "{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            state.project.assets.len()
        );
        let source_folder = source.parent().unwrap_or_else(|| Path::new("."));
        let destination_folder = destination_root.join(&unique_folder);
        let mut copied_files = Vec::new();
        let main_destination = destination_folder.join(&original_name);
        if let Err(error) = fs::create_dir_all(&destination_folder)
            .and_then(|()| fs::copy(source, &main_destination).map(|_| ()))
        {
            state.log(
                ConsoleKind::Error,
                format!("Asset import failed for {}: {error}", source.display()),
            );
            continue;
        }
        copied_files.push((main_destination.clone(), kind, original_name.clone()));

        if kind == AssetKind::Gltf && extension == "gltf" {
            match fs::read(source).and_then(|bytes| {
                serde_json::from_slice::<serde_json::Value>(&bytes).map_err(std::io::Error::other)
            }) {
                Ok(document) => {
                    let uris = ["buffers", "images"]
                        .into_iter()
                        .filter_map(|field| {
                            document.get(field).and_then(serde_json::Value::as_array)
                        })
                        .flat_map(|entries| entries.iter())
                        .filter_map(|entry| entry.get("uri").and_then(serde_json::Value::as_str))
                        .filter(|uri| !uri.starts_with("data:"))
                        .map(str::to_string)
                        .collect::<Vec<_>>();
                    let mut dependency_failed = false;
                    for uri in uris {
                        let relative = Path::new(&uri);
                        if relative
                            .components()
                            .any(|component| !matches!(component, PathComponent::Normal(_)))
                        {
                            state.log(ConsoleKind::Error, format!("Unsafe glTF asset URI: {uri}"));
                            dependency_failed = true;
                            break;
                        }
                        let dependency = source_folder.join(relative);
                        let target = destination_folder.join(relative);
                        if let Some(parent) = target.parent() {
                            if let Err(error) = fs::create_dir_all(parent)
                                .and_then(|()| fs::copy(&dependency, &target).map(|_| ()))
                            {
                                state.log(
                                    ConsoleKind::Error,
                                    format!("Missing glTF dependency {uri}: {error}"),
                                );
                                dependency_failed = true;
                                break;
                            }
                        }
                        let dep_kind = match dependency
                            .extension()
                            .and_then(|value| value.to_str())
                            .map(str::to_ascii_lowercase)
                            .as_deref()
                        {
                            Some("png" | "jpg" | "jpeg") => AssetKind::Texture,
                            _ => AssetKind::Gltf,
                        };
                        copied_files.push((target, dep_kind, uri));
                    }
                    if dependency_failed {
                        let _ = fs::remove_dir_all(&destination_folder);
                        continue;
                    }
                }
                Err(error) => {
                    let _ = fs::remove_dir_all(&destination_folder);
                    state.log(
                        ConsoleKind::Error,
                        format!("Invalid glTF file {}: {error}", source.display()),
                    );
                    continue;
                }
            }
        }

        state.push_undo();
        for (path, asset_kind, name) in copied_files {
            let Ok(relative) = path.strip_prefix("assets") else {
                continue;
            };
            let asset_path = relative.to_string_lossy().replace('\\', "/");
            state.project.assets.push(AssetData {
                path: asset_path.clone(),
                name: name.clone(),
                kind: asset_kind,
            });
            match asset_kind {
                AssetKind::Gltf if path == main_destination => {
                    let mut entity = EntityData {
                        id: next_id(),
                        name: Path::new(&name)
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .unwrap_or("Imported Model")
                            .to_string(),
                        parent_id: None,
                        transform: TransformData::default(),
                        components: vec![ComponentData::GltfModel { asset: asset_path }],
                    };
                    entity.transform.pos[0] = 1.5;
                    state.project.entities.push(entity);
                }
                AssetKind::Texture if path == main_destination => {
                    let mut entity = EntityData::primitive(
                        Path::new(&name)
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .unwrap_or("Textured Mesh"),
                        PrimitiveKind::Box,
                    );
                    entity.transform.pos = [1.5, 0.5, 0.0];
                    if let Some(ComponentData::Mesh { texture, .. }) = entity.components.first_mut()
                    {
                        *texture = Some(asset_path);
                    }
                    state.project.entities.push(entity);
                }
                AssetKind::Audio if path == main_destination => {
                    state.project.entities.push(EntityData {
                        id: next_id(),
                        name: Path::new(&name)
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .unwrap_or("Audio Source")
                            .to_string(),
                        parent_id: None,
                        transform: TransformData::default(),
                        components: vec![ComponentData::AudioSource {
                            asset: asset_path,
                            volume: 1.0,
                            looping: false,
                        }],
                    });
                }
                _ => {}
            }
        }
        state.log(ConsoleKind::Info, format!("Imported {original_name}"));
    }
}

fn write_project(path: &PathBuf, project: &Project) -> Result<(), Box<dyn std::error::Error>> {
    let file = File::create(path)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("project.json", options)?;
    zip.write_all(
        serde_json::to_vec_pretty(&serde_json::json!({
            "name": project.name,
            "packageId": project.package_id,
            "scriptLanguage": project.script_language
        }))?
        .as_slice(),
    )?;
    zip.start_file("scene.json", options)?;
    zip.write_all(serde_json::to_vec_pretty(project)?.as_slice())?;
    for entity in &project.entities {
        for component in &entity.components {
            if let ComponentData::Script { lang, source } = component {
                let extension = match lang.as_str() {
                    "lua" => "lua",
                    "javascript" => "js",
                    "python" => "py",
                    _ => "txt",
                };
                zip.start_file(format!("scripts/{}.{extension}", entity.id), options)?;
                zip.write_all(source.as_bytes())?;
            }
        }
    }
    for asset in &project.assets {
        validate_asset_path(&asset.path)?;
        let source = Path::new("assets").join(&asset.path);
        zip.start_file(format!("assets/{}", asset.path), options)?;
        let mut input = File::open(source)?;
        std::io::copy(&mut input, &mut zip)?;
    }
    zip.finish()?;
    Ok(())
}

fn validate_asset_path(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let relative = Path::new(path);
    if path.is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, PathComponent::Normal(_)))
    {
        return Err(format!("Invalid project asset path: {path}").into());
    }
    Ok(())
}

fn read_project(path: &PathBuf) -> Result<Project, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let zip = ZipArchive::new(file)?;
    read_project_archive(zip, Path::new("assets"))
}

#[cfg(any(target_os = "android", test))]
fn read_project_bytes(
    bytes: &[u8],
    asset_root: &Path,
) -> Result<Project, Box<dyn std::error::Error>> {
    let zip = ZipArchive::new(std::io::Cursor::new(bytes))?;
    read_project_archive(zip, asset_root)
}

fn read_project_archive<R: Read + std::io::Seek>(
    mut zip: ZipArchive<R>,
    asset_root: &Path,
) -> Result<Project, Box<dyn std::error::Error>> {
    let mut scene = zip.by_name("scene.json")?;
    let mut json = String::new();
    scene.read_to_string(&mut json)?;
    drop(scene);
    let project: Project = serde_json::from_str(&json)?;
    for asset in &project.assets {
        validate_asset_path(&asset.path)?;
        let archive_name = format!("assets/{}", asset.path);
        let mut entry = zip.by_name(&archive_name)?;
        let destination = asset_root.join(&asset.path);
        let parent = destination
            .parent()
            .ok_or("Invalid project asset destination")?;
        fs::create_dir_all(parent)?;
        let mut output = File::create(destination)?;
        std::io::copy(&mut entry, &mut output)?;
    }
    Ok(project)
}

#[cfg(target_os = "android")]
fn load_embedded_project(mut state: ResMut<SceneState>) {
    let Some(bytes) = crate::generated_project::EMBEDDED_PROJECT else {
        state.log(
            ConsoleKind::Error,
            "APK is missing its embedded .ozvyx project bundle",
        );
        return;
    };
    let Some(root) = bevy::android::ANDROID_APP
        .get()
        .and_then(|app| app.internal_data_path())
    else {
        state.log(
            ConsoleKind::Error,
            "Android did not provide an app-private data directory",
        );
        return;
    };
    if let Err(error) = fs::create_dir_all(&root).and_then(|()| std::env::set_current_dir(&root)) {
        state.log(
            ConsoleKind::Error,
            format!("Cannot prepare Android project storage: {error}"),
        );
        return;
    }
    match read_project_bytes(bytes, Path::new("assets")) {
        Ok(project) => {
            state.project = project;
            state.start_play();
            if state.playing {
                state.exported_game = true;
                state.log(ConsoleKind::Info, "Running embedded game project");
            }
        }
        Err(error) => state.log(
            ConsoleKind::Error,
            format!("Cannot load embedded project: {error}"),
        ),
    }
}

#[cfg(target_os = "android")]
fn prepare_android_data_directory(state: &mut SceneState) {
    let Some(root) = bevy::android::ANDROID_APP
        .get()
        .and_then(|app| app.internal_data_path())
    else {
        state.log(
            ConsoleKind::Error,
            "Android did not provide an app-private data directory",
        );
        return;
    };
    if let Err(error) = fs::create_dir_all(&root).and_then(|()| std::env::set_current_dir(&root)) {
        state.log(
            ConsoleKind::Error,
            format!("Cannot prepare Android project storage: {error}"),
        );
    }
}

#[cfg(not(target_os = "android"))]
fn load_embedded_project() {}

#[cfg(not(target_os = "android"))]
fn prepare_android_data_directory(_state: &mut SceneState) {}

#[cfg_attr(target_os = "android", bevy::prelude::bevy_main)]
fn main() {
    let mut state = SceneState::default();
    state.export_version = "1.0.0".into();
    state.export_output = "dist/game-debug.apk".into();
    state.export_icon.clear();
    #[cfg(not(target_os = "android"))]
    {
        state.show_start_screen = true;
    }
    prepare_android_data_directory(&mut state);
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "OzvyX Studio".into(),
                resolution: (1280, 800).into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(EguiPlugin::default())
        .insert_resource(state)
        .insert_resource(CameraRig::default())
        .insert_resource(DragGizmo::default())
        .add_systems(Startup, (setup, load_embedded_project).chain())
        .add_systems(
            Update,
            (
                sync_scene,
                update_camera,
                gizmo_drag,
                execute_play_update,
                editor_ui,
                poll_android_build,
                sync_lua_to_ecs,
                sync_audio,
            )
                .chain(),
        )
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Camera3d::default(),
        Camera {
            clear_color: ClearColorConfig::Custom(Color::srgba(0.055, 0.065, 0.09, 1.0)),
            ..default()
        },
        Transform::from_xyz(8.0, 7.0, 10.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 9000.0,
            ..default()
        },
        Transform::from_xyz(6.0, 10.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    // Grid is a runtime-generated set of thin boxes.
    for i in -10..=10 {
        let t = i as f32 * 0.5;
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::new(10.0, 0.012, 0.012))),
            MeshMaterial3d(materials.add(Color::srgba(0.25, 0.28, 0.34, 0.7))),
            Transform::from_xyz(0.0, -0.01, t),
        ));
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::new(0.012, 0.012, 10.0))),
            MeshMaterial3d(materials.add(Color::srgba(0.25, 0.28, 0.34, 0.7))),
            Transform::from_xyz(t, -0.01, 0.0),
        ));
    }
}

fn sync_scene(
    mut commands: Commands,
    state: Res<SceneState>,
    asset_server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut primitive_meshes: Local<HashMap<PrimitiveKind, Handle<Mesh>>>,
    mut material_cache: Local<HashMap<Option<String>, Handle<StandardMaterial>>>,
    query: Query<(Entity, &OzvyEntity)>,
) {
    let wanted: std::collections::HashSet<String> = state
        .project
        .entities
        .iter()
        .map(|e| e.id.clone())
        .collect();
    for (entity, marker) in &query {
        if !wanted.contains(&marker.0) {
            commands.entity(entity).despawn();
        }
    }
    for data in &state.project.entities {
        let transform = to_bevy_transform(&data.transform);
        let mut existing = None;
        for (entity, marker) in &query {
            if marker.0 == data.id {
                existing = Some(entity);
                break;
            }
        }
        let mesh = data.components.iter().find_map(|c| match c {
            ComponentData::Mesh { primitive, .. } => Some(*primitive),
            _ => None,
        });
        let gltf = data
            .components
            .iter()
            .find_map(|component| match component {
                ComponentData::GltfModel { asset } => Some(asset),
                _ => None,
            });
        if let Some(entity) = existing {
            commands.entity(entity).insert(transform);
        } else if let Some(asset) = gltf {
            commands.spawn((
                WorldAssetRoot(asset_server.load(format!("{}#Scene0", asset))),
                transform,
                OzvyEntity(data.id.clone()),
            ));
        } else if let Some(kind) = mesh {
            let mesh_handle = primitive_meshes
                .entry(kind)
                .or_insert_with(|| {
                    meshes.add(match kind {
                        PrimitiveKind::Box => Mesh::from(Cuboid::new(1.0, 1.0, 1.0)),
                        PrimitiveKind::Sphere => Mesh::from(Sphere::new(0.5)),
                        PrimitiveKind::Cylinder => Mesh::from(Cylinder::new(0.5, 1.0)),
                        PrimitiveKind::Plane => Mesh::from(Plane3d::default()),
                    })
                })
                .clone();
            let texture = data
                .components
                .iter()
                .find_map(|component| match component {
                    ComponentData::Mesh { texture, .. } => texture.clone(),
                    _ => None,
                });
            let material = material_cache
                .entry(texture.clone())
                .or_insert_with(|| {
                    materials.add(StandardMaterial {
                        base_color: Color::srgba(0.22, 0.48, 0.88, 1.0),
                        base_color_texture: texture.map(|path| asset_server.load(path)),
                        perceptual_roughness: 0.55,
                        ..default()
                    })
                })
                .clone();
            commands.spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(material),
                transform,
                OzvyEntity(data.id.clone()),
            ));
        }
    }
}

fn sync_audio(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut state: ResMut<SceneState>,
    playing_audio: Query<(Entity, &OzvyAudio)>,
) {
    if !state.playing {
        for (entity, _) in &playing_audio {
            commands.entity(entity).despawn();
        }
        return;
    }
    let active: HashSet<&str> = playing_audio
        .iter()
        .map(|(_, marker)| marker.0.as_str())
        .collect();
    for entity in &state.project.entities {
        if active.contains(entity.id.as_str()) {
            continue;
        }
        let Some((asset, volume, looping)) =
            entity
                .components
                .iter()
                .find_map(|component| match component {
                    ComponentData::AudioSource {
                        asset,
                        volume,
                        looping,
                    } if !asset.is_empty() => Some((asset, *volume, *looping)),
                    _ => None,
                })
        else {
            continue;
        };
        let playback = if looping {
            PlaybackSettings::LOOP
        } else {
            PlaybackSettings::DESPAWN
        };
        commands.spawn((
            AudioPlayer::new(asset_server.load::<bevy::audio::AudioSource>(asset.clone())),
            playback.with_volume(bevy::audio::Volume::Linear(volume.clamp(0.0, 1.0))),
            OzvyAudio(entity.id.clone()),
        ));
    }
    let requests = std::mem::take(&mut state.audio_requests);
    for (asset, volume) in requests {
        if !state
            .project
            .assets
            .iter()
            .any(|entry| entry.path == asset && entry.kind == AssetKind::Audio)
        {
            state.log(
                ConsoleKind::Error,
                format!("Audio asset is not imported: {asset}"),
            );
            continue;
        }
        commands.spawn((
            AudioPlayer::new(asset_server.load::<bevy::audio::AudioSource>(asset)),
            PlaybackSettings::DESPAWN
                .with_volume(bevy::audio::Volume::Linear(volume.clamp(0.0, 1.0))),
        ));
    }
}

fn to_bevy_transform(t: &TransformData) -> Transform {
    Transform {
        translation: Vec3::new(t.pos[0], t.pos[1], t.pos[2]),
        rotation: Quat::from_euler(
            EulerRot::XYZ,
            t.rot[0].to_radians(),
            t.rot[1].to_radians(),
            t.rot[2].to_radians(),
        ),
        scale: Vec3::new(t.scale[0], t.scale[1], t.scale[2]),
    }
}

fn sync_lua_to_ecs(state: Res<SceneState>, mut query: Query<(&OzvyEntity, &mut Transform)>) {
    let transforms: HashMap<String, &TransformData> = state
        .project
        .entities
        .iter()
        .map(|e| (e.id.clone(), &e.transform))
        .collect();
    for (marker, mut transform) in &mut query {
        if let Some(data) = transforms.get(&marker.0) {
            *transform = to_bevy_transform(data);
        }
    }
}

fn update_camera(
    mut rig: ResMut<CameraRig>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut motion: MessageReader<bevy::input::mouse::MouseMotion>,
    mut wheel: MessageReader<bevy::input::mouse::MouseWheel>,
    mut camera: Query<&mut Transform, With<Camera3d>>,
) {
    let mut delta = Vec2::ZERO;
    for event in motion.read() {
        delta += event.delta;
    }
    if mouse.pressed(MouseButton::Right) {
        rig.yaw -= delta.x * 0.006;
        rig.pitch = (rig.pitch - delta.y * 0.006).clamp(-1.5, 1.5);
    }
    for event in wheel.read() {
        rig.distance = (rig.distance - event.y * 0.8).clamp(2.0, 50.0);
    }
    if mouse.pressed(MouseButton::Middle) {
        let right = rig.distance * 0.0015;
        rig.target += Vec3::new(delta.x * right, -delta.y * right, 0.0);
    }
    for key in keys.get_pressed() {
        match key {
            KeyCode::KeyW => rig.distance = (rig.distance - 0.15).max(2.0),
            KeyCode::KeyS => rig.distance = (rig.distance + 0.15).min(50.0),
            _ => {}
        }
    }
    let sin_yaw = rig.yaw.sin();
    let cos_yaw = rig.yaw.cos();
    let sin_pitch = rig.pitch.sin();
    let cos_pitch = rig.pitch.cos();
    let position =
        rig.target + Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch) * rig.distance;
    if let Ok(mut transform) = camera.single_mut() {
        *transform = Transform::from_translation(position).looking_at(rig.target, Vec3::Y);
    }
}

fn gizmo_drag(
    mut state: ResMut<SceneState>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<bevy::input::mouse::MouseMotion>,
    mut drag: ResMut<DragGizmo>,
) {
    if mouse.just_pressed(MouseButton::Left) {
        drag.active = true;
    }
    if mouse.just_released(MouseButton::Left) {
        drag.active = false;
    }
    if !drag.active || state.playing {
        return;
    }
    let mut delta = Vec2::ZERO;
    for event in motion.read() {
        delta += event.delta;
    }
    if delta.length_squared() < 0.001 {
        return;
    }
    let amount = delta.x * 0.01;
    let mode = state.gizmo_mode;
    if let Some(entity) = state.selected_entity_mut() {
        match mode {
            GizmoMode::Translate => entity.transform.pos[0] += amount,
            GizmoMode::Rotate => entity.transform.rot[1] += amount.to_degrees(),
            GizmoMode::Scale => {
                let scale = (entity.transform.scale[0] + amount).clamp(0.05, 100.0);
                entity.transform.scale = [scale, scale, scale];
            }
        }
    }
}

fn execute_play_update(
    mut state: ResMut<SceneState>,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    touches: Res<bevy::input::touch::Touches>,
) {
    if !state.playing || state.paused {
        return;
    }
    let input = RuntimeInput {
        keys: keys
            .get_pressed()
            .map(|key| format!("{key:?}").to_ascii_lowercase())
            .collect(),
        just_pressed_keys: keys
            .get_just_pressed()
            .map(|key| format!("{key:?}").to_ascii_lowercase())
            .collect(),
        mouse_buttons: [
            (MouseButton::Left, "left"),
            (MouseButton::Right, "right"),
            (MouseButton::Middle, "middle"),
        ]
        .into_iter()
        .filter_map(|(button, name)| mouse.pressed(button).then(|| name.to_string()))
        .collect(),
        touches: touches.iter().map(|touch| touch.position()).collect(),
    };
    let collisions = physics_step(&mut state, time.delta_secs());
    let active_contacts = state.physics.contacts.clone();
    match state.project.script_language.as_str() {
        "javascript" => execute_javascript_update(
            &mut state,
            time.delta_secs(),
            &input,
            &collisions,
            &active_contacts,
        ),
        "python" => execute_python_update(
            &mut state,
            time.delta_secs(),
            &input,
            &collisions,
            &active_contacts,
        ),
        "rust-wasm" | "cpp-wasm" | "go-wasm" | "kotlin-wasm" => execute_wasm_update(
            &mut state,
            time.delta_secs(),
            &input,
            &collisions,
            &active_contacts,
        ),
        _ => execute_lua_update(
            &mut state,
            time.delta_secs(),
            &input,
            &collisions,
            &active_contacts,
        ),
    }
}

fn editor_ui(
    mut contexts: EguiContexts,
    mut state: ResMut<SceneState>,
    mut rig: ResMut<CameraRig>,
    keys: Res<ButtonInput<KeyCode>>,
) -> Result<(), bevy::ecs::error::BevyError> {
    let ctx = contexts.ctx_mut()?;
    if keys.pressed(KeyCode::ControlLeft) && keys.just_pressed(KeyCode::KeyP)
        || keys.pressed(KeyCode::SuperLeft) && keys.just_pressed(KeyCode::KeyP)
        || keys.pressed(KeyCode::SuperRight) && keys.just_pressed(KeyCode::KeyP)
    {
        state.show_command_palette = !state.show_command_palette;
    }
    if keys.just_pressed(KeyCode::Escape) && state.show_command_palette {
        state.show_command_palette = false;
    }
    if state.show_start_screen && !state.exported_game {
        egui::Window::new("Welcome to OzvyX")
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .default_size([760.0, 500.0])
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.add_space(28.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("◆ OzvyX Studio")
                            .size(28.0)
                            .strong()
                            .color(egui::Color32::from_rgb(145, 190, 255)),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new("Create a new 3D game")
                            .size(16.0)
                            .color(egui::Color32::from_rgb(194, 202, 216)),
                    );
                });
                ui.add_space(24.0);
                egui::Grid::new("start-template-grid")
                    .num_columns(3)
                    .spacing(egui::vec2(14.0, 14.0))
                    .show(ui, |ui| {
                        for (template, title, subtitle) in [
                            (
                                ProjectTemplate::Blank,
                                "Blank project",
                                "Start from a clean scene",
                            ),
                            (ProjectTemplate::Obby, "Obby", "Platforms and a finish zone"),
                            (ProjectTemplate::Arena, "Arena", "Arena floor and barriers"),
                            (
                                ProjectTemplate::Platformer,
                                "Platformer",
                                "Ground and jump platforms",
                            ),
                            (
                                ProjectTemplate::Tutorial,
                                "Tutorial",
                                "Learn movement with Lua",
                            ),
                        ] {
                            let response = ui.add_sized(
                                [220.0, 118.0],
                                egui::Button::new(
                                    egui::RichText::new(format!("{title}\n\n{subtitle}"))
                                        .size(13.0),
                                ),
                            );
                            if response.clicked() {
                                state.push_undo();
                                state.project = template_project(template);
                                state.selected = None;
                                state.tutorial_seen = template == ProjectTemplate::Tutorial;
                                state.show_start_screen = false;
                                state.log(ConsoleKind::Info, format!("Created {title} project"));
                            }
                        }
                    });
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Open .ozvyx").clicked() {
                            load_project(&mut state);
                            state.show_start_screen = false;
                        }
                        if ui.button("Continue without tutorial").clicked() {
                            state.show_start_screen = false;
                        }
                    });
                });
            });
        return Ok(());
    }
    if state.show_command_palette && !state.exported_game {
        let mut palette_open = true;
        egui::Window::new("Command Palette")
            .open(&mut palette_open)
            .resizable(false)
            .collapsible(false)
            .default_size([430.0, 320.0])
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, -40.0))
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("Type or choose a command")
                        .color(egui::Color32::from_rgb(150, 160, 178)),
                );
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .max_height(250.0)
                    .show(ui, |ui| {
                        if ui.button("▶ Play / start playtest").clicked() {
                            state.start_play();
                            state.show_command_palette = false;
                        }
                        if ui.button("■ Stop / restore scene").clicked() {
                            state.stop_play();
                            state.show_command_palette = false;
                        }
                        if ui.button("Save project (.ozvyx)").clicked() {
                            save_project(&mut state);
                            state.show_command_palette = false;
                        }
                        if ui.button("Load project (.ozvyx)").clicked() {
                            load_project(&mut state);
                            state.show_command_palette = false;
                        }
                        if ui.button("Export Android APK").clicked() {
                            state.show_export_panel = true;
                            state.show_command_palette = false;
                        }
                        ui.separator();
                        for (template, label) in [
                            (ProjectTemplate::Blank, "New Blank project"),
                            (ProjectTemplate::Obby, "New Obby project"),
                            (ProjectTemplate::Arena, "New Arena project"),
                            (ProjectTemplate::Platformer, "New Platformer project"),
                            (ProjectTemplate::Tutorial, "Open Tutorial project"),
                        ] {
                            if ui.button(label).clicked() {
                                state.push_undo();
                                state.project = template_project(template);
                                state.selected = None;
                                state.tutorial_seen = template == ProjectTemplate::Tutorial;
                                state.show_command_palette = false;
                                state.log(ConsoleKind::Info, format!("Created {label}"));
                            }
                        }
                    });
            });
        if !palette_open {
            state.show_command_palette = false;
        }
    }
    if state.exported_game {
        return Ok(());
    }
    let mut viewport_ui = egui::Ui::new(
        ctx.clone(),
        egui::Id::new("ozvyx_root_ui"),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(ctx.viewport_rect()),
    );
    if keys.just_pressed(KeyCode::KeyW) {
        state.gizmo_mode = GizmoMode::Translate;
    }
    if keys.just_pressed(KeyCode::KeyE) {
        state.gizmo_mode = GizmoMode::Rotate;
    }
    if keys.just_pressed(KeyCode::KeyR) {
        state.gizmo_mode = GizmoMode::Scale;
    }
    if keys.just_pressed(KeyCode::Delete) && state.selected.is_some() {
        state.push_undo();
        let id = state.selected.clone().unwrap();
        state.project.entities.retain(|e| e.id != id);
        state.selected = None;
    }
    if keys.pressed(KeyCode::ControlLeft) && keys.just_pressed(KeyCode::KeyZ) {
        if let Some(previous) = state.undo.pop() {
            let current = state.project.clone();
            state.redo.push(current);
            state.project = previous;
        }
    }
    if keys.pressed(KeyCode::ControlLeft) && keys.just_pressed(KeyCode::KeyY) {
        if let Some(next) = state.redo.pop() {
            let current = state.project.clone();
            state.undo.push(current);
            state.project = next;
        }
    }

    egui::Panel::top("toolbar").show(&mut viewport_ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("◆ OzvyX")
                    .color(egui::Color32::from_rgb(120, 180, 255))
                    .strong(),
            );
            ui.separator();
            if ui.button("▶ Play").clicked() {
                state.start_play();
            }
            if ui
                .button(if state.paused {
                    "▶ Resume"
                } else {
                    "Ⅱ Pause"
                })
                .clicked()
            {
                if state.playing {
                    state.paused = !state.paused;
                    let message = if state.paused { "Paused" } else { "Resumed" };
                    state.log(ConsoleKind::Info, message);
                } else {
                    state.log(ConsoleKind::Warning, "Press Play before pausing");
                }
            }
            if ui.button("■ Stop").clicked() {
                state.stop_play();
            }
            ui.separator();
            ui.add_enabled_ui(!state.playing, |ui| {
                egui::ComboBox::from_id_salt("project-language")
                    .selected_text(&state.project.script_language)
                    .show_ui(ui, |ui| {
                        let mut language = state.project.script_language.clone();
                        ui.selectable_value(&mut language, "lua".into(), "Lua");
                        ui.selectable_value(&mut language, "javascript".into(), "JavaScript");
                        ui.selectable_value(&mut language, "python".into(), "Python");
                        ui.selectable_value(&mut language, "rust-wasm".into(), "Rust (WASM)");
                        ui.selectable_value(&mut language, "cpp-wasm".into(), "C++ (WASM)");
                        ui.selectable_value(&mut language, "go-wasm".into(), "Go (WASM)");
                        ui.selectable_value(&mut language, "kotlin-wasm".into(), "Kotlin (WASM)");
                        if language != state.project.script_language {
                            state.push_undo();
                            state.project.script_language = language.clone();
                            for entity in &mut state.project.entities {
                                for component in &mut entity.components {
                                    if let ComponentData::Script { lang, .. } = component {
                                        *lang = language.clone();
                                    }
                                }
                            }
                        }
                    });
            });
            if ui.button("Save").clicked() {
                save_project(&mut state);
            }
            if ui.button("Load").clicked() {
                load_project(&mut state);
            }
            if ui.button("Export APK").clicked() {
                state.show_export_panel = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let status = if state.playing { "PLAYING" } else { "READY" };
                ui.label(egui::RichText::new(status).color(if state.playing {
                    egui::Color32::GREEN
                } else {
                    egui::Color32::LIGHT_GRAY
                }));
            });
        });
    });

    egui::Panel::left("left")
        .resizable(true)
        .default_size(260.0)
        .show(&mut viewport_ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Hierarchy");
                ui.text_edit_singleline(&mut state.hierarchy_search);
                ui.separator();
                let mut create_kind = None;
                ui.horizontal(|ui| {
                    if ui.button("+ Box").clicked() {
                        create_kind = Some(PrimitiveKind::Box);
                    }
                    if ui.button("+ Sphere").clicked() {
                        create_kind = Some(PrimitiveKind::Sphere);
                    }
                    if ui.button("+ Cylinder").clicked() {
                        create_kind = Some(PrimitiveKind::Cylinder);
                    }
                    if ui.button("+ Plane").clicked() {
                        create_kind = Some(PrimitiveKind::Plane);
                    }
                });
                if let Some(kind) = create_kind {
                    state.push_undo();
                    let name = match kind {
                        PrimitiveKind::Box => "Box",
                        PrimitiveKind::Sphere => "Sphere",
                        PrimitiveKind::Cylinder => "Cylinder",
                        PrimitiveKind::Plane => "Plane",
                    };
                    let entity = EntityData::primitive(name, kind);
                    state.selected = Some(entity.id.clone());
                    state.project.entities.push(entity);
                    state.log(ConsoleKind::Info, format!("Created {name}"));
                }
                let search = state.hierarchy_search.to_lowercase();
                let mut selected = state.selected.clone();
                let mut reparent: Option<(String, Option<String>)> = None;
                for entity in &state.project.entities {
                    if !search.is_empty() && !entity.name.to_lowercase().contains(&search) {
                        continue;
                    }
                    let label = format!("◆ {}", entity.name);
                    let response =
                        ui.selectable_label(selected.as_deref() == Some(&entity.id), label);
                    if response.clicked() {
                        selected = Some(entity.id.clone());
                    }
                    if response.drag_started() {}
                    if response.dragged() {
                        let pointer = ui.ctx().pointer_hover_pos();
                        if let Some(pos) = pointer {
                            if let Some(parent) = state.project.entities.iter().find(|e| {
                                e.id != entity.id && e.name.to_lowercase().contains(&search)
                            }) {
                                let _ = pos;
                                reparent = Some((entity.id.clone(), Some(parent.id.clone())));
                            }
                        }
                    }
                }
                state.selected = selected;
                if let Some((child, parent)) = reparent {
                    state.push_undo();
                    if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == child)
                    {
                        entity.parent_id = parent;
                    }
                }
                if ui.button("Delete selected").clicked() && state.selected.is_some() {
                    state.push_undo();
                    let id = state.selected.clone().unwrap();
                    state.project.entities.retain(|e| e.id != id);
                    state.selected = None;
                }
                ui.separator();
                ui.heading("Assets");
                if ui.button("Import asset").clicked() {
                    let picked = choose_asset_files();
                    if let Some(paths) = picked {
                        import_asset_files(&mut state, &paths);
                    }
                }
                for asset in &state.project.assets {
                    ui.label(format!("{:?} · {}", asset.kind, asset.name));
                }
            });
        });

    egui::Panel::right("inspector").resizable(true).default_size(290.0).show(&mut viewport_ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Inspector");
            if let Some(id) = state.selected.clone() {
                let mut remove_component = None;
                let mut add_script = false;
                let mut add_component = None;
                let mut duplicate_component = false;
                let project_language = state.project.script_language.clone();
                let wasm_assets = state.project.assets.iter()
                    .filter(|asset| asset.kind == AssetKind::Wasm)
                    .map(|asset| (asset.path.clone(), asset.name.clone()))
                    .collect::<Vec<_>>();
                if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == id) {
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        let old = entity.name.clone();
                        ui.text_edit_singleline(&mut entity.name);
                        if entity.name != old { /* live mutation; undo handled on focus loss by save state */ }
                    });
                    ui.separator();
                    ui.label("Transform");
                    egui::Grid::new("transform").num_columns(4).show(ui, |ui| {
                        ui.label("Position");
                        changed_drag(ui, "px", &mut entity.transform.pos[0]);
                        changed_drag(ui, "py", &mut entity.transform.pos[1]);
                        changed_drag(ui, "pz", &mut entity.transform.pos[2]);
                        ui.end_row();
                        ui.label("Rotation");
                        changed_drag(ui, "rx", &mut entity.transform.rot[0]);
                        changed_drag(ui, "ry", &mut entity.transform.rot[1]);
                        changed_drag(ui, "rz", &mut entity.transform.rot[2]);
                        ui.end_row();
                        ui.label("Scale");
                        changed_drag(ui, "sx", &mut entity.transform.scale[0]);
                        changed_drag(ui, "sy", &mut entity.transform.scale[1]);
                        changed_drag(ui, "sz", &mut entity.transform.scale[2]);
                        ui.end_row();
                    });
                    ui.separator();
                    for (index, component) in entity.components.iter_mut().enumerate() {
                        let title = match component {
                            ComponentData::Mesh { primitive, .. } => format!("Mesh — {primitive:?}"),
                            ComponentData::GltfModel { .. } => "glTF Model".into(),
                            ComponentData::Light => "Light".into(),
                            ComponentData::Camera => "Camera".into(),
                            ComponentData::Collider { .. } => "Collider".into(),
                            ComponentData::RigidBody { .. } => "RigidBody".into(),
                            ComponentData::AudioSource { .. } => "AudioSource".into(),
                            ComponentData::Script { .. } => "Script".into(),
                        };
                        egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                            if let ComponentData::Script { lang, source } = component {
                                ui.label(format!("Language: {lang}"));
                                if lang != &project_language {
                                    ui.colored_label(
                                        egui::Color32::from_rgb(240, 180, 80),
                                        format!("Project runtime is {project_language}"),
                                    );
                                }
                                if lang.ends_with("-wasm") {
                                    let selected_module = wasm_assets
                                        .iter()
                                        .find(|(path, _)| path == source)
                                        .map(|(_, name)| name.clone())
                                        .unwrap_or_else(|| "Select WASM module".into());
                                    egui::ComboBox::from_id_salt(("wasm-script-asset", index))
                                        .selected_text(selected_module)
                                        .show_ui(ui, |ui| {
                                            for (path, name) in &wasm_assets {
                                                ui.selectable_value(source, path.clone(), name);
                                            }
                                        });
                                    if wasm_assets.is_empty() {
                                        ui.label("Import a .wasm module into Assets first.");
                                    }
                                } else {
                                    ui.label("Source");
                                    ui.text_edit_multiline(source);
                                }
                            } else if let ComponentData::GltfModel { asset } = component {
                                ui.label("Asset path");
                                ui.text_edit_singleline(asset);
                            } else if let ComponentData::Mesh { texture, .. } = component {
                                if let Some(texture) = texture {
                                    ui.label(format!("Texture: {texture}"));
                                } else {
                                    ui.label("No texture assigned");
                                }
                            } else if let ComponentData::Collider { shape, is_trigger } = component {
                                egui::ComboBox::from_id_salt(("collider-shape", index))
                                    .selected_text(format!("{shape:?}"))
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(shape, ColliderShape::Box, "Box");
                                        ui.selectable_value(shape, ColliderShape::Sphere, "Sphere");
                                    });
                                ui.checkbox(is_trigger, "Trigger (events only)");
                            } else if let ComponentData::RigidBody { mass, use_gravity } = component {
                                ui.add(egui::DragValue::new(mass).range(0.01..=1000.0).prefix("Mass "));
                                ui.checkbox(use_gravity, "Use gravity");
                            } else if let ComponentData::AudioSource { asset, volume, looping } = component {
                                ui.label("Asset path");
                                ui.text_edit_singleline(asset);
                                ui.add(egui::Slider::new(volume, 0.0..=1.0).text("Volume"));
                                ui.checkbox(looping, "Loop");
                            }
                            if ui.small_button("Remove component").clicked() { remove_component = Some(index); }
                        });
                    }
                    ui.separator();
                    if ui.button("+ Script").clicked() {
                        add_script = true;
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("+ Collider").clicked() {
                            add_component = Some(ComponentData::Collider { shape: ColliderShape::Box, is_trigger: false });
                        }
                        if ui.button("+ Rigid Body").clicked() {
                            add_component = Some(ComponentData::RigidBody { mass: 1.0, use_gravity: true });
                        }
                        if ui.button("+ Audio").clicked() {
                            add_component = Some(ComponentData::AudioSource { asset: String::new(), volume: 1.0, looping: false });
                        }
                    });
                }
                if remove_component.is_some() || add_script || add_component.is_some() {
                    state.push_undo();
                }
                if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == id) {
                    if let Some(index) = remove_component {
                        entity.components.remove(index);
                    }
                    if add_script {
                        let source = if project_language.ends_with("-wasm") {
                            String::new()
                        } else if project_language == "javascript" {
                            format!(
                                "function update(dt) {{\n  const [x, y, z] = ozvyx.scene.get_position(\"{}\");\n  ozvyx.scene.move(\"{}\", x + dt, y, z);\n}}\n",
                                entity.id, entity.id
                            )
                        } else if project_language == "python" {
                            format!(
                                "def update(dt):\n    x, y, z = ozvyx.scene.get_position('{}')\n    ozvyx.scene.move('{}', x + dt, y, z)\n",
                                entity.id, entity.id
                            )
                        } else {
                            format!(
                                "function update(dt)\n  local x, y, z = ozvyx.scene.get_position(\"{}\")\n  ozvyx.scene.move(\"{}\", x + dt, y, z)\nend\n",
                                entity.id, entity.id
                            )
                        };
                        entity.components.push(ComponentData::Script {
                            lang: project_language.clone(),
                            source,
                        });
                    }
                    if let Some(component) = add_component {
                        if !entity.components.iter().any(|existing| std::mem::discriminant(existing) == std::mem::discriminant(&component)) {
                            entity.components.push(component);
                        } else {
                            duplicate_component = true;
                        }
                    }
                }
                if duplicate_component {
                    state.log(ConsoleKind::Warning, "Entity already has this component");
                }
            } else {
                ui.label("Select an entity");
            }
        });
    });

    egui::Panel::bottom("bottom")
        .resizable(true)
        .default_size(190.0)
        .show(&mut viewport_ui, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(state.active_code_tab == CodeTab::Code, "Code")
                    .clicked()
                {
                    state.active_code_tab = CodeTab::Code;
                }
                if ui
                    .selectable_label(state.active_code_tab == CodeTab::Console, "Console")
                    .clicked()
                {
                    state.active_code_tab = CodeTab::Console;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Clear").clicked() {
                        state.console.clear();
                    }
                });
            });
            egui::ScrollArea::vertical().show(ui, |ui| match state.active_code_tab {
                CodeTab::Code => {
                    if let Some(id) = state.selected.clone() {
                        if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == id)
                        {
                            if let Some(ComponentData::Script { lang, source }) = entity
                                .components
                                .iter_mut()
                                .find(|c| matches!(c, ComponentData::Script { .. }))
                            {
                                if lang.ends_with("-wasm") {
                                    ui.label(format!("WASM module: {source}"));
                                } else {
                                    ui.add(
                                        egui::TextEdit::multiline(source)
                                            .code_editor()
                                            .desired_width(f32::INFINITY),
                                    );
                                }
                            } else {
                                ui.label("Add a Script component in the Inspector");
                            }
                        }
                    } else {
                        ui.label("Select an entity with a Script component");
                    }
                }
                CodeTab::Console => {
                    for entry in &state.console {
                        let color = match entry.kind {
                            ConsoleKind::Info => egui::Color32::LIGHT_GRAY,
                            ConsoleKind::Warning => egui::Color32::from_rgb(240, 180, 80),
                            ConsoleKind::Error => egui::Color32::from_rgb(255, 100, 100),
                        };
                        ui.label(egui::RichText::new(&entry.message).color(color).monospace());
                    }
                }
            });
        });

    egui::Window::new("Viewport")
        .default_size([640.0, 480.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Viewport");
                ui.separator();
                if ui
                    .selectable_label(state.gizmo_mode == GizmoMode::Translate, "W Translate")
                    .clicked()
                {
                    state.gizmo_mode = GizmoMode::Translate;
                }
                if ui
                    .selectable_label(state.gizmo_mode == GizmoMode::Rotate, "E Rotate")
                    .clicked()
                {
                    state.gizmo_mode = GizmoMode::Rotate;
                }
                if ui
                    .selectable_label(state.gizmo_mode == GizmoMode::Scale, "R Scale")
                    .clicked()
                {
                    state.gizmo_mode = GizmoMode::Scale;
                }
                ui.separator();
                if ui.button("Reset camera").clicked() {
                    *rig = CameraRig::default();
                }
            });
            let (rect, response) =
                ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
            if response.hovered() {
                ui.painter().rect_filled(
                    rect,
                    0.0,
                    egui::Color32::from_rgba_premultiplied(12, 16, 24, 0),
                );
            }
            let axes = egui::Pos2::new(rect.right() - 44.0, rect.top() + 44.0);
            ui.painter().line_segment(
                [axes, axes - egui::vec2(20.0, 8.0)],
                (2.0, egui::Color32::RED),
            );
            ui.painter().line_segment(
                [axes, axes - egui::vec2(0.0, 24.0)],
                (2.0, egui::Color32::GREEN),
            );
            ui.painter().line_segment(
                [axes, axes + egui::vec2(18.0, 8.0)],
                (2.0, egui::Color32::LIGHT_BLUE),
            );
        });

    let mut show_export_panel = state.show_export_panel;
    egui::Window::new("Export Android APK")
        .open(&mut show_export_panel)
        .default_size([560.0, 420.0])
        .show(ctx, |ui| {
            ui.label(
                "The exported APK bundles this project and launches it in the same Bevy runtime.",
            );
            ui.horizontal(|ui| {
                ui.label("App name");
                ui.text_edit_singleline(&mut state.project.name);
            });
            ui.horizontal(|ui| {
                ui.label("Package ID");
                ui.text_edit_singleline(&mut state.project.package_id);
            });
            ui.horizontal(|ui| {
                ui.label("Version");
                ui.text_edit_singleline(&mut state.export_version);
            });
            ui.horizontal(|ui| {
                ui.label("Icon (PNG)");
                ui.text_edit_singleline(&mut state.export_icon);
                if ui.button("Browse").clicked() {
                    if let Some(path) = choose_icon_file() {
                        state.export_icon = path.display().to_string();
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Output APK");
                ui.text_edit_singleline(&mut state.export_output);
            });
            if ui
                .add_enabled(
                    !state.build_active && !state.playing,
                    egui::Button::new("Build Debug APK"),
                )
                .clicked()
            {
                start_android_build(&mut state);
            }
            ui.label(format!("Status: {}", state.build_status));
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &state.build_logs {
                        ui.label(egui::RichText::new(line).monospace());
                    }
                });
        });
    state.show_export_panel = show_export_panel;

    Ok(())
}

fn changed_drag(ui: &mut egui::Ui, _id: &str, value: &mut f32) {
    ui.add(egui::DragValue::new(value).speed(0.05));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage4_templates_create_complete_projects() {
        for template in [
            ProjectTemplate::Obby,
            ProjectTemplate::Arena,
            ProjectTemplate::Platformer,
            ProjectTemplate::Tutorial,
        ] {
            let project = template_project(template);
            assert!(!project.name.is_empty());
            assert!(!project.package_id.is_empty());
            assert!(!project.entities.is_empty());
            assert_eq!(project.script_language, "lua");
        }
    }

    #[test]
    fn tutorial_template_contains_working_lua_movement_script() {
        let project = template_project(ProjectTemplate::Tutorial);
        let script = project.entities.iter().find_map(|entity| {
            entity
                .components
                .iter()
                .find_map(|component| match component {
                    ComponentData::Script { source, .. } => Some(source.as_str()),
                    _ => None,
                })
        });
        let script = script.expect("tutorial should include a Lua Script component");
        assert!(script.contains("ozvyx.input.key_down"));
        assert!(script.contains("ozvyx.scene.move"));
    }

    #[test]
    fn project_round_trips_through_json() {
        let project = Project::default();
        let json = serde_json::to_string(&project).unwrap();
        let restored: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.name, project.name);
        assert_eq!(restored.entities.len(), project.entities.len());
    }

    #[test]
    fn project_round_trips_through_ozvyx() {
        let project = Project::default();
        let path = std::env::temp_dir().join(format!("ozvyx-test-{}.ozvyx", std::process::id()));
        write_project(&path, &project).unwrap();
        let restored = read_project(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(restored.entities.len(), project.entities.len());
        assert_eq!(restored.script_language, "lua");
    }

    #[test]
    fn embedded_project_bundle_loads_from_memory() {
        let project = Project::default();
        let path =
            std::env::temp_dir().join(format!("ozvyx-memory-test-{}.ozvyx", std::process::id()));
        write_project(&path, &project).unwrap();
        let bytes = fs::read(&path).unwrap();
        let restored = read_project_bytes(&bytes, Path::new("assets")).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(restored.name, project.name);
        assert_eq!(restored.entities.len(), project.entities.len());
    }

    #[test]
    fn ozvyx_archives_bundle_and_restore_imported_assets() {
        let relative = format!("ozvyx/test-{}.wav", std::process::id());
        let source = Path::new("assets").join(&relative);
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, b"ozvyx-audio-fixture").unwrap();
        let mut project = Project::default();
        project.assets.push(AssetData {
            path: relative.clone(),
            name: "test.wav".into(),
            kind: AssetKind::Audio,
        });
        let archive =
            std::env::temp_dir().join(format!("ozvyx-assets-{}.ozvyx", std::process::id()));
        write_project(&archive, &project).unwrap();
        fs::remove_file(&source).unwrap();
        let restored = read_project(&archive).unwrap();
        assert_eq!(restored.assets.len(), 1);
        assert_eq!(fs::read(&source).unwrap(), b"ozvyx-audio-fixture");
        fs::remove_file(source).unwrap();
        fs::remove_file(archive).unwrap();
    }

    #[test]
    fn project_asset_paths_cannot_escape_assets_directory() {
        assert!(validate_asset_path("../outside.wav").is_err());
        assert!(validate_asset_path("ozvyx/safe.wav").is_ok());
    }

    #[test]
    fn sphere_colliders_use_distance_not_box_overlap() {
        assert!(
            collider_contact(
                Vec3::ZERO,
                Vec3::splat(0.5),
                ColliderShape::Sphere,
                Vec3::new(0.9, 0.9, 0.0),
                Vec3::splat(0.5),
                ColliderShape::Sphere,
            )
            .is_none()
        );
    }

    #[test]
    fn script_error_has_file_and_line_context() {
        let formatted = format_script_error("[string \"scripts/entity.lua\"]:12: syntax error");
        assert!(formatted.contains("12"));
        assert!(formatted.contains("scripts/entity.lua"));
    }

    #[test]
    fn playtest_rejects_unregistered_project_script_language() {
        let mut state = SceneState::default();
        state.project.script_language = "go".into();

        state.start_play();

        assert!(!state.playing);
        assert!(state.play_snapshot.is_none());
        assert!(matches!(
            state.console.last().map(|entry| entry.kind),
            Some(ConsoleKind::Error)
        ));
    }

    #[test]
    fn javascript_adapter_runs_updates_with_the_shared_scene_api() {
        let scripts = vec![(
            "cube".into(),
            "let ticks = 0;\nfunction update(dt) { ticks += 1; ozvyx.scene.move('cube', ticks, dt, 0); ozvyx.audio.play('sound\\\".wav', 0.5); }".into(),
        )];
        let (mut adapter, errors) = JavaScriptAdapter::new(&scripts).unwrap();
        assert!(errors.is_empty());
        let frame = serde_json::json!({"delta": 0.25});

        let first = adapter.execute(&frame).unwrap();
        let second = adapter.execute(&frame).unwrap();

        assert_eq!(first.moves, vec![("cube".into(), [1.0, 0.25, 0.0])]);
        assert_eq!(second.moves, vec![("cube".into(), [2.0, 0.25, 0.0])]);
        assert_eq!(first.audio, vec![("sound\".wav".into(), 0.5)]);
    }

    #[test]
    fn wasm_adapter_executes_a_guest_module_and_applies_shared_commands() {
        let relative = format!("ozvyx-wasm-test-{}/guest.wasm", std::process::id());
        let module_path = Path::new("assets").join(&relative);
        fs::create_dir_all(module_path.parent().unwrap()).unwrap();

        let output = r#"{"moves":[["cube",[1.0,2.0,3.0]]],"velocities":[],"audio":[]}"#;
        let encoded_output = output
            .bytes()
            .map(|byte| format!("\\{byte:02x}"))
            .collect::<String>();
        let packed_output = (16_u64 << 32) | output.len() as u64;
        let wat = format!(
            "(module \
               (memory (export \"memory\") 1) \
               (data (i32.const 16) \"{encoded_output}\") \
               (func (export \"alloc\") (param i32) (result i32) (i32.const 0)) \
               (func (export \"update\") (param i32 i32) (result i64) (i64.const {packed_output})))"
        );
        fs::write(&module_path, wat::parse_str(wat).unwrap()).unwrap();

        let scripts = vec![("cube".into(), relative)];
        let mut adapter = WasmAdapter::new(&scripts).unwrap();
        let commands = adapter
            .execute(&serde_json::json!({"delta": 0.25}))
            .unwrap();

        assert_eq!(commands.moves, vec![("cube".into(), [1.0, 2.0, 3.0])]);
        fs::remove_file(module_path).unwrap();
        fs::remove_dir_all(
            Path::new("assets").join(format!("ozvyx-wasm-test-{}", std::process::id())),
        )
        .unwrap();
    }

    #[test]
    fn python_adapter_runs_persistent_updates_with_the_shared_scene_api() {
        let scripts = vec![(
            "cube".into(),
            "ticks = 0\ndef update(dt):\n    global ticks\n    ticks += 1\n    ozvyx.scene.move('cube', ticks, dt, 0)\n    ozvyx.audio.play('sound\\\".wav', 0.5)\n".into(),
        )];
        let (mut adapter, errors) = PythonAdapter::new(scripts).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        let frame = serde_json::json!({"delta": 0.25});

        let first = adapter.execute(&frame).unwrap();
        let second = adapter.execute(&frame).unwrap();

        assert_eq!(first.moves, vec![("cube".into(), [1.0, 0.25, 0.0])]);
        assert_eq!(second.moves, vec![("cube".into(), [2.0, 0.25, 0.0])]);
    }

    #[test]
    fn rigid_body_falls_and_resolves_against_plane() {
        let mut state = SceneState::default();
        let mut ground = EntityData::primitive("Ground", PrimitiveKind::Plane);
        ground.transform.scale = [8.0, 1.0, 8.0];
        let mut body = EntityData::primitive("Body", PrimitiveKind::Box);
        body.transform.pos = [0.0, 2.0, 0.0];
        body.components.push(ComponentData::Collider {
            shape: ColliderShape::Box,
            is_trigger: false,
        });
        body.components.push(ComponentData::RigidBody {
            mass: 1.0,
            use_gravity: true,
        });
        state.project.entities = vec![ground, body];

        for _ in 0..180 {
            physics_step(&mut state, 1.0 / 60.0);
        }

        let body = state
            .project
            .entities
            .iter()
            .find(|entity| entity.name == "Body")
            .unwrap();
        assert!((body.transform.pos[1] - 0.525).abs() < 0.02);
        assert!(state.physics.velocities[&body.id].y.abs() < f32::EPSILON);
    }

    #[test]
    fn collision_events_are_reported_only_when_contact_begins() {
        let mut state = SceneState::default();
        let ground = EntityData::primitive("Ground", PrimitiveKind::Plane);
        let mut body = EntityData::primitive("Body", PrimitiveKind::Box);
        body.transform.pos = [0.0, 0.51, 0.0];
        body.components.push(ComponentData::Collider {
            shape: ColliderShape::Box,
            is_trigger: false,
        });
        body.components.push(ComponentData::RigidBody {
            mass: 1.0,
            use_gravity: false,
        });
        state.project.entities = vec![ground, body];

        assert_eq!(physics_step(&mut state, 1.0 / 60.0).len(), 1);
        assert!(physics_step(&mut state, 1.0 / 60.0).is_empty());
    }

    #[test]
    fn old_component_records_load_with_physics_defaults() {
        let rigid_body: ComponentData = serde_json::from_str(r#"{"type":"RigidBody"}"#).unwrap();
        assert!(matches!(
            rigid_body,
            ComponentData::RigidBody {
                mass: 1.0,
                use_gravity: true
            }
        ));
        let collider: ComponentData = serde_json::from_str(r#"{"type":"Collider"}"#).unwrap();
        assert!(matches!(
            collider,
            ComponentData::Collider {
                shape: ColliderShape::Box,
                is_trigger: false
            }
        ));
    }

    #[test]
    fn input_api_normalizes_common_key_names() {
        let input = RuntimeInput {
            keys: HashSet::from(["keyw".to_string(), "space".to_string()]),
            just_pressed_keys: HashSet::from(["keyw".to_string()]),
            mouse_buttons: HashSet::from(["left".to_string()]),
            touches: Vec::new(),
        };
        assert!(input.key_down("W"));
        assert!(input.key_pressed("w"));
        assert!(input.key_down("spacebar"));
        assert!(input.mouse_down("Left"));
    }

    #[test]
    fn lua_input_api_drives_scene_commands() {
        let mut state = SceneState::default();
        let mut body = EntityData::primitive("Body", PrimitiveKind::Box);
        body.id = "body".into();
        body.components.push(ComponentData::Script {
            lang: "lua".into(),
            source: "function update(dt)\n if ozvyx.input.key_down('w') then ozvyx.scene.move('body', dt, 0, 0) end\nend".into(),
        });
        state.project.entities = vec![body];
        state.playing = true;
        state.lua = Some(Lua::new());
        let input = RuntimeInput {
            keys: HashSet::from(["keyw".to_string()]),
            just_pressed_keys: HashSet::new(),
            mouse_buttons: HashSet::new(),
            touches: Vec::new(),
        };

        execute_lua_update(&mut state, 0.25, &input, &[], &HashSet::new());

        assert_eq!(state.project.entities[0].transform.pos[0], 0.25);
    }
}
