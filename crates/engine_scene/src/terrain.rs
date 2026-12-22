use engine_assets::{AssetPath, AssetServer, TerrainData};
use glam::{Quat, Vec3};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::{Entity, Scene, SceneError, Transform, Uuid};

/// A reference to authored terrain. Elevation, splat and layer files are not
/// stored in scene snapshots or save slots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terrain {
    #[serde(serialize_with = "write_path", deserialize_with = "read_path")]
    pub path: AssetPath,
}

fn write_path<S: Serializer>(path: &AssetPath, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(path)
}

fn read_path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<AssetPath, D::Error> {
    String::deserialize(deserializer)?
        .parse()
        .map_err(de::Error::custom)
}

impl Terrain {
    pub(crate) fn validate_path(&self) -> Result<(), SceneError> {
        let path = self.path.to_string();
        if path.starts_with("terrains/") && path.ends_with(".terrain.ron") && !path.contains('#') {
            Ok(())
        } else {
            Err(SceneError::TerrainPath)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainSample {
    pub height: f32,
    pub normal: Vec3,
    /// Zero-based index of the dominant splat layer.
    pub layer: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainHit {
    pub entity: Entity,
    pub position: Vec3,
    pub distance: f32,
}

pub(crate) fn translation_only(transform: Transform) -> bool {
    transform.position.is_finite()
        && transform.scale.abs_diff_eq(Vec3::ONE, 1e-6)
        && (transform.rotation.abs_diff_eq(Quat::IDENTITY, 1e-6)
            || transform.rotation.abs_diff_eq(-Quat::IDENTITY, 1e-6))
}

impl Scene {
    pub fn set_terrain(&mut self, entity: Entity, terrain: Terrain) -> Result<(), SceneError> {
        self.check_entity(entity)?;
        terrain.validate_path()?;
        if !self.translation_only_chain(entity) {
            return Err(SceneError::TerrainTransform(entity));
        }
        self.set_component(entity, terrain)
    }

    /// A terrain at `root` or below it. Such a branch can only be moved.
    pub fn terrain_in_subtree(&self, root: Entity) -> Option<Entity> {
        let mut found = None;
        self.visit_terrain_components(|entity, _| {
            let mut cursor = Some(entity);
            while let Some(current) = cursor {
                if current == root {
                    found = Some(entity);
                    break;
                }
                cursor = self.parent(current);
            }
        });
        found
    }

    pub(crate) fn translation_only_chain(&self, entity: Entity) -> bool {
        self.terrain_translation(entity).is_some()
    }

    pub fn terrain_translation(&self, entity: Entity) -> Option<Vec3> {
        let mut cursor = Some(entity);
        let mut translation = Vec3::ZERO;
        while let Some(current) = cursor {
            let local = *self.component::<Transform>(current)?;
            if !translation_only(local) {
                return None;
            }
            translation += local.position;
            cursor = self.parent(current);
        }
        translation.is_finite().then_some(translation)
    }

    /// The callback sees only valid poses; it does not allocate or load files.
    pub fn visit_terrains(&self, mut visit: impl FnMut(Entity, &Terrain, Vec3)) {
        self.visit_terrain_components(|entity, terrain| {
            if let Some(translation) = self.terrain_translation(entity) {
                visit(entity, terrain, translation);
            }
        });
    }

    /// Sample the terrain under a world-space point. Overlaps resolve by
    /// ascending UUID so saving/loading cannot change the winning terrain.
    pub fn terrain_at(&self, assets: &AssetServer, x: f32, z: f32) -> Option<TerrainSample> {
        self.terrain_at_with(x, z, |_, terrain| assets.terrain(&terrain.path))
    }

    pub fn terrain_at_with<'a>(
        &self,
        x: f32,
        z: f32,
        lookup: impl Fn(Entity, &Terrain) -> Option<&'a TerrainData>,
    ) -> Option<TerrainSample> {
        let mut sample: Option<(Uuid, TerrainSample)> = None;
        self.visit_terrains(|entity, terrain, translation| {
            let Some(uuid) = self.uuid(entity) else {
                return;
            };
            if sample.as_ref().is_some_and(|(first, _)| *first < uuid) {
                return;
            }
            let Some(data) = lookup(entity, terrain) else {
                return;
            };
            let (x, z) = (x - translation.x, z - translation.z);
            if let (Some(height), Some(normal), Some(layer)) = (
                data.height_at(x, z),
                data.normal_at(x, z),
                data.layer_at(x, z),
            ) {
                sample = Some((
                    uuid,
                    TerrainSample {
                        height: height + translation.y,
                        normal,
                        layer,
                    },
                ));
            }
        });
        sample.map(|(_, sample)| sample)
    }

    /// CPU picking against the exact piecewise planar heightfield. Traversal
    /// only visits grid cells crossed by the X/Z projection of the ray.
    pub fn raycast_terrain(
        &self,
        assets: &AssetServer,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        mut accept: impl FnMut(Entity) -> bool,
    ) -> Option<TerrainHit> {
        if !origin.is_finite() || !max_distance.is_finite() || max_distance < 0.0 {
            return None;
        }
        let direction = direction.try_normalize()?;
        let mut closest = max_distance;
        let mut hit = None;
        self.visit_terrains(|entity, terrain, translation| {
            if !accept(entity) {
                return;
            }
            let Some(data) = assets.terrain(&terrain.path) else {
                return;
            };
            if let Some(distance) = ray_heightfield(data, origin - translation, direction, closest)
            {
                closest = distance;
                hit = Some(TerrainHit {
                    entity,
                    position: origin + direction * distance,
                    distance,
                });
            }
        });
        hit
    }
}

fn ray_heightfield(data: &TerrainData, origin: Vec3, ray: Vec3, max: f32) -> Option<f32> {
    let count = data.info.size - 1;
    let step = data.info.step;
    let half = count as f32 * step * 0.5;
    let mut entry = 0.0_f32;
    let mut exit = max;
    for (p, d) in [(origin.x, ray.x), (origin.z, ray.z)] {
        if d == 0.0 {
            if !(-half..=half).contains(&p) {
                return None;
            }
        } else {
            let a = (-half - p) / d;
            let b = (half - p) / d;
            entry = entry.max(a.min(b));
            exit = exit.min(a.max(b));
        }
    }
    if entry > exit {
        return None;
    }
    let start = origin + ray * entry;
    let cell_of = |p: f32| (((p + half) / step).floor() as usize).min(count - 1);
    let mut x = cell_of(start.x);
    let mut z = cell_of(start.z);
    let boundary_time = |cell: usize, p: f32, d: f32| {
        if d == 0.0 {
            return f32::INFINITY;
        }
        let edge = (cell + usize::from(d > 0.0)) as f32 * step - half;
        (edge - p) / d
    };
    loop {
        let next_x = boundary_time(x, origin.x, ray.x);
        let next_z = boundary_time(z, origin.z, ray.z);
        let edge = exit.min(next_x.min(next_z));
        let [a, b, c, d] = [
            data.vertex(x, z),
            data.vertex(x + 1, z),
            data.vertex(x, z + 1),
            data.vertex(x + 1, z + 1),
        ];
        let distance = [
            ray_triangle(origin, ray, a, c, b),
            ray_triangle(origin, ray, b, c, d),
        ]
        .into_iter()
        .flatten()
        .filter(|t| *t >= 0.0 && *t <= max && *t <= edge + 1e-4)
        .min_by(f32::total_cmp);
        if distance.is_some() {
            return distance;
        }
        if edge >= exit {
            return None;
        }
        if next_x <= next_z {
            x = x.checked_add_signed(if ray.x > 0.0 { 1 } else { -1 })?;
        }
        if next_z <= next_x {
            z = z.checked_add_signed(if ray.z > 0.0 { 1 } else { -1 })?;
        }
        if x >= count || z >= count {
            return None;
        }
    }
}

fn ray_triangle(origin: Vec3, ray: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let ab = b - a;
    let ac = c - a;
    let cross = ray.cross(ac);
    let det = ab.dot(cross);
    if det.abs() <= 1e-8 * ab.length() * ac.length() {
        return None;
    }
    let offset = origin - a;
    let u = offset.dot(cross) / det;
    let cross = offset.cross(ab);
    let v = ray.dot(cross) / det;
    (u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6).then(|| ac.dot(cross) / det)
}
