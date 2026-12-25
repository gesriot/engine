use std::f64::consts::{PI, TAU};

use glam::DVec3;
use image::{ImageResult, Rgb, codecs::hdr::HdrEncoder};

const WIDTH: usize = 1024;
const HEIGHT: usize = 512;
const TOWARD_SUN: [f64; 3] = [0.45, 0.35, 0.82];

pub fn orientation_hdr() -> ImageResult<Vec<u8>> {
    let sun = DVec3::from_array(TOWARD_SUN).normalize();
    let sun_edge = 3.0_f64.to_radians().cos();
    let mut pixels = Vec::with_capacity(WIDTH * HEIGHT);
    for y in 0..HEIGHT {
        // Longitude zero = -Z, positive longitude goes right to +X.
        // Positive latitude goes up to +Y, as in ibl_equirect.wgsl.
        let lat = PI * (0.5 - (y as f64 + 0.5) / HEIGHT as f64);
        let (sin_lat, cos_lat) = lat.sin_cos();
        let degrees_up = lat.to_degrees();
        let t = (degrees_up / 90.0).abs() as f32;
        let mix = |horizon: [f32; 3], pole: [f32; 3]| {
            std::array::from_fn(|i| horizon[i] + (pole[i] - horizon[i]) * t)
        };
        let background = if degrees_up >= 0.0 {
            mix([0.40, 0.48, 0.57], [0.055, 0.13, 0.33])
        } else {
            mix([0.11, 0.075, 0.04], [0.028, 0.021, 0.017])
        };
        for x in 0..WIDTH {
            let lon = TAU * ((x as f64 + 0.5) / WIDTH as f64 - 0.5);
            let (sin_lon, cos_lon) = lon.sin_cos();
            let direction = DVec3::new(sin_lon * cos_lat, sin_lat, -cos_lon * cos_lat);
            let degrees = lon.to_degrees();
            let color = if direction.dot(sun) >= sun_edge {
                [5.2, 4.7, 3.55]
            } else if (-2.0..=30.0).contains(&degrees_up) {
                // Continue two degrees below the horizon so cubemap filtering
                // sees the panel when sampling a perfectly horizontal ray.
                match degrees {
                    x if (x - 90.0).abs() < 20.0 => [1.35, 0.06, 0.045], // +X red
                    x if (x + 90.0).abs() < 20.0 => [0.055, 1.05, 0.11], // -X green
                    x if x.abs() > 160.0 => [0.04, 0.16, 1.25],          // +Z blue
                    x if x.abs() < 20.0 => [1.13, 0.65, 0.055],          // -Z gold
                    _ => background,
                }
            } else {
                background
            };
            pixels.push(Rgb(color));
        }
    }
    let mut hdr = Vec::new();
    HdrEncoder::new(&mut hdr).encode(&pixels, WIDTH, HEIGHT)?;
    Ok(hdr)
}
