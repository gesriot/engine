use super::*;

struct Fixture {
    catalog: FactsCatalog,
    items: ItemCatalog,
    player: Inventory,
    player_equipment: EquipmentSlots,
    nodes: BTreeSet<String>,
    facts: Facts,
    clock: Clock,
    speaker: BTreeMap<String, Fact>,
    memory: BTreeMap<String, Fact>,
    visits: BTreeMap<String, u64>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            catalog: FactsCatalog {
                facts: BTreeMap::from([
                    ("player.eloquence".to_owned(), Fact::Number(30.0)),
                    ("big".to_owned(), Fact::Number(f64::MAX)),
                    ("book_read".to_owned(), Fact::Bool(false)),
                ]),
                speaker: BTreeMap::from([
                    ("disposition".to_owned(), Fact::Number(50.0)),
                    ("greeted".to_owned(), Fact::Bool(false)),
                ]),
                ..Default::default()
            },
            items: ItemCatalog::default(),
            player: Inventory::default(),
            player_equipment: EquipmentSlots::default(),
            nodes: ["mill_info".to_owned(), "mill_topic".to_owned()].into(),
            facts: Facts::default(),
            clock: Clock::default(),
            speaker: [
                ("faction".to_owned(), Fact::String("guard".into())),
                ("имя".to_owned(), Fact::String("Страж".into())),
            ]
            .into(),
            memory: BTreeMap::new(),
            visits: [("mill_info".to_owned(), 2)].into(),
        }
    }

    fn eval_context(&self) -> EvalContext<'_> {
        EvalContext {
            facts: &self.facts,
            clock: &self.clock,
            catalog: &self.catalog,
            items: &self.items,
            player: Some(&self.player),
            player_equipment: Some(&self.player_equipment),
            speaker: &self.speaker,
            memory: &self.memory,
            visits: &self.visits,
        }
    }
}

