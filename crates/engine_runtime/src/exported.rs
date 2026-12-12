// The exported game is a separate binary so development keeps its console.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

include!("main.rs");
