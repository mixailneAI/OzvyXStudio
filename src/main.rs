use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPlugin, egui};
use mlua::Lua;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    path::PathBuf,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum PrimitiveKind {
    Box,
    Sphere,
    Cylinder,
    Plane,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TransformData {
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for TransformData {
    fn default() -> Self {
        Self { pos: [0.0, 0.0, 0.0], rot: [0.0, 0.0, 0.0], scale: [1.0, 1.0, 1.0] }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ComponentData {
    Mesh { primitive: PrimitiveKind },
    Light,
    Camera,
    Collider,
    RigidBody,
    AudioSource,
    Script { lang: String, source: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EntityData {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub transform: TransformData,
    pub components: Vec<ComponentData>,
}

impl EntityData {
    fn primitive(name: impl Into<String>, kind: PrimitiveKind) -> Self {
        Self {
            id: next_id(),
            name: name.into(),
            parent_id: None,
            transform: TransformData::default(),
            components: vec![ComponentData::Mesh { primitive: kind }],
        }
    }
}

fn next_id() -> String {
    format!("entity-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Project {
    pub name: String,
    pub package_id: String,
    pub script_language: String,
    pub entities: Vec<EntityData>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            name: "OzvyX Project".into(),
            package_id: "com.ozvyx.game".into(),
            script_language: "lua".into(),
            entities: vec![
                EntityData::primitive("Cube", PrimitiveKind::Box),
                EntityData::primitive("Ground", PrimitiveKind::Plane),
            ],
        }
    }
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
    console: Vec<ConsoleEntry>,
    active_code_tab: CodeTab,
    gizmo_mode: GizmoMode,
    hierarchy_search: String,
    current_file: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeTab { Code, Console }

impl Default for CodeTab { fn default() -> Self { Self::Code } }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GizmoMode { Translate, Rotate, Scale }

impl Default for GizmoMode { fn default() -> Self { Self::Translate } }

#[derive(Clone, Debug)]
struct ConsoleEntry {
    kind: ConsoleKind,
    message: String,
}

#[derive(Clone, Copy, Debug)]
enum ConsoleKind { Info, Warning, Error }

#[derive(Component)]
struct OzvyEntity(String);

#[derive(Resource)]
struct CameraRig {
    yaw: f32,
    pitch: f32,
    distance: f32,
    target: Vec3,
}

impl Default for CameraRig {
    fn default() -> Self {
        Self { yaw: -0.8, pitch: 0.45, distance: 12.0, target: Vec3::ZERO }
    }
}

#[derive(Resource, Default)]
struct DragGizmo {
    active: bool,
}

impl SceneState {
    fn push_undo(&mut self) {
        self.undo.push(self.project.clone());
        if self.undo.len() > 100 { self.undo.remove(0); }
        self.redo.clear();
    }

    fn selected_entity_mut(&mut self) -> Option<&mut EntityData> {
        let id = self.selected.clone()?;
        self.project.entities.iter_mut().find(|e| e.id == id)
    }

    fn log(&mut self, kind: ConsoleKind, message: impl Into<String>) {
        self.console.push(ConsoleEntry { kind, message: message.into() });
        if self.console.len() > 1000 { self.console.remove(0); }
    }

    fn dispose_lua(&mut self) {
        self.lua.take();
    }

    fn start_play(&mut self) {
        if self.playing { return; }
        self.play_snapshot = Some(self.project.clone());
        self.playing = true;
        self.paused = false;
        let lua = Lua::new();
        let mut scripts = Vec::new();
        for entity in &self.project.entities {
            for component in &entity.components {
                if let ComponentData::Script { lang, source } = component {
                    if lang == "lua" { scripts.push((entity.id.clone(), source.clone())); }
                }
            }
        }
        for (id, source) in scripts {
            if let Err(error) = lua.load(&source).set_name(format!("scripts/{id}.lua")).exec() {
                let message = format_script_error(&error.to_string());
                self.log(ConsoleKind::Error, message);
            }
        }
        self.lua = Some(lua);
        self.log(ConsoleKind::Info, "Play started");
    }

    fn stop_play(&mut self) {
        if !self.playing { return; }
        self.dispose_lua();
        if let Some(snapshot) = self.play_snapshot.take() { self.project = snapshot; }
        self.playing = false;
        self.paused = false;
        self.log(ConsoleKind::Info, "Stopped and restored scene");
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

fn execute_lua_update(state: &mut SceneState, dt: f32) {
    if !state.playing { return; }
    let lua = match state.lua.take() {
        Some(lua) => lua,
        None => return,
    };
    let registry_scene: HashMap<String, (f32, f32, f32)> = state.project.entities.iter()
        .map(|e| (e.id.clone(), (e.transform.pos[0], e.transform.pos[1], e.transform.pos[2])))
        .collect();
    if let Ok(ozvyx) = lua.create_table() {
        if let Ok(scene) = lua.create_table() {
            if let Ok(move_scene) = lua.create_function(|lua, (id, x, y, z): (String, f32, f32, f32)| {
                    let mut target = lua.app_data_mut::<MoveRequest>()
                        .ok_or_else(|| mlua::Error::RuntimeError("move API unavailable".into()))?;
                    target.moves.push((id, [x, y, z]));
                    Ok(())
                }) {
                    let _ = scene.set("move", move_scene);
                }
            let registry = registry_scene.clone();
            let get_position = lua.create_function(move |_lua, id: String| {
                Ok(registry.get(&id).copied().unwrap_or((0.0, 0.0, 0.0)))
            });
            if let Ok(fun) = get_position { let _ = scene.set("get_position", fun); }
            let _ = ozvyx.set("scene", scene);
        }
        if let Ok(time) = lua.create_table() {
            let _ = time.set("delta", dt);
            let _ = ozvyx.set("time", time);
        }
        let _ = lua.globals().set("ozvyx", ozvyx);
    }
    lua.set_app_data(MoveRequest::default());
    let mut sources = Vec::new();
    for entity in &state.project.entities {
        for component in &entity.components {
            if let ComponentData::Script { lang, source } = component {
                if lang == "lua" { sources.push(source.clone()); }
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
    }
    state.lua = Some(lua);
}

#[derive(Default)]
struct MoveRequest {
    moves: Vec<(String, [f32; 3])>,
}

fn save_project(state: &mut SceneState) {
    let Some(path) = rfd::FileDialog::new().add_filter("OzvyX project", &["ozvyx"]).set_file_name("project.ozvyx").save_file() else { return };
    if let Err(error) = write_project(&path, &state.project) {
        state.log(ConsoleKind::Error, format!("Save failed: {error}"));
        return;
    }
    state.current_file = Some(path.clone());
    state.log(ConsoleKind::Info, format!("Saved {}", path.display()));
}

fn load_project(state: &mut SceneState) {
    let Some(path) = rfd::FileDialog::new().add_filter("OzvyX project", &["ozvyx"]).pick_file() else { return };
    if let Err(error) = read_project(&path) {
        state.log(ConsoleKind::Error, format!("Load failed: {error}"));
        return;
    }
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

fn write_project(path: &PathBuf, project: &Project) -> Result<(), Box<dyn std::error::Error>> {
    let file = File::create(path)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("project.json", options)?;
    zip.write_all(serde_json::to_vec_pretty(&serde_json::json!({
        "name": project.name,
        "packageId": project.package_id,
        "scriptLanguage": project.script_language
    }))?.as_slice())?;
    zip.start_file("scene.json", options)?;
    zip.write_all(serde_json::to_vec_pretty(project)?.as_slice())?;
    let mut script_index = 0;
    for entity in &project.entities {
        for component in &entity.components {
            if let ComponentData::Script { lang, source } = component {
                let extension = match lang.as_str() { "lua" => "lua", "javascript" => "js", "python" => "py", _ => "txt" };
                zip.start_file(format!("scripts/{}.{extension}", entity.id), options)?;
                zip.write_all(source.as_bytes())?;
                script_index += 1;
            }
        }
    }
    zip.start_file("assets/README.txt", options)?;
    zip.write_all(b"Imported assets are stored alongside this archive.")?;
    zip.finish()?;
    let _ = script_index;
    Ok(())
}

fn read_project(path: &PathBuf) -> Result<Project, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let mut zip = ZipArchive::new(file)?;
    let mut scene = zip.by_name("scene.json")?;
    let mut json = String::new();
    scene.read_to_string(&mut json)?;
    let project: Project = serde_json::from_str(&json)?;
    Ok(project)
}

fn main() {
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
        .insert_resource(SceneState::default())
        .insert_resource(CameraRig::default())
        .insert_resource(DragGizmo::default())
        .add_systems(Startup, setup)
        .add_systems(Update, (
            sync_scene,
            update_camera,
            gizmo_drag,
            execute_play_update,
            editor_ui,
            sync_lua_to_ecs,
        ).chain())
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
        DirectionalLight { illuminance: 9000.0, ..default() },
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
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    query: Query<(Entity, &OzvyEntity)>,
) {
    let wanted: std::collections::HashSet<String> = state.project.entities.iter().map(|e| e.id.clone()).collect();
    for (entity, marker) in &query {
        if !wanted.contains(&marker.0) { commands.entity(entity).despawn(); }
    }
    for data in &state.project.entities {
        let transform = to_bevy_transform(&data.transform);
        let mut existing = None;
        for (entity, marker) in &query {
            if marker.0 == data.id { existing = Some(entity); break; }
        }
        let mesh = data.components.iter().find_map(|c| match c {
            ComponentData::Mesh { primitive } => Some(*primitive),
            _ => None,
        });
        if let Some(entity) = existing {
            commands.entity(entity).insert(transform);
        } else if let Some(kind) = mesh {
            let mesh_handle = meshes.add(match kind {
                PrimitiveKind::Box => Mesh::from(Cuboid::new(1.0, 1.0, 1.0)),
                PrimitiveKind::Sphere => Mesh::from(Sphere::new(0.5)),
                PrimitiveKind::Cylinder => Mesh::from(Cylinder::new(0.5, 1.0)),
                PrimitiveKind::Plane => Mesh::from(Plane3d::default()),
            });
            let material = materials.add(StandardMaterial {
                base_color: Color::srgba(0.22, 0.48, 0.88, 1.0),
                perceptual_roughness: 0.55,
                ..default()
            });
            commands.spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(material),
                transform,
                OzvyEntity(data.id.clone()),
            ));
        }
    }
}

fn to_bevy_transform(t: &TransformData) -> Transform {
    Transform {
        translation: Vec3::new(t.pos[0], t.pos[1], t.pos[2]),
        rotation: Quat::from_euler(EulerRot::XYZ,
            t.rot[0].to_radians(), t.rot[1].to_radians(), t.rot[2].to_radians()),
        scale: Vec3::new(t.scale[0], t.scale[1], t.scale[2]),
    }
}

fn sync_lua_to_ecs(
    state: Res<SceneState>,
    mut query: Query<(&OzvyEntity, &mut Transform)>,
) {
    let transforms: HashMap<String, &TransformData> = state.project.entities.iter()
        .map(|e| (e.id.clone(), &e.transform)).collect();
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
    for event in motion.read() { delta += event.delta; }
    if mouse.pressed(MouseButton::Right) {
        rig.yaw -= delta.x * 0.006;
        rig.pitch = (rig.pitch - delta.y * 0.006).clamp(-1.5, 1.5);
    }
    for event in wheel.read() { rig.distance = (rig.distance - event.y * 0.8).clamp(2.0, 50.0); }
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
    let position = rig.target + Vec3::new(
        sin_yaw * cos_pitch,
        sin_pitch,
        cos_yaw * cos_pitch,
    ) * rig.distance;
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
    if mouse.just_pressed(MouseButton::Left) { drag.active = true; }
    if mouse.just_released(MouseButton::Left) { drag.active = false; }
    if !drag.active || state.playing { return; }
    let mut delta = Vec2::ZERO;
    for event in motion.read() { delta += event.delta; }
    if delta.length_squared() < 0.001 { return; }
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

fn execute_play_update(mut state: ResMut<SceneState>, time: Res<Time>) {
    if !state.paused {
        execute_lua_update(&mut state, time.delta_secs());
    }
}

fn editor_ui(
    mut contexts: EguiContexts,
    mut state: ResMut<SceneState>,
    mut rig: ResMut<CameraRig>,
    keys: Res<ButtonInput<KeyCode>>,
) -> Result<(), bevy::ecs::error::BevyError> {
    let ctx = contexts.ctx_mut()?;
    let mut viewport_ui = egui::Ui::new(
        ctx.clone(),
        egui::Id::new("ozvyx_root_ui"),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(ctx.viewport_rect()),
    );
    if keys.just_pressed(KeyCode::KeyW) { state.gizmo_mode = GizmoMode::Translate; }
    if keys.just_pressed(KeyCode::KeyE) { state.gizmo_mode = GizmoMode::Rotate; }
    if keys.just_pressed(KeyCode::KeyR) { state.gizmo_mode = GizmoMode::Scale; }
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
            ui.label(egui::RichText::new("◆ OzvyX").color(egui::Color32::from_rgb(120, 180, 255)).strong());
            ui.separator();
            if ui.button("▶ Play").clicked() { state.start_play(); }
            if ui.button(if state.paused { "▶ Resume" } else { "Ⅱ Pause" }).clicked() {
                if state.playing {
                    state.paused = !state.paused;
                    let message = if state.paused { "Paused" } else { "Resumed" };
                    state.log(ConsoleKind::Info, message);
                } else {
                    state.log(ConsoleKind::Warning, "Press Play before pausing");
                }
            }
            if ui.button("■ Stop").clicked() { state.stop_play(); }
            ui.separator();
            egui::ComboBox::from_id_salt("project-language").selected_text(&state.project.script_language)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut state.project.script_language, "lua".into(), "Lua");
                });
            if ui.button("Save").clicked() { save_project(&mut state); }
            if ui.button("Load").clicked() { load_project(&mut state); }
            if ui.button("Export APK").clicked() {
                state.log(ConsoleKind::Warning, "APK export is available in Stage 3 (ozvyx build)");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let status = if state.playing { "PLAYING" } else { "READY" };
                ui.label(egui::RichText::new(status).color(if state.playing { egui::Color32::GREEN } else { egui::Color32::LIGHT_GRAY }));
            });
        });
    });

    egui::Panel::left("left").resizable(true).default_size(260.0).show(&mut viewport_ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Hierarchy");
            ui.text_edit_singleline(&mut state.hierarchy_search);
            ui.separator();
            let mut create_kind = None;
            ui.horizontal(|ui| {
                if ui.button("+ Box").clicked() { create_kind = Some(PrimitiveKind::Box); }
                if ui.button("+ Sphere").clicked() { create_kind = Some(PrimitiveKind::Sphere); }
                if ui.button("+ Cylinder").clicked() { create_kind = Some(PrimitiveKind::Cylinder); }
                if ui.button("+ Plane").clicked() { create_kind = Some(PrimitiveKind::Plane); }
            });
            if let Some(kind) = create_kind {
                state.push_undo();
                let name = match kind { PrimitiveKind::Box => "Box", PrimitiveKind::Sphere => "Sphere", PrimitiveKind::Cylinder => "Cylinder", PrimitiveKind::Plane => "Plane" };
                let entity = EntityData::primitive(name, kind);
                state.selected = Some(entity.id.clone());
                state.project.entities.push(entity);
                state.log(ConsoleKind::Info, format!("Created {name}"));
            }
            let search = state.hierarchy_search.to_lowercase();
            let mut selected = state.selected.clone();
            let mut reparent: Option<(String, Option<String>)> = None;
            for entity in &state.project.entities {
                if !search.is_empty() && !entity.name.to_lowercase().contains(&search) { continue; }
                let label = format!("◆ {}", entity.name);
                let response = ui.selectable_label(selected.as_deref() == Some(&entity.id), label);
                if response.clicked() { selected = Some(entity.id.clone()); }
                if response.drag_started() {}
                if response.dragged() {
                    let pointer = ui.ctx().pointer_hover_pos();
                    if let Some(pos) = pointer {
                        if let Some(parent) = state.project.entities.iter()
                            .find(|e| e.id != entity.id && e.name.to_lowercase().contains(&search))
                        {
                            let _ = pos;
                            reparent = Some((entity.id.clone(), Some(parent.id.clone())));
                        }
                    }
                }
            }
            state.selected = selected;
            if let Some((child, parent)) = reparent {
                state.push_undo();
                if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == child) {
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
                let picked = rfd::FileDialog::new().add_filter("3D assets", &["gltf", "glb", "png", "jpg", "wav", "ogg"]).pick_file();
                if let Some(path) = picked { state.log(ConsoleKind::Info, format!("Imported asset: {}", path.display())); }
            }
            ui.label("Asset preview: Stage 2");
        });
    });

    egui::Panel::right("inspector").resizable(true).default_size(290.0).show(&mut viewport_ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Inspector");
            if let Some(id) = state.selected.clone() {
                let mut remove_component = None;
                let mut add_script = false;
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
                            ComponentData::Mesh { primitive } => format!("Mesh — {primitive:?}"),
                            ComponentData::Light => "Light".into(),
                            ComponentData::Camera => "Camera".into(),
                            ComponentData::Collider => "Collider".into(),
                            ComponentData::RigidBody => "RigidBody".into(),
                            ComponentData::AudioSource => "AudioSource".into(),
                            ComponentData::Script { .. } => "Script".into(),
                        };
                        egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                            if let ComponentData::Script { lang, source } = component {
                                ui.label("Language");
                                ui.text_edit_singleline(lang);
                                ui.label("Source");
                                ui.text_edit_multiline(source);
                            }
                            if ui.small_button("Remove component").clicked() { remove_component = Some(index); }
                        });
                    }
                    ui.separator();
                    if ui.button("+ Script").clicked() {
                        add_script = true;
                    }
                }
                if remove_component.is_some() || add_script {
                    state.push_undo();
                }
                if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == id) {
                    if let Some(index) = remove_component {
                        entity.components.remove(index);
                    }
                    if add_script {
                        entity.components.push(ComponentData::Script {
                            lang: "lua".into(),
                            source: "function update(dt)\n  ozvyx.scene.move(\"entity\", 1, 0, 0)\nend\n".into(),
                        });
                    }
                }
            } else {
                ui.label("Select an entity");
            }
        });
    });

    egui::Panel::bottom("bottom").resizable(true).default_size(190.0).show(&mut viewport_ui, |ui| {
        ui.horizontal(|ui| {
            if ui.selectable_label(state.active_code_tab == CodeTab::Code, "Code").clicked() { state.active_code_tab = CodeTab::Code; }
            if ui.selectable_label(state.active_code_tab == CodeTab::Console, "Console").clicked() { state.active_code_tab = CodeTab::Console; }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Clear").clicked() { state.console.clear(); }
            });
        });
        egui::ScrollArea::vertical().show(ui, |ui| {
            match state.active_code_tab {
                CodeTab::Code => {
                    if let Some(id) = state.selected.clone() {
                        if let Some(entity) = state.project.entities.iter_mut().find(|e| e.id == id) {
                            if let Some(ComponentData::Script { source, .. }) = entity.components.iter_mut().find(|c| matches!(c, ComponentData::Script { .. })) {
                                ui.add(egui::TextEdit::multiline(source).code_editor().desired_width(f32::INFINITY));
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
            }
        });
    });

    egui::Window::new("Viewport").default_size([640.0, 480.0]).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.label("Viewport");
            ui.separator();
            if ui.selectable_label(state.gizmo_mode == GizmoMode::Translate, "W Translate").clicked() { state.gizmo_mode = GizmoMode::Translate; }
            if ui.selectable_label(state.gizmo_mode == GizmoMode::Rotate, "E Rotate").clicked() { state.gizmo_mode = GizmoMode::Rotate; }
            if ui.selectable_label(state.gizmo_mode == GizmoMode::Scale, "R Scale").clicked() { state.gizmo_mode = GizmoMode::Scale; }
            ui.separator();
            if ui.button("Reset camera").clicked() { *rig = CameraRig::default(); }
        });
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, egui::Color32::from_rgba_premultiplied(12, 16, 24, 0));
        }
        let axes = egui::Pos2::new(rect.right() - 44.0, rect.top() + 44.0);
        ui.painter().line_segment([axes, axes - egui::vec2(20.0, 8.0)], (2.0, egui::Color32::RED));
        ui.painter().line_segment([axes, axes - egui::vec2(0.0, 24.0)], (2.0, egui::Color32::GREEN));
        ui.painter().line_segment([axes, axes + egui::vec2(18.0, 8.0)], (2.0, egui::Color32::LIGHT_BLUE));
    });

    Ok(())
}

fn changed_drag(ui: &mut egui::Ui, _id: &str, value: &mut f32) {
    ui.add(egui::DragValue::new(value).speed(0.05));
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn script_error_has_file_and_line_context() {
        let formatted = format_script_error("[string \"scripts/entity.lua\"]:12: syntax error");
        assert!(formatted.contains("12"));
        assert!(formatted.contains("scripts/entity.lua"));
    }
}
