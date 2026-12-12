use std::{fmt, str::FromStr};

use crate::AssetError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Builtin {
    Cube,
    Plane,
    Sphere,
    MissingMesh,
    DefaultMaterial,
    MissingMaterial,
    ProceduralSky,
}

impl Builtin {
    fn name(self) -> &'static str {
        match self {
            Self::Cube => "cube",
            Self::Plane => "plane",
            Self::Sphere => "sphere",
            Self::MissingMesh => "missing_mesh",
            Self::DefaultMaterial => "default_material",
            Self::MissingMaterial => "missing_material",
            Self::ProceduralSky => "procedural_sky",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum PathKind {
    Relative { path: String, label: Option<String> },
    Builtin(Builtin),
}

/// The canonical address of a built-in, file, or sub-asset. File separators
/// are normalized to `/`; case and the opaque sub-asset label are preserved.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetPath(PathKind);

impl AssetPath {
    pub(crate) fn builtin(asset: Builtin) -> Self {
        Self(PathKind::Builtin(asset))
    }

    pub fn is_builtin(&self) -> bool {
        matches!(self.0, PathKind::Builtin(_))
    }

    /// WAV/Ogg audio assets are ordinary files, never built-ins or sub-assets.
    pub fn is_audio_file(&self) -> bool {
        self.relative_file()
            .and_then(|path| std::path::Path::new(path).extension())
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("ogg")
            })
    }

    pub(crate) fn relative(&self) -> Option<(&str, Option<&str>)> {
        match &self.0 {
            PathKind::Relative { path, label } => Some((path, label.as_deref())),
            PathKind::Builtin(_) => None,
        }
    }

    pub(crate) fn relative_file(&self) -> Option<&str> {
        match &self.0 {
            PathKind::Relative { path, label: None } => Some(path),
            _ => None,
        }
    }
}

impl FromStr for AssetPath {
    type Err = AssetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || AssetError::InvalidPath(text.to_owned());
        let (path, label) = match text.split_once('#') {
            Some((path, label)) if !label.is_empty() && !label.contains('#') => (path, Some(label)),
            Some(_) => return Err(invalid()),
            None => (text, None),
        };
        let path = path.replace('\\', "/");
        if let Some(name) = path.strip_prefix("builtin://") {
            if label.is_some() {
                return Err(invalid());
            }
            let asset = match name {
                "cube" => Builtin::Cube,
                "plane" => Builtin::Plane,
                "sphere" => Builtin::Sphere,
                "missing_mesh" => Builtin::MissingMesh,
                "default_material" => Builtin::DefaultMaterial,
                "missing_material" => Builtin::MissingMaterial,
                "procedural_sky" => Builtin::ProceduralSky,
                _ => return Err(AssetError::UnknownBuiltin(name.to_owned())),
            };
            return Ok(Self::builtin(asset));
        }
        let bytes = path.as_bytes();
        let drive_prefix = bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic();
        if drive_prefix || path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(invalid());
        }
        Ok(Self(PathKind::Relative {
            path,
            label: label.map(str::to_owned),
        }))
    }
}

impl fmt::Display for AssetPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            PathKind::Builtin(builtin) => write!(f, "builtin://{}", builtin.name()),
            PathKind::Relative { path, label } => {
                f.write_str(path)?;
                if let Some(label) = label {
                    write!(f, "#{label}")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_paths_round_trip_without_losing_case_or_labels() -> Result<(), AssetError> {
        for (input, canonical, builtin) in [
            ("file.png", "file.png", false),
            ("models/Helmet.glb#mesh0", "models/Helmet.glb#mesh0", false),
            (
                r"Models\Helmet.glb#MyMesh",
                "Models/Helmet.glb#MyMesh",
                false,
            ),
            ("builtin://cube", "builtin://cube", true),
        ] {
            let path: AssetPath = input.parse()?;
            assert_eq!(path.to_string(), canonical);
            assert_eq!(path.is_builtin(), builtin);
            assert_eq!(path.to_string().parse::<AssetPath>()?, path);
        }
        Ok(())
    }

    #[test]
    fn rejects_absolute_ambiguous_and_invalid_paths() {
        for path in [
            "",
            "/file",
            "C:file",
            "D:/file",
            r"C:\file",
            r"\\server\share\file",
            r"\rooted",
            ".",
            "../file",
            "models/./file",
            "models/../file",
            "models//file",
            "models/",
            "#mesh",
            "file#",
            "file#mesh#part",
            "builtin://cube#mesh",
            "https://site/file",
        ] {
            assert!(
                matches!(path.parse::<AssetPath>(), Err(AssetError::InvalidPath(_))),
                "{path:?}"
            );
        }
        for path in ["builtin://", "builtin://Cube", "builtin://unknown"] {
            assert!(matches!(
                path.parse::<AssetPath>(),
                Err(AssetError::UnknownBuiltin(_))
            ));
        }
    }
}
