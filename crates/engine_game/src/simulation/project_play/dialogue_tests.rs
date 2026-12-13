use engine_core::logging::LogBuffer;
use engine_gameplay::DialogueCheck;
use engine_scene::{ScriptComponent, ScriptPropValue};
use std::time::Instant;
use tracing::Level;
use tracing_subscriber::prelude::*;

use super::*;

const GRAPH_PATH: &str = "dialogues/test.dialogue.ron";
const GRAPH: &str = r#"
(
    version: 1,
    start: "hub",
    nodes: {
        "hub": Say(text: Some("greeting"), args: {"kind": "speaker.faction"}, effects: ["event(\"greet\")"], next: Choices([
            (id: "work", text: "work", target: "question"),
            (id: "guards", text: "guards", condition: Some("speaker.faction == \"guard\""), target: "guard_info"),
            (id: "bye", text: "bye", target: "end"),
        ])),
        "guard_info": Say(text: Some("guard_info"), next: Next("hub")),
        "question": Branch(cases: [(condition: "visits(\"info\") > 0", target: "again")], otherwise: "info"),
        "info": Say(text: Some("info"), effects: ["journal(\"topic\", \"test-detail\")"], next: Next("hub")),
        "again": Say(next: Choices([(id: "try", text: "try", target: "check")])),
        "check": Check(name: "trial", difficulty: 40.0, success: "passed", failure: "failed"),
        "passed": Say(text: Some("passed"), effects: ["journal_status(\"topic\", \"done\")"], next: Next("hub")),
        "failed": Say(text: Some("failed"), effects: ["mem.disposition -= 10", "close(\"question\")"], next: Next("hub")),
    },
)
"#;

const GOOD_RULES: &str = r#"
return { check = function(name, difficulty, speaker)
    assert(name == "trial" and speaker:is_valid())
    return State.get("skill") >= difficulty
end }
"#;

struct DialogueFixture {
    files: Fixture,
    game: Simulation,
    guard: Uuid,
    citizen: Uuid,
}

impl DialogueFixture {
    fn new(rules: &str) -> Result<Self> {
        Self::with_graph(GRAPH, rules)
    }

