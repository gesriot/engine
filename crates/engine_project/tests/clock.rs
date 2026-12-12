use std::fs;

use anyhow::Result;
use engine_project::{ClockConfig, Project};

#[test]
fn project_clocks_are_optional_and_validate_the_authored_fields() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path(), "Clock test", None)?;
    assert_eq!(
        project.clock(),
        ClockConfig {
            day: 1,
            minute_of_day: 8 * 60,
            scale: 30.0
        }
    );

    let path = dir.path().join("project.ron");
    let source = fs::read_to_string(&path)?;
    let manifest_with_clock = |clock| source.replacen('(', &format!("(clock: {clock}, "), 1);
    fs::write(
        &path,
        manifest_with_clock(r#"(day: 17, time: "23:55", scale: 2.5)"#),
    )?;
    assert_eq!(
        Project::open(dir.path())?.clock(),
        ClockConfig {
            day: 17,
            minute_of_day: 23 * 60 + 55,
            scale: 2.5
        }
    );

    for (clock, diagnostic) in [
        ("(day: 0)", "day must be at least one"),
        (r#"(time: "24:00")"#, "expected HH:MM"),
        ("(scale: -1.0)", "finite and nonnegative"),
        ("(scale: inf)", "finite and nonnegative"),
    ] {
        fs::write(&path, manifest_with_clock(clock))?;
        let error = Project::open(dir.path()).expect_err("invalid clock");
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
    Ok(())
}
