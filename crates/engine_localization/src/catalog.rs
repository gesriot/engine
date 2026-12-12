use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use fluent_syntax::ast::{
    CallArguments, Entry, Expression, InlineExpression, Pattern, PatternElement,
};
use thiserror::Error;
use ttf_parser::Face;
use unic_langid::LanguageIdentifier;

use crate::{ProjectUiReport, canonical_within, load_theme, theme::font_faces};

const RELOAD_INTERVAL: Duration = Duration::from_millis(250);

pub type LocArgs = BTreeMap<String, LocValue>;

#[derive(Clone, Debug, PartialEq)]
pub enum LocValue {
    Text(String),
    Number(f64),
}

#[derive(Debug, Error)]
pub enum LocalizationError {
    #[error("language {0:?} is not declared in project.ron")]
    UndeclaredLanguage(String),
}

type Bundle = FluentBundle<FluentResource>;
type LocaleFiles = BTreeMap<LanguageIdentifier, BTreeMap<PathBuf, String>>;

#[derive(Debug, Default, PartialEq, Eq)]
struct Sources {
    files: LocaleFiles,
    failures: Vec<String>,
}

struct Catalogs {
    bundles: BTreeMap<LanguageIdentifier, Bundle>,
    messages: BTreeMap<LanguageIdentifier, BTreeSet<String>>,
    /// Distinct scalar values, retaining one source file for diagnostics.
    glyphs: BTreeMap<LanguageIdentifier, BTreeMap<char, PathBuf>>,
    errors: ProjectUiReport,
}

pub struct Localization {
    root: PathBuf,
    languages: Vec<LanguageIdentifier>,
    language: LanguageIdentifier,
    sources: Sources,
    bundles: BTreeMap<LanguageIdentifier, Bundle>,
    warned_keys: BTreeSet<String>,
    next_scan: Instant,
}

/// Keys with values in each declared language. Includes `message.attribute`
/// references and uses the same parser as the game's live localization.
pub fn project_message_keys(
    root: &Path,
    languages: &[LanguageIdentifier],
) -> BTreeMap<LanguageIdentifier, BTreeSet<String>> {
    Catalogs::compile(&Sources::read(root, languages)).messages
}

impl Localization {
    pub fn load(
        root: &Path,
        languages: &[LanguageIdentifier],
        default: &LanguageIdentifier,
    ) -> (Self, ProjectUiReport) {
        let sources = Sources::read(root, languages);
        let catalogs = Catalogs::compile(&sources);
        let (_, fonts, theme_report) = load_theme(root);
        let mut report = catalogs.check(&font_faces(&fonts));
        report.extend(catalogs.errors);
        report.extend(theme_report);
        (
            Self {
                root: root.to_owned(),
                languages: languages.to_vec(),
                language: default.clone(),
                sources,
                bundles: catalogs.bundles,
                warned_keys: BTreeSet::new(),
                next_scan: Instant::now() + RELOAD_INTERVAL,
            },
            report,
        )
    }

    pub fn current_language(&self) -> &LanguageIdentifier {
        &self.language
    }

    pub fn set_language(&mut self, tag: &str) -> Result<(), LocalizationError> {
        let language = tag
            .parse::<LanguageIdentifier>()
            .ok()
            .filter(|language| self.languages.contains(language))
            .ok_or_else(|| LocalizationError::UndeclaredLanguage(tag.to_owned()))?;
        self.language = language;
        Ok(())
    }

    pub fn title(&mut self, project_name: &str) -> String {
        self.format("game-title", None)
            .unwrap_or_else(|| project_name.to_owned())
    }

    pub fn translate(&mut self, key: &str, args: &LocArgs) -> String {
        self.message(key, args).unwrap_or_else(|| {
            if self.warned_keys.insert(key.to_owned()) {
                tracing::warn!(key, language = %self.language, "Missing or invalid Fluent message");
            }
            format!("⟦{key}⟧")
        })
    }
    /// Look up a localized pattern without emitting missing-key warnings.
    /// Editor state inspectors use it to inspect records without changing VM state.
    pub fn message(&self, key: &str, args: &LocArgs) -> Option<String> {
        let mut fluent_args = FluentArgs::with_capacity(args.len());
        for (name, arg) in args {
            match arg {
                LocValue::Text(text) => fluent_args.set(name.as_str(), text.as_str()),
                LocValue::Number(number) => fluent_args.set(name.as_str(), *number),
            }
        }
        self.format(key, Some(&fluent_args))
    }

