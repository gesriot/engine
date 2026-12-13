//! A deterministic, in-place humanoid rig for the dialogue demo and crowd benchmark.

use anyhow::Result;
use glam::{Mat4, Vec3};
use serde_json::{Value, json};

use crate::glb::Geometry;

const TUNIC: usize = 0;
const TROUSERS: usize = 1;
const SKIN: usize = 2;
const HAIR: usize = 3;
const LEATHER: usize = 4;
const TRIM: usize = 5;
const EYE_WHITE: usize = 6;
const EYE_DARK: usize = 7;

const GUARD: [[u8; 3]; 8] = [
    [50, 93, 159],
    [64, 69, 84],
    [232, 171, 130],
    [48, 37, 39],
    [77, 52, 48],
    [235, 169, 77],
    [235, 227, 215],
    [28, 24, 28],
];
const CITIZEN: [[u8; 3]; 8] = [
    [53, 119, 80],
    [95, 78, 70],
    [195, 133, 95],
    [81, 48, 34],
    [88, 59, 45],
    [225, 197, 149],
    [235, 227, 215],
    [28, 24, 28],
];

const TRAVELER: [[u8; 3]; 8] = [
    [156, 63, 53],
    [54, 60, 87],
    [215, 160, 120],
    [54, 36, 34],
    [81, 51, 36],
    [236, 195, 129],
    [235, 227, 215],
    [28, 24, 28],
];

// sin(k * π / 48), k = 0..24. Fixed constants rather than the platform's libm
// keep byte-equality tests portable. Every segment count divides a full turn.
const QUARTER_SINE: [f32; 25] = [
    0.0,
    0.065_403_13,
    0.130_526_19,
    0.195_090_32,
    0.258_819_04,
    0.321_439_47,
    0.382_683_43,
    0.442_288_7,
    0.5,
    0.555_570_24,
    0.608_761_4,
    0.659_345_8,
    std::f32::consts::FRAC_1_SQRT_2,
    0.751_839_8,
    0.793_353_3,
    0.831_469_6,
    0.866_025_4,
    0.896_872_76,
    0.923_879_5,
    0.946_930_1,
    0.965_925_8,
    0.980_785_25,
    0.991_444_9,
    0.997_858_94,
    1.0,
];

fn sine(step: i32) -> f32 {
    let step = step.rem_euclid(96) as usize;
    let offset = step % 24;
    let quadrant = step / 24;
    let value = QUARTER_SINE[if quadrant.is_multiple_of(2) {
        offset
    } else {
        24 - offset
    }];
    if quadrant >= 2 { -value } else { value }
}

struct Bone {
    name: String,
    parent: Option<u16>,
    position: Vec3,
}

#[derive(Default)]
struct Figure {
    bones: Vec<Bone>,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    texcoords: Vec<[f32; 2]>,
    tangents: Vec<[f32; 4]>,
    joint_ids: Vec<u8>,
    weights: Vec<[f32; 4]>,
    indices: Vec<u16>,
}

impl Figure {
    fn joint(&mut self, name: impl Into<String>, parent: Option<u16>, position: Vec3) -> u16 {
        let id = self.bones.len() as u16;
        self.bones.push(Bone {
            name: name.into(),
            parent,
            position,
        });
        id
    }

    fn pos(&self, joint: u16) -> Vec3 {
        self.bones[usize::from(joint)].position
    }

