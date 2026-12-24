//! Shared sandboxed Luau runtime and deferred scene API.

mod animation_api;
mod api;
mod audio_api;
mod blueprint;
mod budget;
mod clock;
mod commands;
mod dialogue;
mod equipment;
mod game;
mod input_actions;
mod interaction;
mod inventory_api;
mod journal;
mod loader;
mod localization_api;
mod message;
mod navigation;
mod post_process_api;
mod prefabs;
mod presentation;
mod props;
mod resident;
mod settings_api;
mod source;
mod state_value;
mod ui;
mod vm;

pub use api::{EntityHandle, ScriptContext};
pub use audio_api::{PlaySound, ScriptAudio};
pub use blueprint::{
    Blueprint, BlueprintError, CompareOp, Link, Node, NodeKind, NumericType, Pin, PinDirection,
    PinRef, PinType, StateVariable, Value, ValueType, compile,
};
#[cfg(feature = "test-clock")]
pub use budget::with_fixture_script_clock;
pub use dialogue::DialogueRuntime;
pub use game::{GameApi, GameCommand};
pub use interaction::InteractionTarget;
pub use navigation::Navigation;
pub use prefabs::SpawnPrefabs;
pub use presentation::{GamePresentation, GameUiMode};
pub use props::{
    ScriptPropSchema, materialize_flattened_prefab_defaults, materialize_prefab_entity_defaults,
    read_script_props,
};
pub use resident::{ResidentSystem, ResidentView};
pub use vm::{ScriptPhase, ScriptRuntime, ScriptingError};

/// Compile a script without running it. The error names the file and line.
pub fn check_script_syntax(name: &str, source: &str) -> Result<(), mlua::Error> {
    let lua = mlua::Lua::new();
    lua.load(source)
        .set_name(format!("@{name}"))
        .into_function()
        .map(|_| ())
}
