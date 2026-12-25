use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use ron::ser::PrettyConfig;
use tempfile::NamedTempFile;

use super::{Blueprint, BlueprintError, compile};

impl Blueprint {
    /// Reads the versioned graph without requiring it to be executable yet.
    /// Validation is separate so an editor can show and repair bad wiring.
    pub fn from_ron(text: &str) -> Result<Self, BlueprintError> {
        let graph: Self = ron::from_str(text)?;
        graph.validate_version()?;
        Ok(graph)
    }

    /// Canonicalizes only storage order, never IDs, pins, or positions.
    pub fn to_ron(&self) -> Result<String, BlueprintError> {
        self.validate_version()?;
        let mut graph = self.clone();
        graph.nodes.sort_unstable_by_key(|node| node.id);
        graph.links.sort_unstable();
        let mut text = ron::ser::to_string_pretty(&graph, PrettyConfig::default().new_line("\n"))?;
        text.push('\n');
        Ok(text)
    }

    pub fn read(path: &Path) -> Result<Self, BlueprintError> {
        file_names(path)?;
        let text = fs::read_to_string(path).map_err(|source| io_error(path, source))?;
        Self::from_ron(&text)
    }

    /// Validates and compiles before either destination is touched. Both
    /// complete files are staged beside their destination, then individually
    /// replaced atomically. Luau is published last, so its watcher only runs
    /// for code that corresponds to the newly published graph.
    pub fn save(&self, path: &Path) -> Result<PathBuf, BlueprintError> {
        let (source_name, generated_path) = file_names(path)?;
        let code = compile(self, source_name)?;
        let ron = self.to_ron()?;
        let graph_file = stage(path, ron.as_bytes())?;
        let code_file = stage(&generated_path, code.as_bytes())?;
        publish(graph_file, path)?;
        publish(code_file, &generated_path)?;
        Ok(generated_path)
    }
}

fn file_names(path: &Path) -> Result<(&str, PathBuf), BlueprintError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| BlueprintError::InvalidPath(path.to_owned()))?;
    let stem = name
        .strip_suffix(".bp.ron")
        .filter(|stem| !stem.is_empty())
        .ok_or_else(|| BlueprintError::InvalidPath(path.to_owned()))?;
    Ok((name, path.with_file_name(format!("{stem}.luau"))))
}

fn stage(path: &Path, bytes: &[u8]) -> Result<NamedTempFile, BlueprintError> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = NamedTempFile::new_in(directory).map_err(|source| io_error(path, source))?;
    file.write_all(bytes)
        .map_err(|source| io_error(path, source))?;
    file.as_file()
        .sync_all()
        .map_err(|source| io_error(path, source))?;
    Ok(file)
}

fn publish(file: NamedTempFile, path: &Path) -> Result<(), BlueprintError> {
    file.persist(path)
        .map_err(|error| io_error(path, error.error))?;
    Ok(())
}

fn io_error(path: &Path, source: io::Error) -> BlueprintError {
    BlueprintError::Io {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Link, NodeKind, PinRef, StateVariable, Value, ValueType};

    fn log_fixture() -> anyhow::Result<Blueprint> {
        let mut graph = Blueprint::default();
        let start = graph.add_node(NodeKind::OnStart, [11.0, 9.0])?;
        let log = graph.add_node(NodeKind::Log, [20.0, 34.0])?;
        graph.links.push(Link {
            from: PinRef::new(start, "exec"),
            to: PinRef::new(log, "exec"),
        });
        graph.nodes[1]
            .constants
            .insert("message".into(), Value::String("saved graph".into()));
        graph.variables.insert(
            "color".into(),
            StateVariable {
                value_type: ValueType::Vec3,
                default: Value::Vec3([0.1, 0.2, 0.3]),
            },
        );
        Ok(graph)
    }

    #[test]
    fn ron_round_trip_preserves_pin_names_node_positions_and_counter() -> anyhow::Result<()> {
        let mut graph = log_fixture()?;
        let temporary_node = graph.add_node(NodeKind::OnUpdate, [0.0; 2])?;
        graph.nodes.pop();
        let ron = graph.to_ron()?;
        let mut loaded = Blueprint::from_ron(&ron)?;
        assert_eq!(graph, loaded);
        assert!(loaded.add_node(NodeKind::OnUpdate, [0.0; 2])? > temporary_node);
        loaded.validate()?;
        assert!(matches!(
            Blueprint::from_ron(&ron.replace("version: 1", "version: 2")),
            Err(BlueprintError::Version(2))
        ));
        Ok(())
    }

    #[test]
    fn ron_is_identical_when_nodes_and_links_are_permuted() -> anyhow::Result<()> {
        let mut graph = log_fixture()?;
        let end = graph.add_node(NodeKind::Log, [33.0, 34.0])?;
        graph.links.push(Link {
            from: PinRef::new(graph.nodes[1].id, "next"),
            to: PinRef::new(end, "exec"),
        });
        let canonical = graph.to_ron()?;
        graph.nodes.reverse();
        graph.links.reverse();
        assert_eq!(graph.to_ron()?, canonical);
        Ok(())
    }

    #[test]
    fn invalid_save_leaves_both_previous_files_and_no_temporary_files() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("mover.with.dots.bp.ron");
        let mut graph = log_fixture()?;
        let script = graph.save(&path)?;
        assert_eq!(script, directory.path().join("mover.with.dots.luau"));
        assert_eq!(graph, Blueprint::read(&path)?);
        let original_ron = fs::read(&path)?;
        let original_luau = fs::read(&script)?;
        assert!(std::str::from_utf8(&original_luau)?.contains("saved graph"));
        graph.nodes[1].constants.remove("message");
        assert!(matches!(
            graph.save(&path),
            Err(BlueprintError::MissingInput(_))
        ));
        assert_eq!(fs::read(&path)?, original_ron);
        assert_eq!(fs::read(&script)?, original_luau);
        graph.nodes[1]
            .constants
            .insert("message".into(), Value::String("updated graph".into()));
        assert_eq!(graph.save(&path)?, script);
        assert_eq!(Blueprint::read(&path)?, graph);
        assert!(fs::read_to_string(&script)?.contains("updated graph"));
        assert_eq!(fs::read_dir(directory.path())?.count(), 2);
        Ok(())
    }
}