    fn ellipsoid(
        &mut self,
        center: Vec3,
        radii: Vec3,
        up: Vec3,
        joints: [u16; 2],
        color: usize,
        resolution: (u16, u16),
    ) {
        let up = up.normalize();
        let right = up.cross(Vec3::Z).normalize();
        let forward = right.cross(up);
        let oriented = |v: Vec3| right * v.x + up * v.y + forward * v.z;
        let (segments, rings) = resolution;
        let start = self.positions.len() as u16;
        for ring in 0..=rings {
            let lat = 48 * i32::from(ring) / i32::from(rings);
            let sin_lat = sine(lat);
            let cos_lat = sine(lat + 24);
            let lower = (1.0 - cos_lat) * 0.5;
            for k in 0..=segments {
                let lon = 96 * i32::from(k) / i32::from(segments);
                let sin_lon = -sine(lon);
                let cos_lon = sine(lon + 24);
                let point = Vec3::new(sin_lat * cos_lon, cos_lat, sin_lat * sin_lon);
                let normal = oriented(point / radii).normalize();
                let tangent = oriented(Vec3::new(sin_lon, 0.0, -cos_lon));
                self.positions
                    .push((center + oriented(point * radii)).to_array());
                self.normals.push(normal.to_array());
                self.tangents.push(tangent.extend(1.0).to_array());
                self.texcoords.push([(color as f32 + 0.5) / 8.0, 0.5]);
                let weights = if joints[0] == joints[1] {
                    [1.0, 0.0, 0.0, 0.0]
                } else {
                    [1.0 - lower, lower, 0.0, 0.0]
                };
                let joint_ids = [joints[0] as u8, joints[1] as u8, 0, 0];
                self.joint_ids.extend(std::array::from_fn::<_, 4, _>(|i| {
                    if weights[i] > 0.0 { joint_ids[i] } else { 0 }
                }));
                self.weights.push(weights);
            }
        }
        let stride = segments + 1;
        for ring in 0..rings {
            for s in 0..segments {
                let a = start + ring * stride + s;
                let b = a + 1;
                let c = a + stride;
                let d = c + 1;
                if ring != 0 {
                    self.indices.extend([a, c, b]);
                }
                if ring + 1 != rings {
                    self.indices.extend([b, c, d]);
                }
            }
        }
    }

    fn vertical_part(
        &mut self,
        center: Vec3,
        radii: Vec3,
        joint: u16,
        color: usize,
        resolution: (u16, u16),
    ) {
        self.ellipsoid(center, radii, Vec3::Y, [joint; 2], color, resolution);
    }

    fn limb(&mut self, joints: [u16; 2], width: f32, depth: f32, color: usize) {
        let [a, b] = joints.map(|id| self.pos(id));
        let axis = a - b;
        self.ellipsoid(
            (a + b) * 0.5,
            Vec3::new(width, axis.length() * 0.67, depth),
            axis,
            joints,
            color,
            (16, 8),
        );
    }

    fn finger(&mut self, side: &str, name: &str, hand: u16, index: usize, x: f32) {
        const LENGTH: [f32; 5] = [0.075, 0.111, 0.118, 0.108, 0.085];
        let length = LENGTH[index];
        let p0 = self.pos(hand)
            + Vec3::new(
                x * (0.057 + index as f32 * 0.008),
                -0.084,
                0.050 - index as f32 * 0.026,
            );
        let vector = Vec3::new(x * 0.21, -1.0, if index == 0 { 0.52 } else { 0.11 });
        let mut parent = hand;
        for segment in 0..3 {
            let step = length / 3.0;
            let position = p0 + vector * (segment as f32 * step);
            let id = self.joint(
                format!("{side}.{name}.{}", segment + 1),
                Some(parent),
                position,
            );
            let width = 0.012 - segment as f32 * 0.0015;
            self.ellipsoid(
                position + vector * (0.5 * step),
                Vec3::new(width, step * 0.68, width),
                -vector,
                [id; 2],
                SKIN,
                (8, 4),
            );
            parent = id;
        }
    }
}

struct Limb {
    arm: u16,
    elbow: u16,
    hand: u16,
    thigh: u16,
    shin: u16,
    toes: u16,
}

