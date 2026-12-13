use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::PathBuf,
};

use crate::document_files::{contained_file, write_set};
use anyhow::{Context, Result, bail, ensure};
use engine_assets::AssetPath;
use engine_gameplay::DialogueGraph;
use engine_project::Project;
use fluent_syntax::{ast, parser, serializer};

pub(super) type Translations = BTreeMap<String, BTreeMap<String, String>>;

pub(crate) fn is_dialogue(address: &AssetPath) -> bool {
    relative(address).is_ok()
}

fn relative(address: &AssetPath) -> Result<PathBuf> {
    let path = address.to_string();
    ensure!(
        !address.is_builtin() && !path.contains(['#', ':']),
        "use a relative dialogue path without a sub-asset label"
    );
    let relative = PathBuf::from(path);
    ensure!(
        relative
            .file_name()
            .and_then(|part| part.to_str())
            .and_then(|name| name.strip_suffix(".dialogue.ron"))
            .is_some_and(|stem| !stem.is_empty()),
        "dialogue files must end in .dialogue.ron"
    );
    Ok(relative)
}

pub(super) fn dialogue_file(
    project: &Project,
    address: &AssetPath,
    create: bool,
) -> Result<PathBuf> {
    contained_file(project.assets_root(), &relative(address)?, create)
}

pub(super) fn open(
    project: &Project,
    address: &AssetPath,
) -> Result<(DialogueGraph, Translations)> {
    let source = dialogue_file(project, address, false)?;
    let graph = DialogueGraph::read(&source)?;
    let mut translations = BTreeMap::new();
    for lang in project.languages() {
        let lang = lang.to_string();
        let loc = locale_file(project, address, &lang, false)?;
        let translated = match fs::read_to_string(&loc) {
            Ok(raw) => parse_ftl(&raw).with_context(|| format!("reading {}", loc.display()))?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => return Err(err).with_context(|| format!("reading {}", loc.display())),
        };
        translations.insert(lang, translated);
    }
    Ok((graph, translations))
}

/// Encode the full relative path, not only the basename: two dialogues named
/// market in different asset subfolders must not share translation keys.
fn scoped_id(address: &AssetPath) -> String {
    let path = address.to_string();
    let stem = path.strip_suffix(".dialogue.ron").unwrap_or(&path);
    if let Some(simple) = stem.strip_prefix("dialogues/")
        && simple
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return simple.to_owned();
    }
    format!("asset-{}", escape_id(stem))
}

fn escape_id(name: &str) -> String {
    let mut out = String::new();
    use std::fmt::Write as _;
    for byte in name.bytes() {
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
            out.push(byte.into());
        } else {
            // Escaping '-' itself makes the encoding injective, including
            // Unicode, case differences, and the two directory separators.
            let _ = write!(out, "-{byte:02x}");
        }
    }
    out
}

pub(super) fn line_key(address: &AssetPath, node: &str) -> String {
    format!("dialogue-{}-say-{}", scoped_id(address), escape_id(node))
}

pub(super) fn choice_key(address: &AssetPath, node: &str, choice: &str) -> String {
    format!(
        "dialogue-{}-choice-{}_{}",
        scoped_id(address),
        escape_id(node),
        escape_id(choice),
    )
}

fn locale_file(
    project: &Project,
    address: &AssetPath,
    lang: &str,
    create: bool,
) -> Result<PathBuf> {
    contained_file(
        project.root(),
        &PathBuf::from("locales")
            .join(lang)
            .join(format!("dialogue-{}.ftl", scoped_id(address))),
        create,
    )
}

pub(super) fn save(
    project: &Project,
    address: &AssetPath,
    graph: &DialogueGraph,
    translations: &Translations,
    is_new: bool,
) -> Result<()> {
    // Encode and validate everything before touching any existing file.
    let mut outputs = Vec::new();
    let mut keys = BTreeSet::new();
    graph.visit_locale_keys(|_, key| {
        keys.insert(key.to_owned());
    });
    for lang in project.languages() {
        let lang = lang.to_string();
        let mut values = translations.get(&lang).cloned().unwrap_or_default();
        values.retain(|key, _| keys.contains(key));
        let source = format_ftl(&values);
        parse_ftl(&source).with_context(|| format!("invalid {lang} dialogue text"))?;
        outputs.push((
            locale_file(project, address, &lang, true)?,
            source.into_bytes(),
        ));
    }
    // A watcher only sees the published graph once its locale files exist.
    outputs.push((
        dialogue_file(project, address, true)?,
        graph.to_ron()?.into_bytes(),
    ));
    if is_new {
        for (path, _) in &outputs {
            ensure!(
                !path.exists(),
                "a dialogue or locale file already exists at {}",
                path.display()
            );
        }
    }
    write_set(outputs)
}