    fn with_graph(graph: &str, rules: &str) -> Result<Self> {
        let mut files = Fixture::new()?;
        let root = files.project.root();
        let manifest = root.join("project.ron");
        let text = fs::read_to_string(&manifest)?;
        let end = text
            .rfind(')')
            .context("scaffold manifest closes its struct")?;
        fs::write(
            &manifest,
            format!(
                "{}    dialogue_rules: Some(\"scripts/rules.luau\"),\n{}",
                &text[..end],
                &text[end..]
            ),
        )?;
        fs::write(
            root.join("facts.ron"),
            r#"(version: 1, facts: {"skill": Number(30.0), "flag": Bool(false)}, speaker: {"disposition": Number(50.0)}, journal: {"topic": (title: "test-title")})"#,
        )?;
        fs::write(
            root.join("locales/en/dialogue-test.ftl"),
            "test-detail = The guard knows.\ntest-count = Count: { $count }\ntest-title = Discussion\n",
        )?;
        fs::write(
            root.join("locales/ru/dialogue-test.ftl"),
            "test-detail = Стражник знает.\ntest-count = Число: { $count }\ntest-title = Разговор\n",
        )?;
        files.project = Project::open(root)?;
        fs::create_dir_all(files.assets.root().join("dialogues"))?;
        fs::create_dir_all(files.assets.root().join("scripts"))?;
        fs::write(files.assets.root().join(GRAPH_PATH), graph)?;
        fs::write(files.assets.root().join("scripts/rules.luau"), rules)?;
        fs::write(
            files.assets.root().join("scripts/npc.props.ron"),
            r#"{ "faction": String("citizen") }"#,
        )?;
        fs::write(
            files.assets.root().join("scripts/npc.luau"),
            r#"
return {
    on_dialogue_event = function(self, name, info)
        assert(name == "greet" and info.node == "hub" and info.speaker == self.entity)
        State.add("greeting." .. self.props.faction, 1)
    end
}
"#,
        )?;
        fs::write(
            files.assets.root().join("scripts/driver.luau"),
            r#"
return {
    on_start = function()
        assert(State.get("skill") == 30)
        assert(State.get("flag") == false)
        assert(not pcall(State.set, "skill", "wrong"))
        assert(not pcall(State.add, "flag", 2))
        assert(State.add("skill", 0) == 30)
        assert(State.add("new_dynamic_key", 2) == 2)
    end,
    on_update = function()
        local current = Dialogue.current()
        if current then
            local choices = {}
            for _, choice in current.choices do
                table.insert(choices, choice.id)
            end
            State.set("visible", table.concat(choices, ","))
            State.set("displayed_node", current.node)
            State.set("disposition", Dialogue.memory(current.speaker, "disposition"))
            if current.check then
                State.set("last_check", current.check.success)
            end
        else
            State.set("displayed_node", "")
        end
        local op = State.get("op")
        if op == "guard" or op == "citizen" then
            local speaker = Scene.find_by_name(op)
            assert(speaker and Dialogue.start("dialogues/test.dialogue.ron", speaker))
            assert(Dialogue.current() == nil)
        elseif op == "bad-speaker" then
            local outsider = Scene.find_by_name("outsider")
            assert(outsider and not pcall(Dialogue.start, "dialogues/test.dialogue.ron", outsider))
            assert(Dialogue.memory(outsider, "disposition") == 50)
            assert(not pcall(Dialogue.set_memory, outsider, "disposition", "wrong"))
            assert(Dialogue.memory(outsider, "disposition") == 50)
        elseif op == "invalid" then
            assert(current and current.can_continue == false)
            assert(not Dialogue.start("dialogues/test.dialogue.ron", current.speaker))
            Dialogue.choose("stale-option")
            Dialogue.choose("work")
        elseif op == "write-journal" then
            local groups = Journal.groups()
            assert(#groups == 1 and groups[1].id == "topic" and groups[1].title == "Discussion")
            assert(groups[1].status == "done")
            assert(Journal.unread() == 1)
            assert(Journal.entries("topic")[1].text == "The guard knows.")
            Journal.mark_read()
            State.set("counter", 3)
            local id = Journal.add("topic", "test-count", { count = State.get("counter") })
            State.set("counter", 4)
            assert(Journal.add("topic", "test-count", { count = State.get("counter") }) == id)
            assert(Journal.entries("topic")[2].text == "Count: 3")
            assert(Journal.unread() == 1)
            Journal.edit(id, "Текст игрока\nПодробность")
            local note = Journal.add_note(nil, "Запись\nигрока")
            assert(Journal.entries(nil)[1].id == note and Journal.entries(nil)[1].own)
            Journal.edit(note, "Исправленная заметка")
            assert(Journal.entries(nil)[1].text == "Исправленная заметка")
            assert(Journal.unread() == 1)
            assert(not pcall(Journal.remove, id))
            Journal.remove(note)
            assert(#Journal.entries(nil) == 0)
            Journal.add_note(nil, "Запись после правки")
            Journal.set_status("topic", "failed")
            assert(Journal.groups()[1].status == "failed")
            assert(not pcall(Journal.set_status, "topic", "other"))
            Journal.mark_read()
            assert(Journal.unread() == 0)
        elseif op == "switch-journal-language" then
            Loc.set_language("ru")
            local groups = Journal.groups()
            assert(groups[1].title == "Разговор")
            local entries = Journal.entries("topic")
            assert(entries[1].text == "Стражник знает." and not entries[1].edited)
            assert(entries[2].text == "Текст игрока\nПодробность" and entries[2].edited)
            assert(entries[2].original == "Число: 3" and not entries[2].own)
            assert(Journal.entries(nil)[1].text == "Запись после правки")
        elseif op == "revert-journal" then
            local previous = Journal.entries("topic")[2]
            assert(Journal.revert(previous.id) == "Число: 3")
            local reverted = Journal.entries("topic")[2]
            assert(reverted.id == previous.id and reverted.text == "Число: 3")
            assert(not reverted.edited and reverted.original == nil)
            assert(Journal.unread() == 0)
        elseif op == "continue" then
            Dialogue.continue()
        elseif op == "finish" then
            Dialogue.finish()
        elseif op ~= nil and op ~= "" then
            assert(current ~= nil)
            Dialogue.choose(op)
            assert(Dialogue.current().node == current.node)
        end
        State.set("op", "")
    end,
}
"#,
        )?;
        let mut scene = Scene::new();
        let guard = tagged(&mut scene, "guard")?;
        let mut script = ScriptComponent::new("scripts/npc.luau");
        script
            .props
            .insert("faction".into(), ScriptPropValue::String("guard".into()));
        scene.set_script(guard, script)?;
        let guard = scene.uuid(guard).context("guard UUID")?;
        let citizen = tagged(&mut scene, "citizen")?;
        scene.set_script(citizen, ScriptComponent::new("scripts/npc.luau"))?;
        let citizen = scene.uuid(citizen).context("citizen UUID")?;
        tagged(&mut scene, "outsider")?;
        let driver = tagged(&mut scene, "driver")?;
        scene.set_script(driver, ScriptComponent::new("scripts/driver.luau"))?;
        let game = files.simulation(scene);
        Ok(Self {
            files,
            game,
            guard,
            citizen,
        })
    }

    fn step(&mut self, op: &str) -> Result<()> {
        self.game
            .context_mut()
            .game
            .facts
            .set("op", Fact::String(op.into()))?;
        self.game.tick_project_with_input(
            Duration::ZERO,
            &mut self.files.assets,
            &mut InputState::default(),
        )?;
        let driver = self.game.scene().find_unique_by_name("driver");
        if let Some(driver) = driver {
            assert!(
                !self.game.is_script_faulted(driver),
                "driver faulted on {op:?}"
            );
        }
        Ok(())
    }

    fn node(&self, expected: &str) {
        assert_eq!(
            self.game.dialogue().map(|active| active.node.as_str()),
            Some(expected)
        );
    }

    fn fact(&self, key: &str, expected: Fact) -> Result<()> {
        assert_eq!(self.game.facts().get(key)?, Some(&expected));
        Ok(())
    }

    fn repeat_to_check(&mut self, speaker: &str, skill: f64) -> Result<()> {
        self.step(speaker)?;
        self.node("hub");
        self.step("work")?;
        self.node("info");
        self.step("continue")?;
        self.step("work")?;
        self.node("again");
        self.game
            .context_mut()
            .game
            .facts
            .set("skill", Fact::Number(skill))?;
        self.step("try")?;
        Ok(())
    }
}

#[test]
fn next_branch_and_check_stop_at_a_closed_target_without_entering_it() -> Result<()> {
    let graph = r#"
(
    version: 1,
    start: "hub",
    nodes: {
        "hub": Say(effects: ["close(\"blocked\")"], next: Choices([
            (id: "via-next", text: "work", target: "before-next"),
            (id: "via-branch", text: "work", target: "branch"),
            (id: "via-check", text: "work", target: "check"),
        ])),
        "before-next": Say(next: Next("blocked")),
        "branch": Branch(cases: [(condition: "true", target: "blocked")], otherwise: "fallback"),
        "check": Check(name: "trial", difficulty: 40.0, success: "blocked", failure: "blocked"),
        "blocked": Say(effects: ["fact(\"flag\") = true"], next: End),
        "fallback": Say(next: End),
    },
)
"#;
    let mut scene = DialogueFixture::with_graph(graph, GOOD_RULES)?;
    scene
        .game
        .context_mut()
        .game
        .facts
        .set("flag", Fact::Bool(false))?;
    for (choice, skill) in [
        ("via-next", 30.0),
        ("via-branch", 30.0),
        ("via-check", 30.0),
        ("via-check", 50.0),
    ] {
        scene.step("guard")?;
        scene.node("hub");
        scene
            .game
            .context_mut()
            .game
            .facts
            .set("skill", Fact::Number(skill))?;
        scene.step(choice)?;
        if choice == "via-next" {
            scene.node("before-next");
            scene.step("continue")?;
        }
        assert!(
            scene.game.dialogue().is_none(),
            "{choice} with skill {skill}"
        );
        let visits = &scene.game.dialogue_memories()[&scene.guard].visits[GRAPH_PATH];
        assert!(
            !visits.contains_key("blocked"),
            "{choice} visited its closed target"
        );
        assert!(
            !visits.contains_key("fallback"),
            "{choice} used the fallback"
        );
        scene.fact("flag", Fact::Bool(false))?;
    }
    Ok(())
}

#[test]
fn shared_hub_checks_skill_hides_closed_choices_and_delivers_events() -> Result<()> {
    let mut scene = DialogueFixture::new(GOOD_RULES)?;
    let log = LogBuffer::new(32);
    let subscriber = tracing_subscriber::registry().with(log.clone());
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        scene.step("bad-speaker")?;
        assert!(scene.game.dialogue().is_none());
        assert!(scene.game.dialogue_memories().is_empty());
        scene.step("guard")?;
        scene.node("hub");
        scene.step("invalid")?;
        scene.node("hub");
        scene.fact("visible", Fact::String("work,guards,bye".into()))?;
        scene.fact("greeting.guard", Fact::Number(1.0))?;
        scene.step("finish")?;
        scene.repeat_to_check("guard", 30.0)?;
        scene.node("failed");
        assert_eq!(
            scene
                .game
                .dialogue()
                .and_then(|active| active.check.as_ref()),
            Some(&DialogueCheck {
                name: "trial".into(),
                difficulty: 40.0,
                success: false,
            })
        );
        scene.step("continue")?;
        scene.step("")?;
        scene.node("hub");
        assert!(
            scene
                .game
                .dialogue()
                .is_some_and(|active| active.check.is_none())
        );
        scene.fact("visible", Fact::String("guards,bye".into()))?;
        scene.fact("disposition", Fact::Number(40.0))?;
        assert!(
            scene.game.dialogue_memories()[&scene.guard].closed[GRAPH_PATH].contains("question")
        );
        scene.step("bye")?;
        assert!(scene.game.dialogue().is_none());
        scene.repeat_to_check("citizen", 50.0)?;
        scene.node("passed");
        assert!(
            scene
                .game
                .dialogue()
                .and_then(|active| active.check.as_ref())
                .is_some_and(|check| check.success)
        );
        scene.step("continue")?;
        scene.step("")?;
        scene.fact("visible", Fact::String("work,bye".into()))?;
        scene.fact("disposition", Fact::Number(50.0))?;
        assert!(
            scene.game.dialogue_memories()[&scene.citizen]
                .closed
                .is_empty()
        );
        Ok(())
    })?;
    let entries = log.snapshot();
    assert!(
        entries
            .iter()
            .any(|entry| entry.level == Level::WARN && entry.message.contains("stale dialogue"))
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.level == Level::WARN && entry.message.contains("second dialogue"))
    );
    Ok(())
}

