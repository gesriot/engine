use std::collections::HashMap;

use glam::{Vec2, Vec3, Vec4};

use crate::{AssetError, MeshData, SkinVertex};

type ImportedGeometry = (MeshData, Option<Box<[SkinVertex]>>);

pub(super) fn mesh_data(
    primitive: &gltf::Primitive<'_>,
    buffers: &[Vec<u8>],
) -> Result<ImportedGeometry, AssetError> {
    use gltf::{
        Semantic,
        accessor::{DataType, Dimensions},
    };

    // gltf's utility reader assumes the mesh semantics have their prescribed
    // type and dimensionality. Reject malformed accessors before constructing its iterators.
    for (semantic, dimensions, allowed_types) in [
        (Semantic::Positions, Dimensions::Vec3, &[DataType::F32][..]),
        (Semantic::Normals, Dimensions::Vec3, &[DataType::F32][..]),
        (Semantic::Tangents, Dimensions::Vec4, &[DataType::F32][..]),
        (
            Semantic::TexCoords(0),
            Dimensions::Vec2,
            &[DataType::F32, DataType::U8, DataType::U16][..],
        ),
    ] {
        if let Some(accessor) = primitive.get(&semantic)
            && (accessor.dimensions() != dimensions
                || !allowed_types.contains(&accessor.data_type()))
        {
            return Err(invalid(format!("invalid {semantic:?} accessor type")));
        }
    }
    if let Some(accessor) = primitive.indices()
        && (accessor.dimensions() != Dimensions::Scalar
            || !matches!(
                accessor.data_type(),
                DataType::U8 | DataType::U16 | DataType::U32
            ))
    {
        return Err(invalid("invalid glTF index accessor type"));
    }
    let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
    let positions = reader
        .read_positions()
        .ok_or_else(|| invalid("missing or unreadable POSITION accessor"))?
        .map(Vec3::from_array)
        .collect();
    let normals = reader
        .read_normals()
        .map(|values| values.map(Vec3::from_array).collect());
    let uvs = reader
        .read_tex_coords(0)
        .map(|values| values.into_f32().map(Vec2::from_array).collect());
    let tangents = reader
        .read_tangents()
        .map(|values| values.map(Vec4::from_array).collect());
    let indices = reader
        .read_indices()
        .map(|values| values.into_u32().collect());
    // Optional absent attributes are supported, but an accessor declared in
    // the file and unreadable from its buffer is malformed.
    for (semantic, read) in [
        (gltf::Semantic::Normals, normals.is_some()),
        (gltf::Semantic::TexCoords(0), uvs.is_some()),
        (gltf::Semantic::Tangents, tangents.is_some()),
    ] {
        if primitive.get(&semantic).is_some() && !read {
            return Err(invalid(format!("unreadable {semantic:?} accessor")));
        }
    }
    if primitive.indices().is_some() && indices.is_none() {
        return Err(invalid("unreadable index accessor"));
    }
    let skin_vertices = read_skin_vertices(primitive, buffers)?;
    build_mesh(positions, normals, uvs, tangents, indices, skin_vertices)
}

