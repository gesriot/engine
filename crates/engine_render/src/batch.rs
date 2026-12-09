//! Exact typed draw keys. A contiguous run can be drawn as one set of instances.

use std::ops::Range;

use engine_assets::{Handle, MaterialData, MeshData};
use glam::{Mat3, Mat4};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DrawKey {
    pub(crate) mesh: Handle<MeshData>,
    pub(crate) material: Handle<MaterialData>,
    pub(crate) mirrored: bool,
}

impl DrawKey {
    pub(crate) fn new(mesh: Handle<MeshData>, material: Handle<MaterialData>, model: Mat4) -> Self {
        Self {
            mesh,
            material,
            mirrored: Mat3::from_mat4(model).determinant() < 0.0,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DrawItem {
    pub(crate) key: DrawKey,
    pub(crate) index: usize,
}

pub(crate) fn sort(items: &mut [DrawItem]) {
    items.sort_unstable_by_key(|item| item.key);
}

/// Iterate over exact-key runs, in the order their instances were packed.
/// The caller has already checked that the total object count fits u32.
pub(crate) fn runs(
    sorted: &[DrawItem],
    first_instance: u32,
) -> impl Iterator<Item = (DrawKey, Range<u32>)> + '_ {
    sorted
        .chunk_by(|a, b| a.key == b.key)
        .scan(first_instance, |start, run| {
            let end = *start + run.len() as u32;
            let range = *start..end;
            *start = end;
            Some((run[0].key, range))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::AssetServer;

    #[test]
    fn packs_100_items_with_two_exact_keys_into_two_contiguous_ranges() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
        let material = assets.material_handle(&"builtin://default_material".parse()?)?;
        let a = DrawKey::new(mesh, material, Mat4::IDENTITY);
        let b = DrawKey::new(
            assets.mesh_handle(&"builtin://sphere".parse()?)?,
            assets.missing_material(),
            Mat4::IDENTITY,
        );
        let mut list: Vec<_> = (0..100)
            .map(|index| DrawItem {
                key: if index % 2 == 0 { a } else { b },
                index,
            })
            .collect();
        sort(&mut list);
        let grouped: Vec<_> = runs(&list, 11).collect();
        assert_eq!(grouped, [(a.min(b), 11..61), (a.max(b), 61..111)]);
        assert!(
            list.iter()
                .all(|item| item.index % 2 == usize::from(item.key == b))
        );
        assert_eq!(runs(&[], 11).count(), 0);
        Ok(())
    }

    #[test]
    fn opposite_model_parity_splits_otherwise_identical_draw_keys() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let mesh = assets.missing_mesh();
        let material = assets.missing_material();
        let flip_x = Mat4::from_scale(glam::Vec3::new(-1.0, 1.0, 1.0));
        let flip_y = Mat4::from_scale(glam::Vec3::new(1.0, -2.0, 1.0));
        let front = DrawKey::new(mesh, material, flip_x * flip_y);
        let mirrored = DrawKey::new(mesh, material, Mat4::from_rotation_y(0.7) * flip_x);
        assert!(!front.mirrored && mirrored.mirrored);
        let mut items = [
            DrawItem {
                key: mirrored,
                index: 0,
            },
            DrawItem {
                key: front,
                index: 1,
            },
            DrawItem {
                key: mirrored,
                index: 2,
            },
        ];
        sort(&mut items);
        assert_eq!(
            runs(&items, 8).collect::<Vec<_>>(),
            [(front, 8..9), (mirrored, 9..11)]
        );
        Ok(())
    }
}