#[test]
fn dialogue_saved_at_the_check_result_restores_without_replaying_and_scene_exit_is_global()
-> Result<()> {
    let mut scene = DialogueFixture::new(GOOD_RULES)?;
    scene.repeat_to_check("guard", 30.0)?;
    let before = scene.game.dialogue().cloned();
    let memories = scene.game.dialogue_memories().clone();
    scene
        .game
        .apply_game_command(save("dialogue"), &mut scene.files.assets)?;
    scene.step("continue")?;
    scene.step("bye")?;
    scene
        .game
        .apply_game_command(load("dialogue"), &mut scene.files.assets)?;
    assert_eq!(scene.game.dialogue(), before.as_ref());
    assert_eq!(scene.game.dialogue_memories(), &memories);
    scene.step("continue")?;
    scene.step("")?;
    scene.fact("visible", Fact::String("guards,bye".into()))?;
    let mut target = Scene::new();
    tagged(&mut target, "Arrival")?;
    scene.files.write_scene("scenes/room.ron", &target)?;
    let unchanged = scene.game.dialogue_memories().clone();
    scene.game.apply_game_command(
        change("scenes/room.ron", "Arrival")?,
        &mut scene.files.assets,
    )?;
    assert!(scene.game.dialogue().is_none());
    assert_eq!(scene.game.dialogue_memories(), &unchanged);
    scene
        .game
        .apply_game_command(GameCommand::NewGame, &mut scene.files.assets)?;
    assert!(scene.game.dialogue().is_none());
    assert!(scene.game.dialogue_memories().is_empty());
    Ok(())
}