fn read_skin_vertices(
    primitive: &gltf::Primitive<'_>,
    buffers: &[Vec<u8>],
) -> Result<Option<Vec<SkinVertex>>, AssetError> {
    use gltf::{
        Semantic,
        accessor::{DataType, Dimensions},
    };
    let joints = primitive.get(&Semantic::Joints(0));
    let weights = primitive.get(&Semantic::Weights(0));
    let (joints, weights) = match (joints, weights) {
        (None, None) => return Ok(None),
        (Some(joints), Some(weights)) => (joints, weights),
        _ => return Err(invalid("JOINTS_0 and WEIGHTS_0 must be supplied together")),
    };
    if joints.dimensions() != Dimensions::Vec4
        || !matches!(joints.data_type(), DataType::U8 | DataType::U16)
        || joints.normalized()
        || weights.dimensions() != Dimensions::Vec4
        || match weights.data_type() {
            DataType::F32 => weights.normalized(),
            DataType::U8 | DataType::U16 => !weights.normalized(),
            _ => true,
        }
        || joints.count() != weights.count()
    {
        return Err(invalid("invalid JOINTS_0 or WEIGHTS_0 accessor"));
    }
    let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
    let joints = reader
        .read_joints(0)
        .ok_or_else(|| invalid("unreadable JOINTS_0"))?
        .into_u16();
    let weights = reader
        .read_weights(0)
        .ok_or_else(|| invalid("unreadable WEIGHTS_0"))?
        .into_f32();
    joints
        .zip(weights)
        .map(|(mut joints, mut weights)| {
            if weights
                .iter()
                .any(|weight| !weight.is_finite() || *weight < 0.0)
            {
                return Err(invalid("skin weights must be finite and non-negative"));
            }
            let sum: f64 = weights.iter().map(|&w| f64::from(w)).sum();
            if sum == 0.0 {
                // All weight may be in an unsupported secondary influence set.
                // Keep the vertex rigid using the first joint in its primary set.
                weights = [1.0, 0.0, 0.0, 0.0];
            } else {
                for weight in &mut weights {
                    *weight = (f64::from(*weight) / sum) as f32;
                }
            }
            for (joint, weight) in joints.iter_mut().zip(weights) {
                if weight == 0.0 {
                    *joint = 0;
                }
            }
            Ok(SkinVertex { joints, weights })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn invalid(reason: impl Into<String>) -> AssetError {
    AssetError::GltfData(reason.into())
}

fn build_mesh(
    mut positions: Vec<Vec3>,
    normals: Option<Vec<Vec3>>,
    uvs: Option<Vec<Vec2>>,
    mut tangents: Option<Vec<Vec4>>,
    indices: Option<Vec<u32>>,
    mut skin_vertices: Option<Vec<SkinVertex>>,
) -> Result<ImportedGeometry, AssetError> {
    let count = positions.len();
    if count == 0 {
        return Err(AssetError::EmptyMesh);
    }
    if positions.iter().any(|p| !p.is_finite()) {
        return Err(AssetError::NonFinitePosition);
    }
    let has_uvs = uvs.is_some();
    let mut uvs = uvs.unwrap_or_else(|| vec![Vec2::ZERO; count]);
    if normals.as_ref().is_some_and(|values| values.len() != count)
        || tangents
            .as_ref()
            .is_some_and(|values| values.len() != count)
        || skin_vertices
            .as_ref()
            .is_some_and(|values| values.len() != count)
        || uvs.len() != count
    {
        return Err(AssetError::MeshAttributeLengths);
    }
    if uvs.iter().any(|uv| !uv.is_finite()) {
        return Err(invalid("TEXCOORD_0 contains non-finite values"));
    }
    if tangents
        .as_ref()
        .is_some_and(|values| values.iter().any(|t| !t.is_finite()))
    {
        return Err(invalid("TANGENT contains non-finite values"));
    }
    let mut indices = match indices {
        Some(indices) => indices,
        None => (0..vertex_count(count)?).collect(),
    };
    if !indices.len().is_multiple_of(3) {
        return Err(AssetError::MeshIndexCount);
    }
    if let Some(&index) = indices.iter().find(|&&idx| idx as usize >= count) {
        return Err(AssetError::MeshIndexOutOfBounds {
            index,
            vertex_count: count,
        });
    }

    let mut normals = match normals {
        Some(mut normals) => {
            for normal in &mut normals {
                *normal = normal
                    .try_normalize()
                    .ok_or_else(|| invalid("NORMAL must be finite and nonzero"))?;
            }
            normals
        }
        None => {
            // Flat normals cannot share a vertex between faces that meet at a
            // crease. Expand the indexed corners before computing tangents.
            let count = vertex_count(indices.len())?;
            let mut flat_positions = Vec::with_capacity(indices.len());
            let mut flat_normals = Vec::with_capacity(indices.len());
            let mut flat_uvs = Vec::with_capacity(indices.len());
            let mut flat_tangents = tangents.as_ref().map(|_| Vec::with_capacity(indices.len()));
            let mut flat_skin = skin_vertices
                .as_ref()
                .map(|_| Vec::with_capacity(indices.len()));
            for triangle in indices.as_chunks::<3>().0 {
                let [a, b, c] = triangle.map(|idx| positions[idx as usize]);
                let normal = (b - a).cross(c - a).try_normalize().unwrap_or(Vec3::Y);
                for &corner in triangle {
                    let index = corner as usize;
                    flat_positions.push(positions[index]);
                    flat_normals.push(normal);
                    flat_uvs.push(uvs[index]);
                    if let (Some(src), Some(dst)) = (&tangents, &mut flat_tangents) {
                        dst.push(src[index]);
                    }
                    if let (Some(src), Some(dst)) = (&skin_vertices, &mut flat_skin) {
                        dst.push(src[index]);
                    }
                }
            }
            positions = flat_positions;
            uvs = flat_uvs;
            tangents = flat_tangents;
            skin_vertices = flat_skin;
            indices = (0..count).collect();
            flat_normals
        }
    };

    let tangents = match tangents {
        Some(tangents) => tangents,
        None => generate_tangents(
            &mut positions,
            &mut normals,
            &mut uvs,
            &mut indices,
            skin_vertices.as_mut(),
            has_uvs,
        )?,
    };
    let mesh = MeshData::new(positions, normals, uvs, tangents, indices)?;
    Ok((mesh, skin_vertices.map(Vec::into_boxed_slice)))
}

fn vertex_count(count: usize) -> Result<u32, AssetError> {
    u32::try_from(count).map_err(|_| invalid("too many glTF vertices"))
}

struct MikkInput<'a> {
    positions: &'a [Vec3],
    normals: &'a [Vec3],
    uvs: &'a [Vec2],
    indices: &'a [u32],
    tangents: &'a mut [Vec4],
}

impl MikkInput<'_> {
    fn vertex(&self, face: usize, corner: usize) -> usize {
        self.indices[face * 3 + corner] as usize
    }
}

impl mikktspace::Geometry for MikkInput<'_> {
    fn num_faces(&self) -> usize {
        self.indices.len() / 3
    }

    fn num_vertices_of_face(&self, _face: usize) -> usize {
        3
    }

    fn position(&self, face: usize, corner: usize) -> [f32; 3] {
        self.positions[self.vertex(face, corner)].to_array()
    }

    fn normal(&self, face: usize, corner: usize) -> [f32; 3] {
        self.normals[self.vertex(face, corner)].to_array()
    }

    fn tex_coord(&self, face: usize, corner: usize) -> [f32; 2] {
        self.uvs[self.vertex(face, corner)].to_array()
    }

    fn set_tangent_encoded(&mut self, tangent: [f32; 4], face: usize, corner: usize) {
        // MikkTSpace's W reconstructs the +V derivative. This engine uses
        // +Y along -dP/dv for its top-left-origin normal textures.
        self.tangents[face * 3 + corner] =
            Vec4::new(tangent[0], tangent[1], tangent[2], -tangent[3]);
    }
}

