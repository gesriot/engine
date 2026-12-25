//! Named moments of a model's clips, authored in `<model>.markers.ron` beside
//! the model. The file fits any model: glTF exporters know nothing about it.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use serde::{Deserialize, Serialize};

use crate::GltfModel;

/// Sent by the engine when a clip without a loop stops; a file cannot use it.
pub const CLIP_END: &str = "end";

#[derive(Clone, Debug, PartialEq)]
pub struct ClipMarker {
    pub name: Arc<str>,
    /// Clip seconds at speed 1.
    pub time: f32,
}

#[derive(Debug, thiserror::Error)]
pub enum MarkerError {
    #[error("unsupported marker file version {0}; expected version 1")]
    Version(u32),
    #[error("unknown clip {clip:?}; available clips: {available}")]
    UnknownClip { clip: String, available: String },
    #[error("clip {clip:?}: marker {name:?} at {time} s is outside 0..={duration} s")]
    Time {
        clip: String,
        name: String,
        time: f32,
        duration: f32,
    },
    #[error("clip {clip:?}: marker {number} has an empty name")]
    EmptyName { clip: String, number: usize },
    #[error("clip {clip:?}: marker {number} is named {CLIP_END:?}, which the engine sends itself")]
    ReservedName { clip: String, number: usize },
    #[error("could not read marker file {path:?}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Ron(#[from] ron::error::SpannedError),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkerFile {
    pub version: u32,
    pub clips: BTreeMap<String, Vec<MarkerRecord>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkerRecord {
    pub name: String,
    pub time: f32,
}

impl MarkerFile {
    pub fn read(path: &Path) -> Result<Self, MarkerError> {
        let source = fs::read_to_string(path).map_err(|source| MarkerError::Io {
            path: path.to_owned(),
            source,
        })?;
        let file: Self = ron::from_str(&source)?;
        if file.version != 1 {
            return Err(MarkerError::Version(file.version));
        }
        Ok(file)
    }

    /// Everything that keeps this file from fitting the model.
    pub fn problems(&self, model: &GltfModel) -> Vec<MarkerError> {
        let mut problems = Vec::new();
        for (name, markers) in &self.clips {
            let Some(clip) = model.clip(name) else {
                let clips = model.clips().iter().map(|clip| clip.name());
                problems.push(MarkerError::UnknownClip {
                    clip: name.clone(),
                    available: clips.collect::<Vec<_>>().join(", "),
                });
                continue;
            };
            for (index, marker) in markers.iter().enumerate() {
                let number = index + 1;
                if marker.name.trim().is_empty() {
                    problems.push(MarkerError::EmptyName {
                        clip: name.clone(),
                        number,
                    });
                } else if marker.name == CLIP_END {
                    problems.push(MarkerError::ReservedName {
                        clip: name.clone(),
                        number,
                    });
                }
                if !(0.0..=clip.duration()).contains(&marker.time) {
                    problems.push(MarkerError::Time {
                        clip: name.clone(),
                        name: marker.name.clone(),
                        time: marker.time,
                        duration: clip.duration(),
                    });
                }
            }
        }
        problems
    }
}

/// The live markers of one loaded model, by clip index.
pub(crate) struct ModelMarkers {
    path: PathBuf,
    observed: Option<(SystemTime, u64)>,
    clips: Vec<Vec<ClipMarker>>,
}

impl ModelMarkers {
    pub(crate) fn new(model_path: &Path) -> Self {
        Self {
            path: model_path.with_extension("markers.ron"),
            observed: None,
            clips: Vec::new(),
        }
    }

    pub(crate) fn clip(&self, clip: usize) -> &[ClipMarker] {
        self.clips.get(clip).map_or(&[], Vec::as_slice)
    }

    /// Read the file again when it changed. An invalid version is reported
    /// once and leaves the previous markers in place.
    pub(crate) fn refresh(&mut self, model: &GltfModel) {
        let stamp = fs::metadata(&self.path)
            .and_then(|data| Ok((data.modified()?, data.len())))
            .ok();
        if stamp == self.observed {
            return;
        }
        self.observed = stamp;
        if stamp.is_none() {
            self.clips.clear();
            return;
        }
        let checked = MarkerFile::read(&self.path).and_then(|file| {
            match file.problems(model).into_iter().next() {
                Some(problem) => Err(problem),
                None => Ok(file),
            }
        });
        match checked {
            Ok(mut file) => {
                self.clips.clear();
                self.clips.extend(model.clips().iter().map(|clip| {
                    let mut markers: Vec<_> = file
                        .clips
                        .remove(clip.name())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|marker| ClipMarker {
                            name: marker.name.into(),
                            time: marker.time,
                        })
                        .collect();
                    // Stable: markers of one moment keep their written order.
                    markers.sort_by(|a, b| a.time.total_cmp(&b.time));
                    markers
                }));
            }
            Err(error) => {
                let cause = std::error::Error::source(&error).map(ToString::to_string);
                tracing::warn!(path = %self.path.display(), %error, cause, "Clip markers rejected; keeping the live ones");
            }
        }
    }
}