#[test]
fn speaker_removal_and_graph_reload_finish_the_dialogue() -> Result<()> {
    let mut fixture = DialogueFixture::new(GOOD_RULES)?;
    fixture.step("guard")?;
    let guard = fixture
        .game
        .scene()
        .entity_by_uuid(fixture.guard)
        .context("guard")?;
    fixture.game.scene_mut().despawn_recursive(guard)?;
    fixture.step("")?;
    assert!(fixture.game.dialogue().is_none());
    fixture.step("citizen")?;
    fixture.step("work")?;
    fixture.node("info");
    let log = LogBuffer::new(16);
    let subscriber = tracing_subscriber::registry().with(log.clone());
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        let changed = GRAPH
            .replace("\"info\"", "\"replacement\"")
            .replace("\\\"info\\\"", "\\\"replacement\\\"");
        fs::write(fixture.files.assets.root().join(GRAPH_PATH), changed)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while fixture.game.dialogue().is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            fixture.step("")?;
        }
        assert!(fixture.game.dialogue().is_none());
        Ok(())
    })?;
    assert!(
        log.snapshot()
            .iter()
            .any(|entry| entry.level == Level::WARN && entry.message.contains("node disappeared"))
    );
    Ok(())
}

#[test]
fn failed_luau_rule_is_logged_only_once_and_dialogue_continues() -> Result<()> {
    let mut scene =
        DialogueFixture::new(r#"return {check = function() error("rule defect") end}"#)?;
    let log = LogBuffer::new(32);
    let subscriber = tracing_subscriber::registry().with(log.clone());
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        scene.repeat_to_check("guard", 100.0)?;
        scene.node("failed");
        scene.step("finish")?;
        scene.repeat_to_check("citizen", 100.0)?;
        scene.node("failed");
        Ok(())
    })?;
    assert_eq!(
        log.snapshot()
            .iter()
            .filter(|entry| {
                entry.level == Level::ERROR && entry.message.contains("Dialogue rules check failed")
            })
            .count(),
        1
    );
    Ok(())
}