fn side(figure: &mut Figure, name: &str, x: f32, pelvis: u16, chest: u16) -> Limb {
    let clavicle = figure.joint(
        format!("{name}.clavicle"),
        Some(chest),
        Vec3::new(x * 0.120, 0.565, 0.0),
    );
    let arm = figure.joint(
        format!("{name}.upper_arm"),
        Some(clavicle),
        Vec3::new(x * 0.278, 0.552, 0.004),
    );
    let elbow = figure.joint(
        format!("{name}.forearm"),
        Some(arm),
        Vec3::new(x * 0.362, 0.285, 0.035),
    );
    let hand = figure.joint(
        format!("{name}.hand"),
        Some(elbow),
        Vec3::new(x * 0.404, 0.088, 0.104),
    );
    let thigh = figure.joint(
        format!("{name}.thigh"),
        Some(pelvis),
        Vec3::new(x * 0.128, 0.095, 0.0),
    );
    let shin = figure.joint(
        format!("{name}.shin"),
        Some(thigh),
        Vec3::new(x * 0.144, -0.305, 0.025),
    );
    let foot = figure.joint(
        format!("{name}.foot"),
        Some(shin),
        Vec3::new(x * 0.147, -0.638, -0.012),
    );
    let toes = figure.joint(
        format!("{name}.toes"),
        Some(foot),
        Vec3::new(x * 0.147, -0.681, 0.140),
    );

    figure.limb([clavicle, arm], 0.089, 0.120, TRIM);
    figure.limb([arm, elbow], 0.092, 0.094, TUNIC);
    figure.limb([elbow, hand], 0.066, 0.072, SKIN);
    figure.vertical_part(
        figure.pos(hand) - Vec3::Y * 0.032,
        Vec3::new(0.062, 0.083, 0.075),
        hand,
        SKIN,
        (16, 8),
    );
    for (index, finger) in ["thumb", "index", "middle", "ring", "pinky"]
        .into_iter()
        .enumerate()
    {
        figure.finger(name, finger, hand, index, x);
    }
    figure.limb([thigh, shin], 0.123, 0.140, TROUSERS);
    figure.limb([shin, foot], 0.094, 0.102, TROUSERS);
    figure.ellipsoid(
        Vec3::new(x * 0.147, -0.669, 0.060),
        Vec3::new(0.108, 0.081, 0.184),
        Vec3::new(0.0, 1.0, -0.14),
        [foot, toes],
        LEATHER,
        (16, 8),
    );
    Limb {
        arm,
        elbow,
        hand,
        thigh,
        shin,
        toes,
    }
}

fn floats<const N: usize>(geometry: &mut Geometry, values: &[[f32; N]], kind: &str) -> usize {
    let bytes: Vec<_> = values
        .iter()
        .flatten()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    geometry.accessor(&bytes, None, 5126, values.len(), kind)
}

fn clip(
    geometry: &mut Geometry,
    name: &str,
    times: [f32; 5],
    rotations: &[(u16, Vec3, [i32; 5])],
) -> Value {
    let input = floats(geometry, &times.map(|t| [t]), "SCALAR");
    geometry.bounds(input, &times[..1], &times[4..]);
    let mut samplers = Vec::new();
    let mut channels = Vec::new();
    for &(bone, axis, steps) in rotations {
        let rotations = steps.map(|step| (sine(step) * axis).extend(sine(step + 24)).to_array());
        let output = floats(geometry, &rotations, "VEC4");
        channels.push(json!({"sampler":samplers.len(),"target":{"node":bone+1,"path":"rotation"}}));
        samplers.push(json!({"input":input,"output":output,"interpolation":"LINEAR"}));
    }
    json!({"name":name,"samplers":samplers,"channels":channels})
}

fn image(geometry: &mut Geometry, colors: [[u8; 3]; 8]) -> Result<Value> {
    use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};

    let mut png = Vec::new();
    let rgb: Vec<u8> = colors.into_iter().flatten().collect();
    PngEncoder::new(&mut png).write_image(&rgb, 8, 1, ExtendedColorType::Rgb8)?;
    Ok(json!({"bufferView":geometry.view(&png, None),"mimeType":"image/png"}))
}

