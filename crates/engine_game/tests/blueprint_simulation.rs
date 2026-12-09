//! Run compiled blueprints through the same simulation and file watcher as Play.

use std::{
    fs, thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use engine_assets::AssetServer;
use engine_core::{InputState, Key};
use engine_game::Simulation;
use engine_scene::{
    ColliderComponent, ColliderShape, Entity, RigidBodyComponent, RigidBodyKind, Scene,
    ScriptComponent, Transform, Uuid,
};
use engine_scripting::{
    Blueprint, CompareOp, Link, NodeKind, NumericType, PinDirection, PinRef, PinType,
    StateVariable, Value, ValueType,
};
use glam::Vec3;

const SCRIPT: &str = "levels/generated/test.luau";
const BLUEPRINT: &str = "levels/generated/test.bp.ron";
const FIXED: Duration = Duration::from_nanos(16_666_667);
const NUMBER: PinType = PinType::Data(ValueType::Number);
const BOOL: PinType = PinType::Data(ValueType::Bool);
const VECTOR: PinType = PinType::Data(ValueType::Vec3);

struct Fixture {
    root: tempfile::TempDir,
    assets: AssetServer,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("levels/generated"))?;
        let assets = AssetServer::with_root(root.path())?;
        Ok(Self { root, assets })
    }

    fn save(&self, graph: &Blueprint) -> Result<()> {
        let script = graph.save(&self.root.path().join(BLUEPRINT))?;
        assert_eq!(script, self.root.path().join(SCRIPT));
        Ok(())
    }

    fn attach(&self, graph: &Blueprint, scene: &mut Scene) -> Result<(Entity, Uuid)> {
        self.save(graph)?;
        let actor = scene.spawn()?;
        scene.set_script(
            actor,
            ScriptComponent {
                path: SCRIPT.into(),
            },
        )?;
        Ok((actor, scene.uuid(actor).context("test actor has no UUID")?))
    }
}

fn position(sim: &Simulation, actor: Entity) -> Result<Vec3> {
    Ok(sim
        .scene()
        .component::<Transform>(actor)
        .context("test actor has no transform")?
        .position)
}

fn node(g: &mut Blueprint, kind: NodeKind) -> Result<u64> {
    Ok(g.add_node(kind, [0.0, 0.0])?)
}

fn pin(
    g: &Blueprint,
    node_id: u64,
    direction: PinDirection,
    ty: PinType,
    index: usize,
) -> Result<PinRef> {
    let node = g
        .nodes
        .iter()
        .find(|node| node.id == node_id)
        .context("missing test node")?;
    let pins = g.pins(&node.kind)?;
    let pin = pins
        .iter()
        .filter(|pin| pin.direction == direction && pin.ty == ty)
        .nth(index)
        .context("missing test pin")?;
    Ok(PinRef::new(node_id, pin.name))
}

fn connect(g: &mut Blueprint, from: (u64, usize), to: (u64, usize), ty: PinType) -> Result<()> {
    let from = pin(g, from.0, PinDirection::Output, ty, from.1)?;
    let to = pin(g, to.0, PinDirection::Input, ty, to.1)?;
    g.links.push(Link { from, to });
    Ok(())
}

fn constant(g: &mut Blueprint, id: u64, index: usize, value: Value) -> Result<()> {
    let to = pin(
        g,
        id,
        PinDirection::Input,
        PinType::Data(value.value_type()),
        index,
    )?;
    g.nodes
        .iter_mut()
        .find(|node| node.id == id)
        .context("missing literal's test node")?
        .constants
        .insert(to.pin, value);
    Ok(())
}

fn state(g: &mut Blueprint, name: &str, default: f64) {
    g.variables.insert(
        name.to_owned(),
        StateVariable {
            value_type: ValueType::Number,
            default: Value::Number(default),
        },
    );
}

#[test]
fn on_update_dt_moves_the_entity_by_exact_elapsed_seconds() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut graph = Blueprint::default();
    let update = node(&mut graph, NodeKind::OnUpdate)?;
    let translate = node(&mut graph, NodeKind::Translate)?;
    let vector = node(&mut graph, NodeKind::MakeVec3)?;
    connect(&mut graph, (update, 0), (translate, 0), PinType::Exec)?;
    connect(&mut graph, (update, 0), (vector, 0), NUMBER)?;
    connect(&mut graph, (vector, 0), (translate, 0), VECTOR)?;
    let mut scene = Scene::new();
    let (actor, id) = fixture.attach(&graph, &mut scene)?;
    let mut sim = Simulation::new(scene);
    for _ in 0..8 {
        sim.tick(Duration::from_millis(10), &fixture.assets)?;
    }
    assert!(!sim.is_script_faulted(id));
    assert!(position(&sim, actor)?.abs_diff_eq(Vec3::X * 0.08, 1e-6));
    Ok(())
}

