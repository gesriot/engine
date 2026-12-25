use serde::{Deserialize, Serialize, de::IgnoredAny};

/// A named place of a scene that residents can go to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredWaypoint")]
pub struct Waypoint {
    pub name: String,
}

/// Older files also list the neighbors of a point in a graph of routes.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StoredWaypoint {
    name: String,
    #[serde(rename = "links")]
    _links: IgnoredAny,
}

impl Default for StoredWaypoint {
    fn default() -> Self {
        Self {
            name: Waypoint::default().name,
            _links: IgnoredAny,
        }
    }
}

impl From<StoredWaypoint> for Waypoint {
    fn from(stored: StoredWaypoint) -> Self {
        Self { name: stored.name }
    }
}

impl Default for Waypoint {
    fn default() -> Self {
        Self {
            name: "waypoint".into(),
        }
    }
}

/// Authoring data only. Clock, path cursor and arrival live in the simulation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resident {
    pub schedule: String,
    pub speed: f32,
    pub arrival_radius: f32,
    pub walk_clip: Option<String>,
}

impl Default for Resident {
    fn default() -> Self {
        Self {
            schedule: String::new(),
            speed: 1.5,
            arrival_radius: 0.2,
            walk_clip: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_of_older_files_are_read_and_not_written() -> Result<(), Box<dyn std::error::Error>> {
        let old = r#"(name: "bench", links: ["00000000-0000-0000-0000-000000000001"])"#;
        let value: ron::Value = ron::from_str(old)?;
        for point in [ron::from_str::<Waypoint>(old)?, value.into_rust()?] {
            assert_eq!(point.name, "bench");
            assert_eq!(ron::to_string(&point)?, r#"(name:"bench")"#);
        }
        assert_eq!(ron::from_str::<Waypoint>("()")?, Waypoint::default());
        assert!(ron::from_str::<Waypoint>(r#"(name: "bench", link: [])"#).is_err());
        Ok(())
    }
}