pub(super) fn skinned_townsfolk(traveler: bool) -> Result<Vec<u8>> {
    let mut figure = Figure::default();
    let pelvis = figure.joint("pelvis", None, Vec3::new(0.0, 0.125, 0.0));
    let spine = figure.joint("spine", Some(pelvis), Vec3::new(0.0, 0.325, 0.0));
    let chest = figure.joint("chest", Some(spine), Vec3::new(0.0, 0.550, 0.0));
    let neck = figure.joint("neck", Some(chest), Vec3::new(0.0, 0.714, 0.0));
    let head = figure.joint("head", Some(neck), Vec3::new(0.0, 0.838, 0.0));
    let left = side(&mut figure, "left", -1.0, pelvis, chest);
    let right = side(&mut figure, "right", 1.0, pelvis, chest);

    figure.ellipsoid(
        Vec3::new(0.0, 0.385, 0.0),
        Vec3::new(0.249, 0.313, 0.165),
        Vec3::Y,
        [chest, spine],
        TUNIC,
        (24, 12),
    );
    figure.vertical_part(
        Vec3::new(0.0, 0.126, 0.0),
        Vec3::new(0.221, 0.125, 0.166),
        pelvis,
        TROUSERS,
        (24, 8),
    );
    figure.vertical_part(
        Vec3::new(0.0, 0.192, 0.009),
        Vec3::new(0.226, 0.041, 0.161),
        pelvis,
        LEATHER,
        (24, 6),
    );
    figure.vertical_part(
        Vec3::new(0.0, 0.193, 0.162),
        Vec3::new(0.041, 0.037, 0.014),
        pelvis,
        TRIM,
        (12, 4),
    );
    figure.limb([head, neck], 0.076, 0.072, SKIN);
    figure.vertical_part(
        Vec3::new(0.0, 0.888, 0.01),
        Vec3::new(0.143, 0.171, 0.130),
        head,
        SKIN,
        (24, 12),
    );
    figure.vertical_part(
        Vec3::new(0.0, 0.987, -0.022),
        Vec3::new(0.147, 0.102, 0.127),
        head,
        HAIR,
        (24, 8),
    );
    figure.vertical_part(
        Vec3::new(0.0, 0.872, 0.137),
        Vec3::new(0.027, 0.049, 0.035),
        head,
        SKIN,
        (12, 6),
    );
    for x in [-1.0_f32, 1.0] {
        figure.vertical_part(
            Vec3::new(x * 0.135, 0.880, 0.0),
            Vec3::new(0.027, 0.051, 0.030),
            head,
            SKIN,
            (12, 6),
        );
        figure.vertical_part(
            Vec3::new(x * 0.056, 0.919, 0.129),
            Vec3::new(0.029, 0.018, 0.012),
            head,
            EYE_WHITE,
            (12, 4),
        );
        figure.vertical_part(
            Vec3::new(x * 0.055, 0.919, 0.138),
            Vec3::new(0.010, 0.013, 0.007),
            head,
            EYE_DARK,
            (8, 4),
        );
    }

    let mut geometry = Geometry::default();
    let position = geometry.floats(&figure.positions, "VEC3");
    let (min, max) = figure.positions.iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(min, max), &position| {
            let p = Vec3::from_array(position);
            (min.min(p), max.max(p))
        },
    );
    geometry.position_bounds(position, min.to_array(), max.to_array());
    let normal = geometry.floats(&figure.normals, "VEC3");
    let uv = geometry.floats(&figure.texcoords, "VEC2");
    let tangent = geometry.floats(&figure.tangents, "VEC4");
    let indices = geometry.scalars(&figure.indices);
    let joints = geometry.accessor(
        &figure.joint_ids,
        Some(34962),
        5121,
        figure.positions.len(),
        "VEC4",
    );
    let weights = geometry.floats(&figure.weights, "VEC4");
    let inverse_bind: Vec<_> = figure
        .bones
        .iter()
        .map(|bone| Mat4::from_translation(-bone.position).to_cols_array())
        .collect();
    let inverse_bind = floats(&mut geometry, &inverse_bind, "MAT4");
    let mut nodes = vec![json!({"name":"Townsfolk","mesh":0,"skin":0})];
    for bone in &figure.bones {
        let parent = bone.parent.map_or(Vec3::ZERO, |parent| figure.pos(parent));
        nodes.push(json!({"name":bone.name,"translation":(bone.position - parent).to_array()}));
    }
    for (joint, bone) in figure.bones.iter().enumerate() {
        let Some(parent) = bone.parent else { continue };
        let node = &mut nodes[usize::from(parent) + 1];
        if node["children"].is_null() {
            node["children"] = json!([]);
        }
        node["children"]
            .as_array_mut()
            .expect("children just initialized as a JSON list")
            .push(json!(joint + 1));
    }

    let idle = clip(
        &mut geometry,
        "idle",
        [0.0, 0.6, 1.2, 1.8, 2.4],
        &[
            (spine, Vec3::Z, [0, -1, 0, 1, 0]),
            (chest, Vec3::Y, [0, 1, 0, -1, 0]),
            (head, Vec3::Y, [-1, 2, 1, -2, -1]),
            (left.arm, Vec3::X, [0, -1, 0, 1, 0]),
            (right.arm, Vec3::X, [1, 2, 1, 0, 1]),
            (right.elbow, Vec3::X, [-1, -3, -2, -1, -1]),
            (right.hand, Vec3::Z, [0, 1, 0, -1, 0]),
        ],
    );
    let walk = clip(
        &mut geometry,
        "walk",
        [0.0, 0.25, 0.5, 0.75, 1.0],
        &[
            (pelvis, Vec3::Y, [1, 0, -1, 0, 1]),
            (chest, Vec3::Y, [-1, 0, 1, 0, -1]),
            (left.thigh, Vec3::X, [-4, 0, 4, 0, -4]),
            (right.thigh, Vec3::X, [4, 0, -4, 0, 4]),
            (left.shin, Vec3::X, [1, 5, 0, 2, 1]),
            (right.shin, Vec3::X, [0, 2, 1, 5, 0]),
            (left.toes, Vec3::X, [0, 0, 2, 1, 0]),
            (right.toes, Vec3::X, [2, 1, 0, 0, 2]),
            (left.arm, Vec3::X, [3, 0, -3, 0, 3]),
            (right.arm, Vec3::X, [-3, 0, 3, 0, -3]),
        ],
    );
    let mut scene_nodes = vec![0, 1];
    let mut images = vec![image(&mut geometry, GUARD)?, image(&mut geometry, CITIZEN)?];
    let mut textures = vec![
        json!({"source":0,"sampler":0}),
        json!({"source":1,"sampler":0}),
    ];
    let mut materials = vec![
        json!({"name":"Guard palette","pbrMetallicRoughness":{"metallicFactor":0.0,"roughnessFactor":0.82,"baseColorTexture":{"index":0}}}),
        json!({"name":"Citizen palette","pbrMetallicRoughness":{"metallicFactor":0.0,"roughnessFactor":0.82,"baseColorTexture":{"index":1}}}),
    ];
    if traveler {
        // The inverse mesh bind lowers the skin and its attachment bones by
        // 0.15 m when used on the origin of the taller player capsule.
        scene_nodes.push(nodes.len());
        nodes.push(json!({"name":"Traveler bind","mesh":0,"skin":0,"translation":[0,0.15,0]}));
        images.push(image(&mut geometry, TRAVELER)?);
        textures.push(json!({"source":2,"sampler":0}));
        materials.push(json!({"name":"Traveler palette","pbrMetallicRoughness":{"metallicFactor":0.0,"roughnessFactor":0.82,"baseColorTexture":{"index":2}}}));
    }
    geometry.into_glb(json!({
        "asset":{"version":"2.0","generator":"engine skinned townsfolk fixture","extras":{"license":"CC0-1.0"}},
        "scene":0, "scenes":[{"nodes":scene_nodes}], "nodes":nodes,
        "skins":[{"name":"Townsfolk rig","skeleton":1,
            "joints":(1..=figure.bones.len()).collect::<Vec<_>>(), "inverseBindMatrices":inverse_bind}],
        "animations":[idle,walk],
        "images":images,
        "samplers":[{"magFilter":9728,"minFilter":9728,"wrapS":33071,"wrapT":33071}],
        "textures":textures,
        "materials":materials,
        "meshes":[{"name":"Townsfolk","primitives":[{"mode":4,"indices":indices,"material":0,
            "attributes":{"POSITION":position,"NORMAL":normal,"TEXCOORD_0":uv,"TANGENT":tangent,
                "JOINTS_0":joints,"WEIGHTS_0":weights}
        }]}],
    }))
}