#[test]
fn precedence_literals_unicode_and_comparisons_evaluate() -> anyhow::Result<()> {
    let fixture = Fixture::new();
    let mut env = ExpressionTypes::new(&fixture.catalog, &fixture.nodes);
    for (condition, expected) in [
        ("true or false and false", true),
        ("(true or false) and false", false),
        (
            r#"not speaker.faction == "citizen" and speaker.имя == "Страж""#,
            true,
        ),
        ("(not false) != false", true),
        ("-1.0e2 < -.5 and +.2 <= 0.3", true),
        (
            "visits(\"mill_info\") == 2 and visits(\"mill_topic\") == 0",
            true,
        ),
        (
            "mem.disposition > fact(\"player.eloquence\") and not fact(\"book_read\")",
            true,
        ),
        ("fact(\"player.eloquence\") >= 40", false),
        (r#""a\n\"я" == "a\u{a}\u{22}я""#, true),
    ] {
        let expr = Expr::parse(condition)?;
        assert_eq!(
            expr.check(&mut env, Some(FactType::Bool))?,
            Some(FactType::Bool)
        );
        assert_eq!(
            expr.eval(&fixture.eval_context())?,
            Fact::Bool(expected),
            "{condition}"
        );
    }
    assert_eq!(
        env.speaker_requirements(),
        [
            ("faction".to_owned(), Some(FactType::String)),
            ("имя".to_owned(), Some(FactType::String)),
        ]
        .into(),
    );
    let literal = Expr::parse(r#""a\n\"я""#)?;
    assert_eq!(
        literal.eval(&fixture.eval_context())?,
        Fact::String("a\n\"я".into())
    );
    Ok(())
}

#[test]
fn invalid_syntax_and_non_finite_literals_are_rejected() {
    for source in [
        "",
        "not",
        "1.2.3",
        "true false",
        "true && false",
        "10 < 20 < 30",
        "5e999",
        "true == nil",
        "mem.0",
        "speaker",
        "unknown(\"x\")",
        "fact(1)",
        "fact(\"x\", \"y\")",
        "(true",
        "\"bad\\q\"",
        "\"bad",
    ] {
        assert!(
            matches!(Expr::parse(source), Err(ExpressionError::Syntax { .. })),
            "{source:?}"
        );
    }
    assert!(matches!(
        Expr::parse(&"not ".repeat(600)),
        Err(ExpressionError::Syntax { .. })
    ));
}

#[test]
fn type_errors_distinguish_unknown_names_mixed_types_and_ordering() -> anyhow::Result<()> {
    let fixture = Fixture::new();
    let mut env = ExpressionTypes::new(&fixture.catalog, &fixture.nodes);
    for (source, expected) in [
        ("mem.disposition", "expected Bool"),
        (r#"fact("unknown") == 1"#, "unknown fact"),
        ("mem.unknown == 0", "unknown speaker memory"),
        (r#"visits("unknown") > 1"#, "unknown dialogue node"),
        (r#"true == "true""#, "cannot compare Bool and String"),
        (r#""a" < "z""#, "expected Number"),
        (r#"false or "true""#, "expected Bool"),
    ] {
        let error = Expr::parse(source)?
            .check(&mut env, Some(FactType::Bool))
            .err()
            .ok_or_else(|| anyhow::anyhow!("accepted {source}"))?;
        assert!(error.to_string().contains(expected), "{source}: {error}");
    }
    Ok(())
}

#[test]
fn speaker_type_constraints_flow_across_expressions() -> anyhow::Result<()> {
    let fixture = Fixture::new();
    let mut env = ExpressionTypes::new(&fixture.catalog, &fixture.nodes);
    Expr::parse("speaker.faction == speaker.other")?.check(&mut env, Some(FactType::Bool))?;
    assert_eq!(env.speaker_requirements()["faction"], None);
    Expr::parse(r#"speaker.other == "guard""#)?.check(&mut env, Some(FactType::Bool))?;
    assert_eq!(
        env.speaker_requirements()["faction"],
        Some(FactType::String)
    );
    assert!(
        Expr::parse("speaker.faction > 10")?
            .check(&mut env, None)
            .is_err()
    );

    let speaker = [("faction".into(), FactType::Bool)].into();
    let mut strict = ExpressionTypes::new(&fixture.catalog, &fixture.nodes).with_speaker(&speaker);
    assert!(matches!(
        Expr::parse(r#"speaker.faction == "guard""#)?.check(&mut strict, None),
        Err(ExpressionError::DifferentTypes { .. }),
    ));
    assert!(matches!(
        Expr::parse("speaker.name")?.check(&mut strict, None),
        Err(ExpressionError::UnknownSpeaker(_)),
    ));
    Ok(())
}

#[test]
fn bool_evaluation_short_circuits_missing_runtime_values() -> anyhow::Result<()> {
    let fixture = Fixture::new();
    assert_eq!(
        Expr::parse("false and speaker.unset")?.eval(&fixture.eval_context())?,
        Fact::Bool(false)
    );
    assert_eq!(
        Expr::parse("true or speaker.unset")?.eval(&fixture.eval_context())?,
        Fact::Bool(true)
    );
    Ok(())
}

#[test]
fn effects_validate_targets_and_produce_only_explicit_checked_mutations() -> anyhow::Result<()> {
    let fixture = Fixture::new();
    let mut env = ExpressionTypes::new(&fixture.catalog, &fixture.nodes);
    for (source, expected) in [
        (
            r#"fact("player.eloquence") += 20"#,
            EffectAction::Fact("player.eloquence".into(), Fact::Number(50.0)),
        ),
        (
            "mem.disposition -= 10",
            EffectAction::Memory("disposition".into(), Fact::Number(40.0)),
        ),
        (
            "mem.greeted = true",
            EffectAction::Memory("greeted".into(), Fact::Bool(true)),
        ),
        (
            r#"close("mill_topic")"#,
            EffectAction::Close("mill_topic".into()),
        ),
        (r#"event("greet")"#, EffectAction::Event("greet".into())),
    ] {
        let effect = Effect::parse(source)?;
        effect.check(&mut env)?;
        assert_eq!(effect.eval(&fixture.eval_context())?, expected);
    }
    assert!(Effect::parse(r#"speaker.faction = "guard""#).is_err());
    assert!(Effect::parse(r#"event("")"#).is_err());
    assert!(
        Effect::parse(r#"close("unknown")"#)?
            .check(&mut env)
            .is_err()
    );
    assert!(Effect::parse("mem.greeted += 1")?.check(&mut env).is_err());
    assert!(matches!(
        Effect::parse(r#"fact("big") += fact("big")"#)?.eval(&fixture.eval_context()),
        Err(ExpressionError::Overflow(_)),
    ));
    assert_eq!(
        fixture.catalog.get_fact(&fixture.facts, "big")?,
        Some(&Fact::Number(f64::MAX))
    );
    Ok(())
}

#[test]
fn usage_search_includes_writes_and_rhs() -> anyhow::Result<()> {
    let effect = Effect::parse(r#"mem.disposition -= fact("player.eloquence")"#)?;
    let mut references = Vec::new();
    effect.visit_references(|reference| references.push(reference));
    assert_eq!(
        references,
        [
            Reference::Memory("disposition"),
            Reference::Fact("player.eloquence")
        ]
    );
    let expr = Expr::parse(r#"not speaker.friendly or visits("mill_info") > 0"#)?;
    references.clear();
    expr.visit_references(|reference| references.push(reference));
    assert_eq!(
        references,
        [
            Reference::Speaker("friendly"),
            Reference::Visits("mill_info")
        ]
    );
    Ok(())
}

#[test]
fn journal_effects_expose_locale_key_and_typed_status() -> anyhow::Result<()> {
    let mut fixture = Fixture::new();
    fixture.catalog.journal.insert(
        "token".into(),
        crate::JournalGroupDefinition {
            title: "journal-token-title".into(),
        },
    );
    let mut env = ExpressionTypes::new(&fixture.catalog, &fixture.nodes);
    let add = Effect::parse(r#"journal("token", "journal-token-guard")"#)?;
    add.check(&mut env)?;
    assert_eq!(add.journal_entry(), Some(("token", "journal-token-guard")));
    let mut references = Vec::new();
    add.visit_references(|reference| references.push(reference));
    assert_eq!(references, [Reference::JournalGroup("token")]);
    assert_eq!(
        add.eval(&fixture.eval_context())?,
        EffectAction::JournalAdd("token".into(), "journal-token-guard".into()),
    );
    for status in [
        JournalStatus::Active,
        JournalStatus::Done,
        JournalStatus::Failed,
    ] {
        let effect = Effect::parse(&format!(
            r#"journal_status("token", "{}")"#,
            status.as_str()
        ))?;
        effect.check(&mut env)?;
        assert_eq!(effect.journal_entry(), None);
        assert_eq!(
            effect.eval(&fixture.eval_context())?,
            EffectAction::JournalStatus("token".into(), status),
        );
    }
    Ok(())
}

#[test]
fn both_journal_effects_reject_an_unknown_group() -> anyhow::Result<()> {
    let fixture = Fixture::new();
    let mut env = ExpressionTypes::new(&fixture.catalog, &fixture.nodes);
    for source in [
        r#"journal("missing", "journal-key")"#,
        r#"journal_status("missing", "done")"#,
    ] {
        let effect = Effect::parse(source)?;
        assert!(
            matches!(effect.check(&mut env), Err(ExpressionError::UnknownJournalGroup(group)) if group == "missing")
        );
        assert!(
            matches!(effect.eval(&fixture.eval_context()), Err(ExpressionError::UnknownJournalGroup(group)) if group == "missing")
        );
    }
    Ok(())
}

#[test]
fn journal_status_error_names_the_invalid_status() {
    assert!(matches!(
        Effect::parse(r#"journal_status("token", "complete")"#),
        Err(ExpressionError::InvalidJournalStatus(status)) if status == "complete",
    ));
}

#[test]
fn journal_effects_take_exactly_two_string_literals() {
    for source in [
        r#"journal("token")"#,
        r#"journal("token", "journal-key", "extra")"#,
        r#"journal("token", speaker.reference)"#,
        r#"journal("token", "")"#,
        r#"journal_status("token" "done")"#,
        r#"journal_status("token", 2)"#,
    ] {
        assert!(
            matches!(Effect::parse(source), Err(ExpressionError::Syntax { .. })),
            "{source}"
        );
    }
}

#[test]
fn dialogue_clock_facts_are_numeric_live_and_read_only() -> anyhow::Result<()> {
    let mut fixture = Fixture::new();
    let mut env = ExpressionTypes::new(&fixture.catalog, &fixture.nodes);
    let at_night = Expr::parse(
        r#"fact("time.day") == 1 and (fact("time.hour") >= 20 or fact("time.hour") < 6) and fact("time.minute") >= 0"#,
    )?;
    at_night.check(&mut env, Some(FactType::Bool))?;
    assert_eq!(at_night.eval(&fixture.eval_context())?, Fact::Bool(false));
    fixture.clock.advance(12.5)?;
    assert_eq!(at_night.eval(&fixture.eval_context())?, Fact::Bool(true));
    assert!(
        Expr::parse(r#"fact("time.hour") == "20""#)?
            .check(&mut env, Some(FactType::Bool))
            .is_err()
    );
    let write = Effect::parse(r#"fact("time.hour") += 1"#)?;
    assert!(matches!(
        write.check(&mut env),
        Err(ExpressionError::Facts(FactsError::ReadOnlyClockFact(_)))
    ));
    assert!(matches!(
        write.eval(&fixture.eval_context()),
        Err(ExpressionError::Facts(FactsError::ReadOnlyClockFact(_)))
    ));
    Ok(())
}

#[test]
fn item_lookup_and_effects_use_known_ids_and_checked_counts() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join("items"))?;
    std::fs::write(
        root.path().join("items/log.item.ron"),
        r#"(name: "log-name", description: "log-description", icon: "items/log.png", world: "prefabs/log.prefab.ron", stack: 4)"#,
    )?;
    let mut fixture = Fixture::new();
    fixture.items = ItemCatalog::read(root.path())?;
    fixture.player.add("log", 3, None, 4)?;

    let mut types =
        ExpressionTypes::new(&fixture.catalog, &fixture.nodes).with_items(&fixture.items);
    let has_logs = Expr::parse(r#"item("log") == 3 and item("log") < fact("player.eloquence")"#)?;
    assert_eq!(
        has_logs.check(&mut types, Some(FactType::Bool))?,
        Some(FactType::Bool)
    );
    assert_eq!(has_logs.eval(&fixture.eval_context())?, Fact::Bool(true));

    let give = Effect::parse(r#"give_item("log", fact("player.eloquence"))"#)?;
    assert!(give.check(&mut types).is_ok());
    assert_eq!(
        give.eval(&fixture.eval_context())?,
        EffectAction::GiveItem("log".into(), 30)
    );
    let take = Effect::parse(r#"take_item("log", item("log"))"#)?;
    assert!(take.check(&mut types).is_ok());
    assert_eq!(
        take.eval(&fixture.eval_context())?,
        EffectAction::TakeItem("log".into(), 3)
    );
    let mut references = Vec::new();
    take.visit_references(|reference| references.push(reference));
    assert_eq!(references, [Reference::Item("log"), Reference::Item("log")]);

    let unknown = Expr::parse(r#"item("missing") > 0"#)?;
    assert!(matches!(
        unknown.check(&mut types, None),
        Err(ExpressionError::UnknownItem(id)) if id == "missing"
    ));
    assert!(matches!(
        Effect::parse(r#"give_item("missing", 1)"#)?.check(&mut types),
        Err(ExpressionError::UnknownItem(id)) if id == "missing"
    ));
    for source in [
        r#"give_item("log", 0)"#,
        r#"give_item("log", -1)"#,
        r#"give_item("log", 1.5)"#,
        r#"give_item("log", 4294967296)"#,
    ] {
        assert!(
            matches!(
                Effect::parse(source)?.check(&mut types),
                Err(ExpressionError::InvalidItemCount)
            ),
            "{source}"
        );
    }
    let dynamic = Effect::parse(r#"take_item("log", fact("big"))"#)?;
    assert!(dynamic.check(&mut types).is_ok());
    assert!(matches!(
        dynamic.eval(&fixture.eval_context()),
        Err(ExpressionError::InvalidItemCount)
    ));
    assert!(Effect::parse(r#"item("log") = 0"#).is_err());
    assert!(
        Effect::parse(r#"take_item("log", true)"#)?
            .check(&mut types)
            .is_err()
    );
    Ok(())
}

#[test]
fn equipped_is_a_boolean_lookup_not_an_inventory_count() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join("items"))?;
    std::fs::write(
        root.path().join("items/hat.item.ron"),
        r#"(name: "hat-name", description: "hat-description", icon: "items/hat.png", world: "prefabs/hat.prefab.ron", stack: 2)"#,
    )?;
    let mut fixture = Fixture::new();
    fixture.items = ItemCatalog::read(root.path())?;
    fixture.player.add("hat", 1, None, 2)?;
    let condition = Expr::parse(r#"equipped("hat")"#)?;
    assert_eq!(condition.eval(&fixture.eval_context())?, Fact::Bool(false));
    fixture.player_equipment.insert(
        "head".into(),
        engine_scene::EquippedItem {
            id: "hat".into(),
            state: None,
        },
    );
    assert_eq!(condition.eval(&fixture.eval_context())?, Fact::Bool(true));

    let mut types =
        ExpressionTypes::new(&fixture.catalog, &fixture.nodes).with_items(&fixture.items);
    assert_eq!(condition.check(&mut types, None)?, Some(FactType::Bool));
    assert_eq!(condition.as_reference(), Some(Reference::Item("hat")));
    assert!(matches!(
        Expr::parse(r#"equipped("missing")"#)?.check(&mut types, None),
        Err(ExpressionError::UnknownItem(id)) if id == "missing"
    ));
    assert!(matches!(
        Expr::parse(r#"equipped("hat") > 0"#)?.check(&mut types, None),
        Err(ExpressionError::Expected { .. })
    ));
    Ok(())
}
