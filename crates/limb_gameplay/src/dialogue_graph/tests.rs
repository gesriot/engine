use anyhow::{Context, Result};

use super::*;

fn say(next: SayNext) -> DialogueNode {
    DialogueNode::Say {
        text: None,
        args: BTreeMap::new(),
        effects: Vec::new(),
        next,
    }
}

fn choice(id: &str, target: &str) -> Choice {
    Choice {
        id: id.into(),
        text: "dialogue-choice".into(),
        args: BTreeMap::new(),
        condition: None,
        effects: Vec::new(),
        target: target.into(),
    }
}

fn branch(condition: &str) -> DialogueGraph {
    let mut graph = DialogueGraph::default();
    graph.nodes.insert(
        "start".into(),
        DialogueNode::Branch {
            cases: vec![BranchCase {
                condition: condition.into(),
                target: "end".into(),
            }],
            otherwise: "end".into(),
        },
    );
    graph
}

fn assert_problem(
    graph: &DialogueGraph,
    kind: DialogueProblemKind,
    node: Option<&str>,
    field: &str,
) -> Result<()> {
    let problems = graph
        .compile(&FactsCatalog::default(), None, false)
        .expect_err("invalid graph is rejected");
    assert!(
        problems.iter().any(|problem| {
            problem.kind == kind && problem.node.as_deref() == node && problem.field == field
        }),
        "expected {kind:?} for {node:?}.{field}; got {problems:?}"
    );
    Ok(())
}

#[test]
fn bad_ron_reports_source_line() {
    let error = DialogueGraph::parse("(\n  version: 1,\n  start: )").unwrap_err();
    assert!(matches!(
        error,
        DialogueFileError::Parse(error) if error.span.start.line == 3
    ));
}

