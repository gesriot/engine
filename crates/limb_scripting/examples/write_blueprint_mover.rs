//! Regenerate the checked-in blueprint and its compiled Luau companion.

use std::{fs, path::Path};

#[path = "support/mover_graph.rs"]
mod mover_graph;

fn main() -> anyhow::Result<()> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/blueprints");
    fs::create_dir_all(&directory)?;
    mover_graph::mover_graph()?.save(&directory.join("mover.bp.ron"))?;
    Ok(())
}