fn fallback_tangent(normal: Vec3) -> Vec4 {
    normal.any_orthonormal_vector().extend(1.0)
}

fn generate_tangents(
    positions: &mut Vec<Vec3>,
    normals: &mut Vec<Vec3>,
    uvs: &mut Vec<Vec2>,
    indices: &mut [u32],
    mut skin_vertices: Option<&mut Vec<SkinVertex>>,
    has_uvs: bool,
) -> Result<Vec<Vec4>, AssetError> {
    if !has_uvs || indices.is_empty() {
        return Ok(normals.iter().copied().map(fallback_tangent).collect());
    }

    let mut corners = vec![Vec4::ZERO; indices.len()];
    let mut input = MikkInput {
        positions,
        normals,
        uvs,
        indices,
        tangents: &mut corners,
    };
    if !mikktspace::generate_tangents(&mut input) {
        return Ok(normals.iter().copied().map(fallback_tangent).collect());
    }

    // Keep ordinary imported indexing and create duplicates only when a
    // vertex is used with two distinct per-corner Mikk bases.
    let mut tangents = vec![Vec4::ZERO; positions.len()];
    let mut split_vertices = HashMap::new();
    for (index, basis) in indices.iter_mut().zip(corners) {
        let old_index = *index as usize;
        let normal = normals[old_index];
        let direction = basis.truncate();
        let direction = direction - normal * normal.dot(direction);
        let basis = direction
            .try_normalize()
            .filter(|_| matches!(basis.w, -1.0 | 1.0))
            .map_or_else(|| fallback_tangent(normal), |t| t.extend(basis.w));

        if tangents[old_index] == Vec4::ZERO {
            tangents[old_index] = basis;
        } else if tangents[old_index].abs_diff_eq(basis, 1e-6) {
            // Same tangent space: leave the index alone.
        } else {
            let key = (
                *index,
                basis
                    .to_array()
                    .map(|part| if part == 0.0 { 0 } else { part.to_bits() }),
            );
            if let Some(&split_index) = split_vertices.get(&key) {
                *index = split_index;
            } else {
                let split_index = vertex_count(positions.len())?;
                positions.push(positions[old_index]);
                normals.push(normal);
                uvs.push(uvs[old_index]);
                tangents.push(basis);
                if let Some(vertices) = skin_vertices.as_deref_mut() {
                    vertices.push(vertices[old_index]);
                }
                split_vertices.insert(key, split_index);
                *index = split_index;
            }
        }
    }
    for (basis, &normal) in tangents.iter_mut().zip(normals.iter()) {
        if *basis == Vec4::ZERO {
            *basis = fallback_tangent(normal);
        }
    }
    Ok(tangents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tangents_orient_normal_map_y_against_dpdv_for_every_triangle()
    -> Result<(), AssetError> {
        let (mesh, _) = build_mesh(
            vec![
                Vec3::ZERO,
                Vec3::X,
                Vec3::Y,
                Vec3::X,
                Vec3::X + Vec3::Y,
                Vec3::Y,
            ],
            Some(vec![Vec3::Z; 6]),
            Some(vec![
                Vec2::Y,
                Vec2::ONE,
                Vec2::ZERO,
                Vec2::ONE,
                Vec2::X,
                Vec2::ZERO,
            ]),
            None,
            Some(vec![0, 1, 2, 3, 4, 5]),
            None,
        )?;
        for tri in mesh.indices().as_chunks::<3>().0 {
            let [a, b, c] = tri.map(|index| index as usize);
            let [p0, p1, p2] = [a, b, c].map(|index| mesh.positions()[index]);
            let [uv0, uv1, uv2] = [a, b, c].map(|index| mesh.uvs()[index]);
            let d1 = uv1 - uv0;
            let d2 = uv2 - uv0;
            let determinant = d1.perp_dot(d2);
            let d_p_du = ((p1 - p0) * d2.y - (p2 - p0) * d1.y) / determinant;
            let d_p_dv = ((p2 - p0) * d1.x - (p1 - p0) * d2.x) / determinant;
            assert_ne!(determinant, 0.0);
            for index in [a, b, c] {
                let tangent = mesh.tangents()[index];
                assert!(tangent.truncate().dot(d_p_du) > 0.0);
                assert!(
                    (mesh.normals()[index].cross(tangent.truncate()) * tangent.w).dot(d_p_dv) < 0.0
                );
            }
        }
        Ok(())
    }

    #[test]
    fn missing_normals_make_flat_faces_with_finite_fallback_tangents() -> Result<(), AssetError> {
        let (mesh, _) = build_mesh(
            vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z],
            None,
            None,
            None,
            Some(vec![0, 1, 2, 0, 3, 1]),
            None,
        )?;
        assert_eq!(
            mesh.normals(),
            [Vec3::Z; 3]
                .into_iter()
                .chain([Vec3::Y; 3])
                .collect::<Vec<_>>()
        );
        assert_eq!(mesh.indices(), [0, 1, 2, 3, 4, 5]);
        for (normal, tangent) in mesh.normals().iter().zip(mesh.tangents()) {
            assert!(tangent.is_finite());
            assert!(normal.dot(tangent.truncate()).abs() < 1e-6);
        }
        Ok(())
    }
}