#[test]
fn queued_choice_from_an_older_graph_revision_does_not_apply() -> Result<()> {
    let mut scene = DialogueFixture::new(GOOD_RULES)?;
    scene.step("guard")?;
    scene.node("hub");
    let file = scene.files.assets.root().join(GRAPH_PATH);
    // Keep the ID and node valid, but publish a new payload before the deferred
    // request is resolved. It must not be interpreted by the replacement.
    fs::write(
        file,
        GRAPH.replace("text: \"work\"", "text: \"updated-work\""),
    )?;
    std::thread::sleep(Duration::from_millis(280));
    scene.step("work")?;
    scene.node("hub");
    scene.step("work")?;
    scene.node("info");
    Ok(())
}

#[test]
fn journal_effects_and_lua_localization_are_persistent_and_new_game_resets_them() -> Result<()> {
    let mut scene = DialogueFixture::new(GOOD_RULES)?;
    scene.repeat_to_check("guard", 50.0)?;
    scene.node("passed");
    assert_eq!(scene.game.journal().unread(), 1);
    scene.step("finish")?;
    scene.step("citizen")?;
    scene.step("work")?;
    scene.node("info");
    assert_eq!(scene.game.journal().entries(Some("topic")).count(), 1);
    assert_eq!(scene.game.journal().unread(), 1);
    scene.step("finish")?;
    scene.step("write-journal")?;
    scene.step("switch-journal-language")?;
    let saved = scene.game.journal().clone();
    scene
        .game
        .apply_game_command(save("journal"), &mut scene.files.assets)?;
    scene.step("revert-journal")?;
    assert_ne!(scene.game.journal(), &saved);
    // Journal belongs to the game, not a particular scene.
    let mut destination = Scene::new();
    tagged(&mut destination, "Arrival")?;
    scene
        .files
        .write_scene("scenes/journal-room.ron", &destination)?;
    let before = scene.game.journal().clone();
    scene.game.apply_game_command(
        change("scenes/journal-room.ron", "Arrival")?,
        &mut scene.files.assets,
    )?;
    assert_eq!(scene.game.journal(), &before);
    scene
        .game
        .apply_game_command(load("journal"), &mut scene.files.assets)?;
    assert_eq!(scene.game.journal(), &saved);
    scene.step("switch-journal-language")?;
    scene.step("revert-journal")?;
    scene
        .game
        .apply_game_command(GameCommand::NewGame, &mut scene.files.assets)?;
    assert_eq!(scene.game.journal(), &Journal::default());
    Ok(())
}