#[test]
fn duplicate_node_ids_are_not_silently_overwritten() {
    let error = DialogueGraph::parse(
        r#"(version: 1, start: "start", nodes: {"start": Say(next: End), "start": Say(next: End)})"#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("duplicate dialogue node ID"));
}

#[test]
fn rejects_an_unknown_start() -> Result<()> {
    let graph = DialogueGraph {
        start: "unknown".into(),
        ..DialogueGraph::default()
    };
    assert_problem(&graph, DialogueProblemKind::UnknownStart, None, "start")
}

#[test]
fn rejects_an_unknown_target() -> Result<()> {
    let graph = DialogueGraph {
        nodes: BTreeMap::from([("start".into(), say(SayNext::Next("gone".into())))]),
        ..DialogueGraph::default()
    };
    assert_problem(
        &graph,
        DialogueProblemKind::UnknownTarget,
        Some("start"),
        "next",
    )
}

#[test]
fn rejects_duplicate_choice_ids_per_node() -> Result<()> {
    let graph = DialogueGraph {
        nodes: BTreeMap::from([(
            "start".into(),
            say(SayNext::Choices(vec![
                choice("a", "end"),
                choice("a", "end"),
            ])),
        )]),
        ..DialogueGraph::default()
    };
    assert_problem(
        &graph,
        DialogueProblemKind::DuplicateChoice,
        Some("start"),
        "choices[a].id",
    )
}

#[test]
fn rejects_unreachable_nodes() -> Result<()> {
    let mut graph = DialogueGraph::default();
    graph.nodes.insert("island".into(), say(SayNext::End));
    assert_problem(
        &graph,
        DialogueProblemKind::Unreachable,
        Some("island"),
        "node",
    )
}

#[test]
fn rejects_silent_cycles_with_branch_and_check() {
    let mut graph = DialogueGraph::default();
    graph.nodes.insert(
        "start".into(),
        DialogueNode::Branch {
            cases: vec![],
            otherwise: "check".into(),
        },
    );
    graph.nodes.insert(
        "check".into(),
        DialogueNode::Check {
            name: "test".into(),
            difficulty: 4.0,
            success: "start".into(),
            failure: "end".into(),
        },
    );
    let problems = graph
        .compile(&FactsCatalog::default(), None, true)
        .unwrap_err();
    assert!(problems.iter().any(|problem| {
        problem.kind == DialogueProblemKind::SilentCycle
            && problem.node.is_some()
            && problem.field == "transition"
    }));
}

#[test]
fn rejects_visits_of_unknown_node() -> Result<()> {
    assert_problem(
        &branch(r#"visits("gone") > 0"#),
        DialogueProblemKind::Expression,
        Some("start"),
        "cases[0].condition",
    )
}

#[test]
fn rejects_close_of_unknown_node() -> Result<()> {
    let mut graph = DialogueGraph::default();
    let Some(DialogueNode::Say { effects, .. }) = graph.nodes.get_mut("start") else {
        unreachable!("the default starts at a Say")
    };
    effects.push(r#"close("gone")"#.into());
    assert_problem(
        &graph,
        DialogueProblemKind::Expression,
        Some("start"),
        "effects[0]",
    )
}

#[test]
fn rejects_unknown_fact() -> Result<()> {
    assert_problem(
        &branch(r#"fact("unknown") == 3"#),
        DialogueProblemKind::Expression,
        Some("start"),
        "cases[0].condition",
    )
}

#[test]
fn rejects_unknown_memory() -> Result<()> {
    assert_problem(
        &branch("mem.unknown == 3"),
        DialogueProblemKind::Expression,
        Some("start"),
        "cases[0].condition",
    )
}

#[test]
fn rejects_a_number_as_condition() -> Result<()> {
    assert_problem(
        &branch("42"),
        DialogueProblemKind::Expression,
        Some("start"),
        "cases[0].condition",
    )
}

#[test]
fn rejects_order_comparison_on_strings() -> Result<()> {
    assert_problem(
        &branch(r#""abc" < "xyz""#),
        DialogueProblemKind::Expression,
        Some("start"),
        "cases[0].condition",
    )
}

#[test]
fn rejects_equality_of_different_types() -> Result<()> {
    assert_problem(
        &branch("1 == true"),
        DialogueProblemKind::Expression,
        Some("start"),
        "cases[0].condition",
    )
}

#[test]
fn check_requires_project_rules() -> Result<()> {
    let graph = DialogueGraph {
        nodes: BTreeMap::from([(
            "start".into(),
            DialogueNode::Check {
                name: "test".into(),
                difficulty: 1.0,
                success: "end".into(),
                failure: "end".into(),
            },
        )]),
        ..DialogueGraph::default()
    };
    assert_problem(
        &graph,
        DialogueProblemKind::MissingRules,
        Some("start"),
        "check",
    )
}

#[test]
fn missing_localization_is_reported_by_language_node_and_field() {
    let graph = DialogueGraph {
        nodes: BTreeMap::from([(
            "start".into(),
            DialogueNode::Say {
                text: Some("dialogue-line".into()),
                args: BTreeMap::new(),
                effects: Vec::new(),
                next: SayNext::Choices(vec![choice("a", "end")]),
            },
        )]),
        ..DialogueGraph::default()
    };
    assert!(graph.localization_problems("en", |_| true).is_empty());
    let errors = graph.localization_problems("ru", |key| key == "dialogue-line");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].kind, DialogueProblemKind::Localization);
    assert_eq!(errors[0].node.as_deref(), Some("start"));
    assert_eq!(errors[0].field, "choices[a].text");
    assert!(errors[0].message.contains("ru"));
    assert!(errors[0].message.contains("dialogue-choice"));
}

#[test]
fn speaker_properties_checked_at_the_exact_reference() -> Result<()> {
    let graph = branch(r#"speaker.faction == "guard""#);
    let catalog = FactsCatalog::default();
    let compiled = graph.compile(&catalog, None, false).unwrap();
    assert_eq!(
        compiled.speaker_requirements.get("faction"),
        Some(&Some(FactType::String))
    );
    for speaker in [
        BTreeMap::new(),
        BTreeMap::from([("faction".into(), FactType::Number)]),
    ] {
        let problems = graph.compile(&catalog, Some(&speaker), false).unwrap_err();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].field, "cases[0].condition");
        assert_eq!(problems[0].node.as_deref(), Some("start"));
    }
    let speaker = BTreeMap::from([("faction".into(), FactType::String)]);
    assert!(graph.compile(&catalog, Some(&speaker), false).is_ok());
    Ok(())
}

#[test]
fn stable_round_trip_allows_cycles_through_say_hub() -> Result<()> {
    let text = r#"
        (
            version: 1,
            start: "hub",
            nodes: {
                "other": Branch(cases: [(condition: "visits(\"hub\") > 0", target: "end")], otherwise: "hub"),
                "hub": Say(text: Some("hub"), args: {"n": "visits(\"hub\")"}, next: Choices([
                    (id: "a", text: "a", target: "other"),
                    (id: "b", text: "b", target: "end"),
                ])),
            },
            positions: {"hub": (-10.0, 20.25), "other": (500.5, 0.0)},
        )
        "#;
    let graph = DialogueGraph::parse(text)?;
    let encoded = graph.to_ron()?;
    assert_eq!(DialogueGraph::parse(&encoded)?, graph);
    graph
        .compile(&FactsCatalog::default(), None, false)
        .unwrap();
    assert!(encoded.find("\"hub\": Say") < encoded.find("\"other\": Branch"));
    assert_eq!(DialogueGraph::parse(&encoded)?.to_ron()?, encoded);
    let mut keys = Vec::new();
    graph.visit_locale_keys(|node, key| keys.push((node.to_owned(), key.to_owned())));
    assert_eq!(keys.len(), 3);
    Ok(())
}

#[test]
fn records_literal_fact_and_memory_references_not_string_occurrences() -> Result<()> {
    let mut graph = DialogueGraph::default();
    let Some(DialogueNode::Say {
        text,
        args,
        effects,
        ..
    }) = graph.nodes.get_mut("start")
    else {
        unreachable!("the default starts at a Say")
    };
    *text = Some("mem.x".into());
    args.insert("memory".into(), "mem.x".into());
    args.insert("not-ref".into(), r#""mem.x""#.into());
    args.insert("broken".into(), "(".into());
    effects.push(r#"fact("score") = mem.x"#.into());
    let uses = graph.usages(DialogueUsage::Fact, "score");
    assert_eq!(uses.len(), 1);
    assert_eq!(uses[0].field, "effects[0]");
    let uses = graph.usages(DialogueUsage::Memory, "x");
    assert_eq!(
        uses.iter()
            .map(|site| site.field.as_str())
            .collect::<Vec<_>>(),
        ["args.memory", "effects[0]"]
    );
    Ok(())
}

#[test]
fn unknown_graph_version_is_rejected() -> Result<()> {
    let graph = DialogueGraph {
        version: 2,
        ..DialogueGraph::default()
    };
    assert_problem(&graph, DialogueProblemKind::Version, None, "version")
}

#[test]
fn source_io_error_keeps_path_and_cause() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let missing = temp.path().join("missing.dialogue.ron");
    let error = DialogueGraph::read(&missing).unwrap_err();
    match error {
        DialogueFileError::Read { path, source } => {
            assert_eq!(path, missing);
            assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        }
        other => anyhow::bail!("unexpected read error: {other}"),
    }
    Ok(())
}

#[test]
fn known_speaker_props_with_cross_field_equality_are_checked() -> Result<()> {
    let graph = branch("speaker.left == speaker.right");
    let catalog = FactsCatalog::default();
    let any = graph
        .compile(&catalog, None, false)
        .ok()
        .context("infer speaker references")?;
    assert_eq!(any.speaker_requirements.get("left"), Some(&None));
    assert_eq!(any.speaker_requirements.get("right"), Some(&None));
    let mismatched = BTreeMap::from([
        ("left".into(), FactType::Bool),
        ("right".into(), FactType::String),
    ]);
    assert!(graph.compile(&catalog, Some(&mismatched), false).is_err());
    Ok(())
}

#[test]
fn journal_entry_keys_are_reported_by_language_at_the_exact_effect() {
    let graph = DialogueGraph {
        nodes: BTreeMap::from([(
            "start".into(),
            DialogueNode::Say {
                text: Some("dialogue-line".into()),
                args: BTreeMap::new(),
                effects: vec![
                    r#"journal_status("mill", "active")"#.into(),
                    r#"journal("mill", "mill-say-entry")"#.into(),
                    r#"event("not-a-localization-key")"#.into(),
                ],
                next: SayNext::Choices(vec![Choice {
                    effects: vec![r#"journal("mill", "mill-choice-entry")"#.into()],
                    ..choice("a", "end")
                }]),
            },
        )]),
        ..DialogueGraph::default()
    };

    let mut keys = Vec::new();
    graph.visit_locale_keys(|node, key| keys.push((node.to_owned(), key.to_owned())));
    assert_eq!(
        keys,
        [
            ("start".into(), "dialogue-line".into()),
            ("start".into(), "dialogue-choice".into()),
            ("start".into(), "mill-say-entry".into()),
            ("start".into(), "mill-choice-entry".into()),
        ]
    );

    for (language, missing, field) in [
        ("ru", "mill-say-entry", "effects[1]"),
        ("en", "mill-choice-entry", "choices[a].effects[0]"),
    ] {
        assert_eq!(
            graph.localization_problems(language, |key| key != missing),
            [DialogueProblem {
                node: Some("start".into()),
                field: field.into(),
                message: format!("{language}: missing localization key {missing:?}"),
                kind: DialogueProblemKind::Localization,
            }]
        );
    }
    assert!(graph.localization_problems("fi", |_| true).is_empty());
}
