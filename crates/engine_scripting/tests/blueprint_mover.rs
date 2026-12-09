use engine_scripting::{Blueprint, compile};
use mlua::{Function, Lua, Table};

#[path = "../examples/support/mover_graph.rs"]
mod mover_graph;

#[test]
fn checked_in_mover_graph_and_luau_match_the_generator_and_round_trip() -> anyhow::Result<()> {
    let graph = mover_graph::mover_graph()?;
    let ron = graph.to_ron()?;
    let source = compile(&graph, "mover.bp.ron")?;
    assert_eq!(ron, include_str!("../../../assets/blueprints/mover.bp.ron"));
    assert_eq!(
        source,
        include_str!("../../../assets/blueprints/mover.luau")
    );
    let reopened = Blueprint::from_ron(&ron)?;
    assert_eq!(reopened.to_ron()?, ron);
    assert_eq!(compile(&reopened, "mover.bp.ron")?, source);

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("mover.bp.ron");
    graph.save(&path)?;
    assert_eq!(std::fs::read_to_string(path)?, ron);
    assert_eq!(
        std::fs::read_to_string(directory.path().join("mover.luau"))?,
        source
    );
    Ok(())
}

#[test]
fn mover_transpiles_identically_after_reordering_loaded_nodes_and_links() -> anyhow::Result<()> {
    let baseline = mover_graph::mover_graph()?;
    let expected = compile(&baseline, "mover.bp.ron")?;
    let mut reordered = baseline;
    reordered.nodes.reverse();
    reordered.links.rotate_left(5);
    reordered.links.reverse();
    let raw = ron::to_string(&reordered)?;
    let reordered = Blueprint::from_ron(&raw)?;
    assert_eq!(compile(&reordered, "mover.bp.ron")?, expected);
    Ok(())
}

#[test]
fn generated_hooks_execute_in_a_sandbox_with_a_per_instance_jump_latch() -> anyhow::Result<()> {
    let graph = mover_graph::mover_graph()?;
    let code = compile(&graph, "mover.bp.ron")?;
    let lua = Lua::new();
    lua.load(
        r#"
        local stats = { x = 0, jumps = 0, logs = 0 }
        stats.down = false
        Input = {
            is_key_down = function(key)
                assert(key == "J")
                return stats.down
            end,
        }
        Log = { info = function(message)
            assert(message == "Mover blueprint collision")
            stats.logs += 1
        end }
        fixture = {
            stats = stats,
            entity = {
                translate = function(_, x, y, z)
                    assert(y == 0 and z == 0)
                    stats.x += x
                end,
                apply_impulse = function(_, x, y, z)
                    assert(x == 0 and math.abs(y - 2.4) < 1e-6 and z == 0)
                    stats.jumps += 1
                end,
            },
        }
    "#,
    )
    .exec()?;
    lua.sandbox(true)?;
    let fixture: Table = lua.globals().get("fixture")?;
    let stats: Table = fixture.get("stats")?;
    let entity: Table = fixture.get("entity")?;
    let self_arg = lua.create_table()?;
    let state = lua.create_table()?;
    self_arg.set("entity", entity)?;
    self_arg.set("state", state.clone())?;

    let hooks: Table = lua.load(code).eval()?;
    let start: Function = hooks.get("on_start")?;
    let update: Function = hooks.get("on_update")?;
    let enter: Function = hooks.get("on_collision_enter")?;
    start.call::<()>(self_arg.clone())?;
    assert_eq!(state.get::<f64>("collisions")?, 0.0);
    assert!(!state.get::<bool>("jump_held")?);
    for pressed in [false, true, true, false, true] {
        stats.set("down", pressed)?;
        update.call::<()>((self_arg.clone(), 0.2_f64))?;
    }
    assert_eq!(stats.get::<u32>("jumps")?, 2);
    assert!((stats.get::<f64>("x")? - 0.45).abs() < 1e-6);
    for _ in 0..3 {
        enter.call::<()>((self_arg.clone(), lua.create_table()?))?;
    }
    assert_eq!(state.get::<u32>("collisions")?, 3);
    assert_eq!(stats.get::<u32>("logs")?, 3);
    Ok(())
}
