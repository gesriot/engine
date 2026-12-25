//! CPU-only A/B: common matrix work + packing, copy, and the complete path.
use std::{hint::black_box, time::Instant};

use glam::{Mat3, Mat4, Quat, Vec3};

const COUNT: usize = 50_000;
const SAMPLES: usize = 101;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Wide {
    model: [[f32; 4]; 4],
    normal_matrix: [[f32; 4]; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Compact {
    model_rows: [[f32; 4]; 3],
    normal_matrix: [[f32; 4]; 3],
}

#[inline(always)]
fn normal_matrix(model: Mat4) -> Option<Mat4> {
    let basis = Mat3::from_mat4(model);
    let det = basis.determinant();
    if !model.is_finite() || !det.is_finite() || det == 0.0 {
        return None;
    }
    let normal = basis.inverse().transpose();
    normal.is_finite().then(|| Mat4::from_mat3(normal))
}

#[inline(always)]
fn wide(model: Mat4) -> Option<Wide> {
    Some(Wide {
        model: model.to_cols_array_2d(),
        normal_matrix: normal_matrix(model)?.to_cols_array_2d(),
    })
}

#[inline(always)]
fn compact(model: Mat4) -> Option<Compact> {
    let [x, y, z, _] = normal_matrix(model)?.to_cols_array_2d();
    let [a, b, c, _] = model.transpose().to_cols_array_2d();
    Some(Compact {
        model_rows: [a, b, c],
        normal_matrix: [x, y, z],
    })
}

fn buffers<T: Copy>(create: impl Fn(Mat4) -> Option<T>) -> (Vec<T>, Vec<T>) {
    let identity = create(Mat4::IDENTITY).expect("identity is invertible");
    (vec![identity; COUNT], vec![identity; COUNT])
}

fn pack<T>(models: &[Mat4], data: &mut [T], create: impl Fn(Mat4) -> Option<T>) {
    for (&model, slot) in black_box(models).iter().zip(black_box(&mut *data)) {
        if let Some(row) = create(model) {
            *slot = row;
        }
    }
    black_box(&*data);
}

fn copy<T: Copy>(data: &[T], upload: &mut [T]) {
    black_box(&mut *upload).copy_from_slice(black_box(data));
    black_box(&*upload);
}

fn measure<T: Copy>(
    action: usize,
    models: &[Mat4],
    create: impl Fn(Mat4) -> Option<T>,
    (data, upload): &mut (Vec<T>, Vec<T>),
) -> f64 {
    let start = Instant::now();
    if action != 1 {
        pack(models, data, create);
    }
    if action != 0 {
        copy(data, upload);
    }
    start.elapsed().as_secs_f64() * 1000.0
}

fn print_stats(label: &str, sizes: [usize; 2], trials: [[f64; SAMPLES]; 2]) {
    let mut ratios = std::array::from_fn::<_, SAMPLES, _>(|i| trials[1][i] / trials[0][i]);
    ratios.sort_unstable_by(f64::total_cmp);
    for (size, mut samples) in sizes.into_iter().zip(trials) {
        samples.sort_unstable_by(f64::total_cmp);
        println!(
            "{label}/{size}: p10 {:.3} | median {:.3} | p90 {:.3} ms",
            samples[10], samples[50], samples[90]
        );
    }
    println!(
        "  compact/wide paired ratio: p10 {:.3} | median {:.3} | p90 {:.3}",
        ratios[10], ratios[50], ratios[90]
    );
}

fn main() {
    let models: Vec<_> = (0_usize..COUNT)
        .map(|i| {
            let height = 0.32 + (i % 5) as f32 * 0.08;
            Mat4::from_scale_rotation_translation(
                Vec3::new(
                    if i.is_multiple_of(19) { -0.57 } else { 0.57 },
                    height,
                    0.57,
                ),
                Quat::from_rotation_y(if i.is_multiple_of(2) {
                    0.0
                } else {
                    (i % 31) as f32 * 0.01
                }),
                Vec3::new((i % 298) as f32, height * 0.5, (i / 298) as f32),
            )
        })
        .collect();
    let mut full = buffers(wide);
    let mut reduced = buffers(compact);
    let sizes = [size_of::<Wide>(), size_of::<Compact>()];
    assert_eq!(sizes, [128, 96]);
    println!("{COUNT} affine transforms, {SAMPLES} paired trials per operation, CPU only");
    for (action, label) in ["pack", "copy", "pack+copy"].into_iter().enumerate() {
        let mut trials = [[0.0; SAMPLES]; 2];
        for pair in 0..SAMPLES + 24 {
            let (w, c) = if pair.is_multiple_of(2) {
                let w = measure(action, &models, wide, &mut full);
                (w, measure(action, &models, compact, &mut reduced))
            } else {
                let c = measure(action, &models, compact, &mut reduced);
                (measure(action, &models, wide, &mut full), c)
            };
            if pair >= 24 {
                trials[0][pair - 24] = w;
                trials[1][pair - 24] = c;
            }
        }
        print_stats(label, sizes, trials);
    }
}
