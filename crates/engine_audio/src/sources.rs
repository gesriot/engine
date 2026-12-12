use std::{
    collections::HashMap,
    convert::Infallible,
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::{Duration, Instant, SystemTime},
};

use engine_assets::AssetPath;
use kira::{
    Tween,
    sound::{
        FromFileError, Sound, SoundData,
        static_sound::StaticSoundData,
        streaming::{StreamingSoundData, StreamingSoundHandle},
    },
};
use thiserror::Error;
use tracing::warn;

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const REQUEST_CAPACITY: usize = 256;

pub(crate) type MusicHandle = StreamingSoundHandle<FromFileError>;

/// Starting Kira streaming data does a synchronous seek and starts a decoder
/// thread. Prepare it on the asset worker as well as opening the file there.
pub(crate) struct PreparedMusic(Box<dyn Sound>, MusicHandle);

impl SoundData for PreparedMusic {
    type Error = Infallible;
    type Handle = MusicHandle;

    fn into_sound(self) -> Result<(Box<dyn Sound>, Self::Handle), Self::Error> {
        Ok((self.0, self.1))
    }
}

pub(crate) enum Request {
    WatchClip(AssetPath),
    Music {
        path: Option<AssetPath>,
        serial: u64,
        fade_in: Tween,
    },
}

pub(crate) enum Loaded {
    Clip {
        path: AssetPath,
        clip: Option<Box<StaticSoundData>>,
    },
    Music {
        serial: u64,
        music: PreparedMusic,
    },
}

pub(crate) struct Sources {
    pub(crate) requests: SyncSender<Request>,
    pub(crate) loaded: Receiver<Loaded>,
}

impl Sources {
    pub(crate) fn new(root: PathBuf) -> io::Result<Self> {
        let (requests_tx, requests_rx) = mpsc::sync_channel(REQUEST_CAPACITY);
        let (loaded_tx, loaded_rx) = mpsc::sync_channel(REQUEST_CAPACITY);
        thread::Builder::new()
            .name("engine-audio-assets".into())
            .spawn(move || watch_assets(&root, requests_rx, loaded_tx))?;
        Ok(Self {
            requests: requests_tx,
            loaded: loaded_rx,
        })
    }
}

#[derive(Debug, Error)]
enum LoadError {
    #[error("expected a WAV or Ogg Vorbis file inside the project asset root")]
    Path,
    #[error("could not read the audio asset")]
    Read(#[from] io::Error),
    #[error("could not decode the audio asset")]
    Decode(#[from] FromFileError),
    #[error("the audio file has no samples")]
    Empty,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    target: PathBuf,
    modified: Option<SystemTime>,
    length: u64,
}

fn resolve(root: &Path, name: &AssetPath) -> Result<Stamp, LoadError> {
    let path = name.to_string();
    let extension = Path::new(&path).extension().and_then(|ext| ext.to_str());
    if name.is_builtin()
        || path.contains('#')
        || !extension
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav") || ext.eq_ignore_ascii_case("ogg"))
    {
        return Err(LoadError::Path);
    }

    let target = dunce::canonicalize(root.join(path))?;
    if !target.starts_with(root) {
        return Err(LoadError::Path);
    }
    let metadata = target.metadata()?;
    if !metadata.is_file() {
        return Err(LoadError::Path);
    }
    Ok(Stamp {
        target,
        modified: metadata.modified().ok(),
        length: metadata.len(),
    })
}

#[derive(Default)]
struct Observed {
    seen: Option<Option<Stamp>>,
}

impl Observed {
    fn reload<T>(
        &mut self,
        root: &Path,
        path: &AssetPath,
        load: impl FnOnce(&Path) -> Result<T, LoadError>,
    ) -> Option<Option<T>> {
        let result = resolve(root, path);
        let stamp = result.as_ref().ok();
        if self
            .seen
            .as_ref()
            .is_some_and(|previous| previous.as_ref() == stamp)
        {
            return None;
        }
        let result = match result {
            Ok(stamp) => {
                let audio = load(&stamp.target);
                self.seen = Some(Some(stamp));
                audio
            }
            Err(error) => {
                self.seen = Some(None);
                Err(error)
            }
        };
        // Replace the stamp even on error; don't repeat diagnostics for unchanged
        // broken assets. Existing decoded audio is kept by the mixer on failure.
        // Obtain the stamp before loading so a concurrent editor write is seen
        // again on the next poll.
        let result = match result {
            Ok(audio) => Some(audio),
            Err(error) => {
                // Include the decoder's underlying error in the asset diagnostic.
                let reason = std::error::Error::source(&error);
                if let Some(reason) = reason {
                    warn!(%path, %error, %reason, "audio asset load failed");
                } else {
                    warn!(%path, %error, "audio asset load failed");
                }
                None
            }
        };
        Some(result)
    }
}

struct MusicRequest {
    path: AssetPath,
    serial: u64,
    fade_in: Tween,
    file: Observed,
}

fn watch_assets(root: &Path, requests: Receiver<Request>, loaded: SyncSender<Loaded>) {
    let mut clips: HashMap<AssetPath, Observed> = HashMap::new();
    let mut music: Option<MusicRequest> = None;
    let mut next_poll = Instant::now();
    loop {
        let now = Instant::now();
        if now >= next_poll {
            let asset_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_owned());
            for (path, observed) in &mut clips {
                if let Some(clip) = observed.reload(&asset_root, path, load_clip)
                    && loaded
                        .send(Loaded::Clip {
                            path: path.clone(),
                            clip,
                        })
                        .is_err()
                {
                    return;
                }
            }
            if let Some(request) = &mut music
                && let Some(Some(music)) = request.file.reload(&asset_root, &request.path, |path| {
                    prepare_music(path, request.fade_in)
                })
                && loaded
                    .send(Loaded::Music {
                        serial: request.serial,
                        music,
                    })
                    .is_err()
            {
                return;
            }
            next_poll = now + POLL_INTERVAL;
        }
        match requests.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
            Ok(Request::WatchClip(path)) => {
                clips.entry(path).or_default();
                next_poll = Instant::now();
            }
            Ok(Request::Music {
                path,
                serial,
                fade_in,
            }) => {
                music = path.map(|path| MusicRequest {
                    path,
                    serial,
                    fade_in,
                    file: Observed::default(),
                });
                next_poll = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn load_clip(path: &Path) -> Result<Box<StaticSoundData>, LoadError> {
    let data = StaticSoundData::from_file(path)?;
    if data.frames.is_empty() {
        return Err(LoadError::Empty);
    }
    Ok(Box::new(data))
}

fn prepare_music(path: &Path, fade_in: Tween) -> Result<PreparedMusic, LoadError> {
    let data = StreamingSoundData::from_file(path)?;
    if data.num_frames() == 0 {
        return Err(LoadError::Empty);
    }
    let data = data
        .loop_region(..)
        .fade_in_tween((!fade_in.duration.is_zero()).then_some(fade_in));
    let (stream, handle) = data.into_sound()?;
    Ok(PreparedMusic(stream, handle))
}