    fn format(&self, key: &str, args: Option<&FluentArgs<'_>>) -> Option<String> {
        let bundle = self.bundles.get(&self.language)?;
        let (key, attribute) = key
            .split_once('.')
            .map_or((key, None), |(id, attr)| (id, Some(attr)));
        let message = bundle.get_message(key)?;
        let pattern = match attribute {
            Some(attr) => message.get_attribute(attr)?.value(),
            None => message.value()?,
        };
        let mut errors = Vec::new();
        let result = bundle.format_pattern(pattern, args, &mut errors);
        if errors.is_empty() {
            Some(result.into_owned())
        } else {
            None
        }
    }

    /// Called before script/UI execution at a frame boundary. Re-read small
    /// FTL files at a bounded cadence, not on every frame: this also observes
    /// atomic rename, newly-created folders and same-size edits without
    /// requiring a platform-specific watcher or extra worker.
    pub fn poll_reload(&mut self) -> bool {
        let now = Instant::now();
        if now >= self.next_scan {
            self.next_scan = now + RELOAD_INTERVAL;
            self.reload()
        } else {
            false
        }
    }

    fn reload(&mut self) -> bool {
        let sources = Sources::read(&self.root, &self.languages);
        if sources == self.sources {
            return false;
        }
        // Remember the attempted version so one broken file doesn't log a
        // warning four times a second. Keep the last working bundles intact.
        self.sources = sources;
        let catalogs = Catalogs::compile(&self.sources);
        if !catalogs.errors.is_ok() {
            for diagnostic in catalogs.errors.diagnostics() {
                tracing::warn!(%diagnostic, "Fluent reload rejected; previous translations retained");
            }
            return false;
        }
        self.bundles = catalogs.bundles;
        true
    }
}

impl Sources {
    fn read(root: &Path, languages: &[LanguageIdentifier]) -> Self {
        let mut sources = Self::default();
        for language in languages {
            let files = sources.files.entry(language.clone()).or_default();
            let directory = root.join("locales").join(language.to_string());
            let entries = match canonical_within(root, &directory).and_then(fs::read_dir) {
                Ok(entries) => entries,
                Err(error) => {
                    sources
                        .failures
                        .push(format!("{}: {error}", directory.display()));
                    continue;
                }
            };
            let mut had_ftl = false;
            for result in entries {
                let entry = match result {
                    Ok(entry) => entry,
                    Err(error) => {
                        sources
                            .failures
                            .push(format!("{}: {error}", directory.display()));
                        continue;
                    }
                };
                let path = directory.join(entry.file_name());
                if !path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("ftl"))
                {
                    continue;
                }
                had_ftl = true;
                let result = canonical_within(root, &path).and_then(read_regular_text);
                match result {
                    Ok(text) => {
                        files.insert(path, text);
                    }
                    Err(error) => sources
                        .failures
                        .push(format!("{}: {error}", path.display())),
                }
            }
            if !had_ftl {
                sources
                    .failures
                    .push(format!("{}: no Fluent .ftl files", directory.display()));
            }
        }
        sources.failures.sort_unstable();
        sources
    }
}

fn read_regular_text(path: PathBuf) -> io::Result<String> {
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    fs::read_to_string(path)
}

