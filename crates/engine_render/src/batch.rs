//! Exact typed draw keys. A contiguous run can be drawn as one set of instances.

use std::ops::Range;

use engine_assets::{Handle, MaterialData, MeshData};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DrawKey {
    pub(crate) mesh: Handle<MeshData>,
    pub(crate) material: Handle<MaterialData>,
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
        let a = DrawKey { mesh, material };
        let b = DrawKey {
            mesh: assets.mesh_handle(&"builtin://sphere".parse()?)?,
            material: assets.missing_material(),
        };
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
}
