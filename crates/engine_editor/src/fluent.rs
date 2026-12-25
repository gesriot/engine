//! Texts of single messages in the project's .ftl files. Everything else in a
//! file, also the comments and the spacing, stays byte for byte.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use fluent_syntax::{ast, parser, serializer};

use crate::document_files::contained_file;

/// Where the texts of items go that no file has yet.
const ITEMS: &str = "items.ftl";

/// The .ftl files of one language.
pub(crate) struct Catalog {
    language: String,
    items: PathBuf,
    files: BTreeMap<PathBuf, String>,
    changed: Vec<PathBuf>,
}

impl Catalog {
    pub(crate) fn read(root: &Path, language: &str) -> Result<Self> {
        let folder = PathBuf::from("locales").join(language);
        let mut items = contained_file(root, &folder.join(ITEMS), false)?;
        let folder = items.parent().context("a language folder")?;
        let mut files = BTreeMap::new();
        let entries = match fs::read_dir(folder) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", folder.display()));
            }
        };
        for entry in entries.into_iter().flatten() {
            let path = entry?.path();
            let fluent = path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("ftl"));
            if fluent && path.is_file() {
                let source = fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))?;
                // Windows and macOS open Items.ftl under this name as well.
                if path
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(ITEMS))
                    && !files.contains_key(&items)
                {
                    items.clone_from(&path);
                }
                files.insert(path, source);
            }
        }
        Ok(Self {
            language: language.to_owned(),
            items,
            files,
            changed: Vec::new(),
        })
    }

    /// The text of a message, in the form of the dialogue editor: Fluent's
    /// placeables stay visible, the indentation does not.
    pub(crate) fn text(&self, key: &str) -> Option<String> {
        self.files.values().find_map(|source| {
            let source = source.replace("\r\n", "\n");
            // One broken message does not hide the others of its file.
            let resource = match parser::parse_runtime(source.as_str()) {
                Ok(resource) | Err((resource, _)) => resource,
            };
            resource.body.into_iter().find_map(|entry| match entry {
                ast::Entry::Message(message) if message.id.name == key => {
                    message_text(message).ok()
                }
                _ => None,
            })
        })
    }

    pub(crate) fn set(&mut self, key: &str, text: &str) -> Result<()> {
        let lines: Vec<_> = text.trim().lines().map(str::trim_end).collect();
        let text = lines.join("\n");
        ensure!(
            !text.is_empty(),
            "enter the {} text of {key}",
            self.language
        );
        let mut place = None;
        for (path, source) in &self.files {
            let found = value_range(source, key)
                .with_context(|| format!("fix {} first", path.display()))?;
            if let Some(range) = found {
                place = Some((path.clone(), range));
                break;
            }
        }
        let (path, updated) = match place {
            Some((path, range)) => {
                let source = &self.files[&path];
                let mut value = format_value(&text);
                if source.contains("\r\n") {
                    value = value.replace('\n', "\r\n");
                }
                let updated = [&source[..range.start], &value, &source[range.end..]].concat();
                (path, updated)
            }
            None => {
                let mut source = self.files.get(&self.items).cloned().unwrap_or_default();
                let end = if source.contains("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                };
                if !source.is_empty() && !source.ends_with('\n') {
                    source.push_str(end);
                }
                let value = format_value(&text).replace('\n', end);
                source.push_str(&format!("{key} ={value}{end}"));
                (self.items.clone(), source)
            }
        };
        let texts =
            parse_ftl(&updated).with_context(|| format!("the {} text of {key}", self.language))?;
        ensure!(
            texts.get(key).is_some_and(|now| *now == text),
            "the {} text of {key} cannot be written in a Fluent file as it is; \
             put special characters into quotes: {{ \"[\" }}",
            self.language
        );
        self.files.insert(path.clone(), updated);
        if !self.changed.contains(&path) {
            self.changed.push(path);
        }
        Ok(())
    }

    pub(crate) fn into_changes(mut self) -> Vec<(PathBuf, Vec<u8>)> {
        self.changed
            .into_iter()
            .filter_map(|path| {
                let source = self.files.remove(&path)?;
                Some((path, source.into_bytes()))
            })
            .collect()
    }
}

