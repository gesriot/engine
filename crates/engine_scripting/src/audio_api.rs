//! Script declarations are independent of the audio device and mixer thread.
use engine_assets::AssetPath;
use engine_core::AudioBus;
use engine_scene::{AudioSource, Uuid};
use mlua::Lua;

use crate::api::{read_context, with_context};

pub struct PlaySound {
    pub clip: AssetPath,
    pub source: AudioSource,
    pub owner: Option<Uuid>,
}

#[derive(Default)]
pub struct ScriptAudio {
    pub sounds: Vec<PlaySound>,
    pub music: Option<AssetPath>,
    pub music_fade_seconds: f32,
    volumes: [Option<f32>; 4],
}

impl ScriptAudio {
    pub fn volume(&self, bus: AudioBus, settings: Option<&engine_project::PlayerSettings>) -> f32 {
        settings.map_or_else(
            || self.volumes[bus_index(bus)].unwrap_or(1.0),
            |settings| settings.volume(bus),
        )
    }
}

fn bus_index(bus: AudioBus) -> usize {
    match bus {
        AudioBus::Master => 0,
        AudioBus::Music => 1,
        AudioBus::Sfx => 2,
        AudioBus::Ui => 3,
    }
}

fn bus(name: &str) -> mlua::Result<AudioBus> {
    AudioBus::parse(name).ok_or_else(|| mlua::Error::runtime(format!("unknown audio bus {name:?}")))
}

fn clip(raw: &str) -> mlua::Result<AssetPath> {
    let path = raw.parse::<AssetPath>().map_err(mlua::Error::external)?;
    if path.is_audio_file() {
        Ok(path)
    } else {
        Err(mlua::Error::runtime(
            "audio clip must be a WAV or Ogg file under assets",
        ))
    }
}

fn volume(value: f32) -> mlua::Result<f32> {
    if (0.0..=1.0).contains(&value) {
        Ok(value)
    } else {
        Err(mlua::Error::runtime("audio volume must be between 0 and 1"))
    }
}

pub(crate) fn play_entity(
    lua: &Lua,
    uuid: Uuid,
    (path, gain): (Option<String>, Option<f32>),
) -> mlua::Result<bool> {
    with_context(lua, |context| {
        let Some(entity) = context.scene.entity_by_uuid(uuid) else {
            return Ok(false);
        };
        let mut source = context
            .scene
            .component::<AudioSource>(entity)
            .map(|config| (*config).clone())
            .unwrap_or_default();
        let path = clip(path.as_deref().unwrap_or(&source.clip))?;
        source.volume = volume(gain.unwrap_or(source.volume))?;
        context.audio.sounds.push(PlaySound {
            clip: path,
            source,
            owner: Some(uuid),
        });
        Ok(true)
    })
}

pub(crate) fn install_audio_api(lua: &Lua) -> mlua::Result<()> {
    let audio = lua.create_table()?;
    audio.raw_set(
        "play",
        lua.create_function(
            |lua, (path, name, gain): (String, Option<String>, Option<f32>)| {
                let clip = clip(&path)?;
                let bus = name
                    .as_deref()
                    .map(bus)
                    .transpose()?
                    .unwrap_or(AudioBus::Sfx);
                let volume = volume(gain.unwrap_or(1.0))?;
                with_context(lua, |context| {
                    context.audio.sounds.push(PlaySound {
                        clip,
                        owner: None,
                        source: AudioSource {
                            bus,
                            volume,
                            spatial: false,
                            ..Default::default()
                        },
                    });
                    Ok(())
                })
            },
        )?,
    )?;
    audio.raw_set(
        "music",
        lua.create_function(|lua, (path, fade): (Option<String>, Option<f32>)| {
            let clip = path.as_deref().map(clip).transpose()?;
            let seconds = fade.unwrap_or(0.75);
            if !(0.0..=30.0).contains(&seconds) {
                return Err(mlua::Error::runtime(
                    "music fade must be between 0 and 30 seconds",
                ));
            }
            with_context(lua, |context| {
                if context.audio.music != clip {
                    context.audio.music = clip;
                    context.audio.music_fade_seconds = seconds;
                }
                Ok(())
            })
        })?,
    )?;
    audio.raw_set(
        "current_music",
        lua.create_function(|lua, ()| {
            read_context(lua, |context| {
                Ok(context.audio.music.as_ref().map(ToString::to_string))
            })
        })?,
    )?;
    audio.raw_set(
        "volume",
        lua.create_function(|lua, name: String| {
            let bus = bus(&name)?;
            read_context(lua, |context| {
                Ok(context
                    .audio
                    .volume(bus, context.presentation.settings.as_ref()))
            })
        })?,
    )?;
    audio.raw_set(
        "set_volume",
        lua.create_function(|lua, (name, gain): (String, f32)| {
            let bus = bus(&name)?;
            let gain = volume(gain)?;
            with_context(lua, |context| {
                if let Some(settings) = &mut context.presentation.settings {
                    settings
                        .set_volume(bus, gain)
                        .map_err(mlua::Error::external)?;
                } else {
                    context.audio.volumes[bus_index(bus)] = Some(gain);
                }
                Ok(())
            })
        })?,
    )?;
    audio.set_readonly(true);
    lua.globals().set("Audio", audio)
}