fn parse_ftl(source: &str) -> Result<BTreeMap<String, String>> {
    let source = source.replace("\r\n", "\n");
    let ast = parser::parse_runtime(source.as_str()).map_err(|(_, problems)| {
        let lines = problems
            .iter()
            .map(|error| {
                let at = error.pos.start.min(source.len());
                let line = source.as_bytes()[..at]
                    .iter()
                    .filter(|&&c| c == b'\n')
                    .count()
                    + 1;
                format!("line {line}: {}", error.kind)
            })
            .collect::<Vec<_>>()
            .join("; ");
        anyhow::anyhow!("{lines}")
    })?;
    let mut texts = BTreeMap::new();
    for entry in ast.body {
        let ast::Entry::Message(message) = &entry else {
            bail!("managed dialogue FTL accepts message values only");
        };
        let key = message.id.name;
        ensure!(
            message.attributes.is_empty() && message.value.is_some(),
            "expected one message value without attributes for {key}"
        );
        // Use Fluent's canonical pattern writer so a nested selector, term
        // reference, or placeable stays valid when edited as plain FTL text.
        let rendered = serializer::serialize(&ast::Resource { body: vec![entry] });
        let pattern = rendered
            .strip_prefix(key)
            .and_then(|text| text.strip_prefix(" ="))
            .context("missing message header in normalized FTL")?
            .trim_end_matches('\n');
        let pattern = if let Some(lines) = pattern.strip_prefix('\n') {
            lines
                .lines()
                .map(|line| line.strip_prefix("    ").unwrap_or(line))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            pattern.trim_start_matches(' ').to_owned()
        };
        ensure!(
            texts.insert(key.to_owned(), pattern).is_none(),
            "duplicate Fluent key {key}"
        );
    }
    Ok(texts)
}

fn format_ftl(values: &BTreeMap<String, String>) -> String {
    let mut result = String::from("## Managed by the dialogue editor.\n\n");
    use std::fmt::Write as _;
    for (key, text) in values.iter().filter(|(_, text)| !text.trim().is_empty()) {
        if text.contains('\n') {
            let _ = writeln!(result, "{key} =");
            for line in text.lines() {
                if line.is_empty() {
                    result.push('\n');
                } else {
                    let _ = writeln!(result, "    {line}");
                }
            }
        } else {
            let _ = writeln!(result, "{key} = {text}");
        }
        result.push('\n');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_gameplay::{DialogueNode, SayNext};

    #[test]
    fn stable_generated_keys_match_path_and_ids_without_directory_collisions() -> Result<()> {
        let plain: AssetPath = "dialogues/townsfolk.dialogue.ron".parse()?;
        let nested: AssetPath = "dialogues/other/townsfolk.dialogue.ron".parse()?;
        assert_eq!(line_key(&plain, "hub"), "dialogue-townsfolk-say-hub");
        assert_eq!(
            choice_key(&plain, "hub", "talk"),
            "dialogue-townsfolk-choice-hub_talk"
        );
        assert_ne!(line_key(&plain, "hub"), line_key(&nested, "hub"));
        Ok(())
    }

    #[test]
    fn multilingual_roundtrip_reads_manual_patterns_then_writes_deterministically() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path(), "Dialogue Test", None)?;
        let address: AssetPath = "dialogues/test.dialogue.ron".parse()?;
        let key = line_key(&address, "hub");
        let graph = DialogueGraph {
            version: 1,
            start: "hub".into(),
            nodes: [(
                "hub".into(),
                DialogueNode::Say {
                    text: Some(key.clone()),
                    args: [("name".into(), "\"Anna\"".into())].into(),
                    effects: Vec::new(),
                    next: SayNext::End,
                },
            )]
            .into(),
            positions: [("hub".into(), [28.0, 100.0])].into(),
        };
        for (language, text) in [
            ("en", "Hello, { $name }.\nAnother line."),
            ("ru", "Привет, { $name }.\nВторая строка."),
        ] {
            let path = locale_file(&project, &address, language, true)?;
            fs::write(
                path,
                format!(
                    "# A manual edit\n{key} =\n    {}\n",
                    text.replace('\n', "\n    ")
                ),
            )?;
        }
        fs::write(dialogue_file(&project, &address, true)?, graph.to_ron()?)?;
        let (mut loaded, mut translations) = open(&project, &address)?;
        assert_eq!(loaded, graph);
        assert_eq!(
            translations["ru"][&key],
            "Привет, { $name }.\nВторая строка."
        );
        loaded.positions.insert("hub".into(), [90.0, 40.0]);
        translations.get_mut("en").context("en")?.insert(
            key.clone(),
            "Updated { $name }.\nKeep the second line.".into(),
        );
        save(&project, &address, &loaded, &translations, false)?;
        // A removed choice must not leave an orphan translation that would
        // still fail the project-wide missing-language check.
        let mut with_orphan = translations.clone();
        with_orphan
            .get_mut("en")
            .context("en")?
            .insert("removed-choice".into(), "Gone".into());
        save(&project, &address, &loaded, &with_orphan, false)?;
        assert!(
            !fs::read_to_string(locale_file(&project, &address, "en", false)?)?
                .contains("removed-choice")
        );
        let before = locale_file(&project, &address, "ru", false)?;
        let contents = fs::read(&before)?;
        let (reopened, texts) = open(&project, &address)?;
        assert_eq!(reopened, loaded);
        assert_eq!(texts, translations);
        save(&project, &address, &loaded, &texts, false)?;
        assert_eq!(fs::read(before)?, contents);
        let ron_before = loaded.to_ron()?;
        let mut invalid = texts;
        invalid.get_mut("ru").context("ru")?.insert(key, "{".into());
        assert!(save(&project, &address, &loaded, &invalid, false).is_err());
        assert_eq!(
            fs::read_to_string(dialogue_file(&project, &address, false)?)?,
            ron_before
        );
        assert_eq!(open(&project, &address)?.1, translations);
        Ok(())
    }
    #[test]
    fn nested_fluent_patterns_survive_editor_text_roundtrip() -> Result<()> {
        let raw = "test =
    Welcome, { $name }.
    { $n ->
        [one] One.
       *[other] Many.
    }
";
        let translations = parse_ftl(raw)?;
        assert!(translations["test"].contains("{ $name }"));
        assert!(translations["test"].contains("*[other]"));
        let normalized = format_ftl(&translations);
        assert_eq!(parse_ftl(&normalized)?, translations);
        Ok(())
    }
}