impl Catalogs {
    fn compile(sources: &Sources) -> Self {
        let mut result = Self {
            bundles: BTreeMap::new(),
            messages: BTreeMap::new(),
            glyphs: BTreeMap::new(),
            errors: ProjectUiReport::default(),
        };
        for failure in &sources.failures {
            result.errors.error(failure.clone());
        }
        for (language, files) in &sources.files {
            let mut bundle = Bundle::new_concurrent(vec![language.clone()]);
            bundle.set_use_isolating(false);
            let messages = result.messages.entry(language.clone()).or_default();
            let glyphs = result.glyphs.entry(language.clone()).or_default();
            for (path, text) in files {
                let resource = match FluentResource::try_new(text.clone()) {
                    Ok(resource) => resource,
                    Err((_, errors)) => {
                        for error in errors {
                            let line = text
                                .bytes()
                                .take(error.pos.start)
                                .filter(|&byte| byte == b'\n')
                                .count()
                                + 1;
                            result.errors.error(format!(
                                "{}:{line}: {}",
                                path.display(),
                                error.kind
                            ));
                        }
                        continue;
                    }
                };
                for entry in resource.entries() {
                    let (id, value, attributes) = match entry {
                        Entry::Message(message) => (
                            Some(message.id.name),
                            message.value.as_ref(),
                            &message.attributes,
                        ),
                        Entry::Term(term) => (None, Some(&term.value), &term.attributes),
                        _ => continue,
                    };
                    let mut add_text = |text: &str| {
                        for ch in text.chars().filter(|ch| needs_glyph(*ch)) {
                            glyphs.entry(ch).or_insert_with(|| path.clone());
                        }
                    };
                    if let Some(value) = value {
                        if let Some(id) = id {
                            messages.insert(id.to_owned());
                        }
                        pattern_text(value, &mut add_text);
                    }
                    for attribute in attributes {
                        if let Some(id) = id {
                            messages.insert(format!("{id}.{}", attribute.id.name));
                        }
                        pattern_text(&attribute.value, &mut add_text);
                    }
                }
                if let Err(errors) = bundle.add_resource(resource) {
                    for error in errors {
                        result.errors.error(format!("{}: {error}", path.display()));
                    }
                }
            }
            result.bundles.insert(language.clone(), bundle);
        }
        result
    }

    fn check(&self, fonts: &[Face<'_>]) -> ProjectUiReport {
        let mut report = ProjectUiReport::default();
        let all_messages: BTreeSet<_> = self.messages.values().flatten().collect();
        for (language, keys) in &self.messages {
            for &key in &all_messages {
                if !keys.contains(key) {
                    report.error(format!("locales/{language}: missing Fluent key {key:?}"));
                }
            }
        }
        for (language, glyphs) in &self.glyphs {
            for (&ch, path) in glyphs {
                if !fonts.iter().any(|font| font.glyph_index(ch).is_some()) {
                    report.error(format!(
                        "{} ({language}): no theme font covers {ch:?} (U+{:04X})",
                        path.display(),
                        u32::from(ch)
                    ));
                }
            }
        }
        report
    }
}

// Controls and whitespace shaping have no visible glyph. A normal inter-word
// space is covered by the font stack like any other printable character.
fn needs_glyph(ch: char) -> bool {
    !ch.is_control()
        && !matches!(
            ch,
            '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' |
            '\u{2060}'..='\u{206F}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}'
        )
}

fn pattern_text(pattern: &Pattern<&str>, visit: &mut impl FnMut(&str)) {
    for element in &pattern.elements {
        match element {
            PatternElement::TextElement { value } => visit(value),
            PatternElement::Placeable { expression } => expression_text(expression, visit),
        }
    }
}

fn expression_text(expression: &Expression<&str>, visit: &mut impl FnMut(&str)) {
    match expression {
        Expression::Inline(inline) => inline_text(inline, visit),
        Expression::Select { selector, variants } => {
            inline_text(selector, visit);
            for variant in variants {
                pattern_text(&variant.value, visit);
            }
        }
    }
}

fn inline_text(inline: &InlineExpression<&str>, visit: &mut impl FnMut(&str)) {
    match inline {
        InlineExpression::StringLiteral { value } => {
            visit(&fluent_syntax::unicode::unescape_unicode_to_string(value));
        }
        InlineExpression::Placeable { expression } => expression_text(expression, visit),
        InlineExpression::TermReference {
            arguments: Some(arguments),
            ..
        }
        | InlineExpression::FunctionReference { arguments, .. } => arguments_text(arguments, visit),
        _ => {}
    }
}

fn arguments_text(arguments: &CallArguments<&str>, visit: &mut impl FnMut(&str)) {
    for inline in &arguments.positional {
        inline_text(inline, visit);
    }
    for argument in &arguments.named {
        inline_text(&argument.value, visit);
    }
}

#[cfg(test)]
mod tests;