#[test]
fn dialogue_player_inventory_conditions_and_transfers_use_live_quantities() -> Result<()> {
    let graph = r#"
    (version: 1, start: "hub", nodes: {
        "hub": Say(args: {"kind": "speaker.faction"}, next: Choices([
            (id: "grant", text: "grant", effects: ["give_item(\"log\", 3)"], target: "hub"),
            (id: "return", text: "return", condition: Some("item(\"log\") >= 2"),
                effects: ["take_item(\"log\", 2)"], target: "hub"),
            (id: "too_many", text: "too_many", effects: ["take_item(\"log\", 4)"], target: "hub"),
        ])),
    })
    "#;
    let mut fixture = DialogueFixture::with_graph(graph, GOOD_RULES)?;
    let root = fixture.files.assets.root();
    fs::create_dir_all(root.join("items"))?;
    fs::write(
        root.join("items/log.item.ron"),
        r#"(name: "log-name", description: "log-description", icon: "items/log.png", world: "prefabs/log.prefab.ron", stack: 2)"#,
    )?;
    fixture.game.context_mut().game.items = engine_gameplay::ItemCatalog::read(root)?;
    fixture.step("guard")?;
    fixture.node("hub");
    fixture.step("")?;
    fixture.fact("visible", Fact::String("grant,too_many".into()))?;
    fixture.step("grant")?;
    fixture.step("")?;
    fixture.fact("visible", Fact::String("grant,return,too_many".into()))?;
    let stacks = &fixture.game.context().game.inventories["player"].stacks;
    assert_eq!(
        stacks.iter().map(|stack| stack.count).collect::<Vec<_>>(),
        [2, 1]
    );

    fixture.step("too_many")?;
    assert_eq!(
        fixture.game.context().game.inventories["player"].count("log"),
        3
    );
    fixture.step("return")?;
    fixture.step("")?;
    fixture.fact("visible", Fact::String("grant,too_many".into()))?;
    assert_eq!(
        fixture.game.context().game.inventories["player"].count("log"),
        1
    );
    Ok(())
}

#[test]
fn dialogue_equipped_condition_uses_live_player_slots() -> Result<()> {
    let graph = r#"
    (version: 1, start: "hub", nodes: {
        "hub": Say(next: Choices([
            (id: "remark", text: "remark", condition: Some("equipped(\"hat\")"), target: "end"),
            (id: "leave", text: "leave", target: "end"),
        ])),
    })
    "#;
    let mut fixture = DialogueFixture::with_graph(graph, GOOD_RULES)?;
    let root = fixture.files.assets.root();
    fs::create_dir_all(root.join("items"))?;
    fs::write(
        root.join("items/hat.item.ron"),
        r#"(name: "hat-name", description: "hat-description", icon: "items/hat.png", world: "prefabs/hat.prefab.ron", stack: 1)"#,
    )?;
    let game = &mut fixture.game.context_mut().game;
    game.items = engine_gameplay::ItemCatalog::read(root)?;
    game.inventories
        .get_mut("player")
        .context("player inventory")?
        .add("hat", 1, None, 1)?;
    fixture.step("guard")?;
    fixture.node("hub");
    fixture.step("")?;
    fixture.fact("visible", Fact::String("leave".into()))?;

    let equipped = engine_scene::EquippedItem {
        id: "hat".into(),
        state: None,
    };
    let game = &mut fixture.game.context_mut().game;
    game.equipment
        .entry("npc".into())
        .or_default()
        .insert("head".into(), equipped.clone());
    fixture.step("")?;
    fixture.fact("visible", Fact::String("leave".into()))?;

    let game = &mut fixture.game.context_mut().game;
    game.equipment
        .entry("player".into())
        .or_default()
        .insert("head".into(), equipped);
    fixture.step("")?;
    fixture.fact("visible", Fact::String("remark,leave".into()))?;
    Ok(())
}