#[test]
fn branch_reads_input_and_state_is_updated_before_the_next_execution_node() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut graph = Blueprint::default();
    state(&mut graph, "count", 2.0);
    let update = node(&mut graph, NodeKind::OnUpdate)?;
    let branch = node(&mut graph, NodeKind::Branch)?;
    let key = node(&mut graph, NodeKind::IsKeyDown)?;
    constant(&mut graph, key, 0, Value::String("A".into()))?;
    let get = node(&mut graph, NodeKind::GetState("count".into()))?;
    let set = node(&mut graph, NodeKind::SetState("count".into()))?;
    let add = node(&mut graph, NodeKind::Add(NumericType::Number))?;
    constant(&mut graph, add, 1, Value::Number(1.0))?;
    let vector = node(&mut graph, NodeKind::MakeVec3)?;
    let translate = node(&mut graph, NodeKind::Translate)?;
    for (from, to) in [(update, branch), (branch, set), (set, translate)] {
        connect(&mut graph, (from, 0), (to, 0), PinType::Exec)?;
    }
    connect(&mut graph, (key, 0), (branch, 0), BOOL)?;
    connect(&mut graph, (get, 0), (add, 0), NUMBER)?;
    connect(&mut graph, (add, 0), (set, 0), NUMBER)?;
    connect(&mut graph, (get, 0), (vector, 0), NUMBER)?;
    connect(&mut graph, (vector, 0), (translate, 0), VECTOR)?;

    let mut scene = Scene::new();
    let (actor, id) = fixture.attach(&graph, &mut scene)?;
    let mut sim = Simulation::new(scene);
    let mut input = InputState::default();
    sim.tick_with_input(FIXED, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?, Vec3::ZERO);
    input.press(Key::A);
    sim.tick_with_input(FIXED, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?, Vec3::X * 3.0);
    sim.tick_with_input(FIXED, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?, Vec3::X * 7.0);
    input.release(Key::A);
    sim.tick_with_input(FIXED, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?, Vec3::X * 7.0);
    assert!(!sim.is_script_faulted(id));
    Ok(())
}

#[test]
fn collision_hook_changes_state_after_a_falling_box_hits_the_floor() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut graph = Blueprint::default();
    state(&mut graph, "hits", 0.0);
    let collision = node(&mut graph, NodeKind::OnCollisionEnter)?;
    let set = node(&mut graph, NodeKind::SetState("hits".into()))?;
    constant(&mut graph, set, 0, Value::Number(1.0))?;
    connect(&mut graph, (collision, 0), (set, 0), PinType::Exec)?;

    let update = node(&mut graph, NodeKind::OnUpdate)?;
    let get = node(&mut graph, NodeKind::GetState("hits".into()))?;
    let compare = node(
        &mut graph,
        NodeKind::Compare {
            op: CompareOp::Greater,
            value_type: ValueType::Number,
        },
    )?;
    let branch = node(&mut graph, NodeKind::Branch)?;
    let move_x = node(&mut graph, NodeKind::Translate)?;
    constant(&mut graph, move_x, 0, Value::Vec3([0.01, 0.0, 0.0]))?;
    connect(&mut graph, (update, 0), (branch, 0), PinType::Exec)?;
    connect(&mut graph, (branch, 0), (move_x, 0), PinType::Exec)?;
    connect(&mut graph, (get, 0), (compare, 0), NUMBER)?;
    connect(&mut graph, (compare, 0), (branch, 0), BOOL)?;

    let mut scene = Scene::new();
    let floor = scene.spawn()?;
    scene.set_transform(
        floor,
        Transform {
            position: -Vec3::Y * 0.5,
            ..Default::default()
        },
    )?;
    scene.set_rigid_body(
        floor,
        RigidBodyComponent {
            kind: RigidBodyKind::Fixed,
            ..Default::default()
        },
    )?;
    scene.set_collider(
        floor,
        ColliderComponent {
            shape: ColliderShape::Cuboid {
                half_extents: Vec3::new(4.0, 0.5, 4.0),
            },
            ..Default::default()
        },
    )?;
    let (actor, id) = fixture.attach(&graph, &mut scene)?;
    scene.set_transform(
        actor,
        Transform {
            position: Vec3::Y * 2.0,
            ..Default::default()
        },
    )?;
    scene.set_rigid_body(
        actor,
        RigidBodyComponent {
            lock_rotations: true,
            ..Default::default()
        },
    )?;
    scene.set_collider(actor, ColliderComponent::default())?;

    let mut sim = Simulation::new(scene);
    for _ in 0..5 {
        sim.tick(FIXED, &fixture.assets)?;
    }
    assert_eq!(position(&sim, actor)?.x, 0.0, "no contact yet");
    for _ in 0..115 {
        sim.tick(FIXED, &fixture.assets)?;
    }
    let p = position(&sim, actor)?;
    assert!(p.x > 0.3, "collision state never enabled movement: {p:?}");
    assert!(
        (p.y - 0.5).abs() < 0.08,
        "actor should be on the floor: {p:?}"
    );
    assert!(!sim.is_script_faulted(id));
    Ok(())
}

#[test]
fn atomically_resaving_the_graph_reloads_its_sibling_script_during_play() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut graph = Blueprint::default();
    let update = node(&mut graph, NodeKind::OnUpdate)?;
    let translate = node(&mut graph, NodeKind::Translate)?;
    constant(&mut graph, translate, 0, Value::Vec3([0.125, 0.0, 0.0]))?;
    connect(&mut graph, (update, 0), (translate, 0), PinType::Exec)?;

    let mut scene = Scene::new();
    let (actor, id) = fixture.attach(&graph, &mut scene)?;
    let mut sim = Simulation::new(scene);
    sim.tick(FIXED, &fixture.assets)?;
    assert_eq!(position(&sim, actor)?, Vec3::X * 0.125);
    constant(&mut graph, translate, 0, Value::Vec3([0.0, 0.25, 0.0]))?;
    fixture.save(&graph)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let reloaded = loop {
        sim.tick(FIXED, &fixture.assets)?;
        let p = position(&sim, actor)?;
        if p.y > 0.0 {
            break p;
        }
        ensure!(Instant::now() < deadline, "generated .luau did not reload");
        thread::sleep(Duration::from_millis(10));
    };
    sim.tick(FIXED, &fixture.assets)?;
    assert_eq!(position(&sim, actor)?, reloaded + Vec3::Y * 0.25);
    assert!(!sim.is_script_faulted(id));
    Ok(())
}