/// What follows the `=` of a message up to its attributes or the next entry,
/// without the blank lines in between.
fn value_range(source: &str, key: &str) -> Result<Option<std::ops::Range<usize>>> {
    let resource = parser::parse(source).map_err(|(_, errors)| problems(source, &errors))?;
    // Every name and comment in the tree is a slice of the source.
    let at = |slice: &str| slice.as_ptr() as usize - source.as_ptr() as usize;
    let line = |slice: &str| source[..at(slice)].rfind('\n').map_or(0, |end| end + 1);
    let start = |entry: &ast::Entry<&str>| match entry {
        ast::Entry::Message(message) => match &message.comment {
            Some(comment) => comment.content.first().map(|text| line(text)),
            None => Some(line(message.id.name)),
        },
        ast::Entry::Term(term) => match &term.comment {
            Some(comment) => comment.content.first().map(|text| line(text)),
            None => Some(line(term.id.name)),
        },
        ast::Entry::Comment(comment)
        | ast::Entry::GroupComment(comment)
        | ast::Entry::ResourceComment(comment) => comment.content.first().map(|text| line(text)),
        ast::Entry::Junk { content } => Some(at(content)),
    };
    for (index, entry) in resource.body.iter().enumerate() {
        let ast::Entry::Message(message) = entry else {
            continue;
        };
        if message.id.name != key || message.value.is_none() {
            continue;
        }
        let name = at(message.id.name) + key.len();
        let equals = source[name..].find('=').context("a message has a value")?;
        let from = name + equals + 1;
        let to = match message.attributes.first() {
            Some(attribute) => line(attribute.id.name),
            None => resource
                .body
                .get(index + 1)
                .and_then(start)
                .unwrap_or(source.len()),
        };
        let value = source
            .get(from..to)
            .context("a value ends after its start")?;
        return Ok(Some(from..from + value.trim_end().len()));
    }
    Ok(None)
}

pub(crate) fn problems(source: &str, errors: &[parser::ParserError]) -> anyhow::Error {
    let lines = errors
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
    anyhow!("{lines}")
}

/// The value of every message, by its key. Terms and attributes are skipped.
fn parse_ftl(source: &str) -> Result<BTreeMap<String, String>> {
    let source = source.replace("\r\n", "\n");
    let resource =
        parser::parse_runtime(source.as_str()).map_err(|(_, errors)| problems(&source, &errors))?;
    let mut texts = BTreeMap::new();
    for entry in resource.body {
        if let ast::Entry::Message(message) = entry
            && message.value.is_some()
        {
            let key = message.id.name;
            let text = message_text(message)?;
            ensure!(
                texts.insert(key.to_owned(), text).is_none(),
                "duplicate Fluent key {key}"
            );
        }
    }
    Ok(texts)
}

pub(crate) fn message_text(mut message: ast::Message<&str>) -> Result<String> {
    message.attributes.clear();
    message.comment = None;
    let key = message.id.name;
    // Use Fluent's canonical pattern writer so a nested selector, term
    // reference, or placeable stays valid when edited as plain FTL text.
    let rendered = serializer::serialize(&ast::Resource {
        body: vec![ast::Entry::Message(message)],
    });
    let pattern = rendered
        .strip_prefix(key)
        .and_then(|text| text.strip_prefix(" ="))
        .context("missing message header in normalized FTL")?
        .trim_end_matches('\n');
    Ok(match pattern.strip_prefix('\n') {
        Some(lines) => lines
            .lines()
            .map(|line| line.strip_prefix("    ").unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n"),
        None => pattern.trim_start_matches(' ').to_owned(),
    })
}

/// What goes behind `key =`.
pub(crate) fn format_value(text: &str) -> String {
    if !text.contains('\n') {
        return format!(" {text}");
    }
    text.lines()
        .map(|line| {
            if line.is_empty() {
                "\n".to_owned()
            } else {
                format!("\n    {line}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
