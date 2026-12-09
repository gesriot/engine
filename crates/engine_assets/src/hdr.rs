use std::{
    f32::consts::{PI, TAU},
    fs::{self, File},
    io::BufReader,
    path::{Component, Path},
};

use glam::{Vec2, Vec3};
use image::{ImageFormat, ImageReader};

use crate::{AssetError, AssetPath, EnvironmentMapData};

pub(crate) fn load(root: &Path, path: &AssetPath) -> Result<EnvironmentMapData, AssetError> {
    // Only canonical relative names without a sub-asset label reach the filesystem.
    // Reject colons as well, since a name can address a Windows alternate data stream.
    let relative = path
        .relative_file()
        .filter(|file| !file.contains(':'))
        .map(Path::new)
        .filter(|file| {
            file.components()
                .all(|part| matches!(part, Component::Normal(_)))
                && file
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("hdr"))
        })
        .ok_or_else(|| AssetError::InvalidEnvironmentPath(path.clone()))?;
    let io_error = |at: &Path, source| AssetError::EnvironmentIo {
        path: at.to_owned(),
        source,
    };
    let root = root.canonicalize().map_err(|err| io_error(root, err))?;
    let candidate = root.join(relative);
    let resolved = candidate
        .canonicalize()
        .map_err(|err| io_error(&candidate, err))?;
    if !resolved.starts_with(&root) {
        return Err(AssetError::EnvironmentOutsideRoot(path.clone()));
    }
    if !fs::metadata(&resolved)
        .map_err(|err| io_error(&resolved, err))?
        .is_file()
    {
        return Err(AssetError::EnvironmentNotFile(resolved));
    }
    let file = File::open(&resolved).map_err(|err| io_error(&resolved, err))?;
    // The Radiance decoder outputs linear RGB32F. Preserve its values, including
    // highlights above 1.0, and supply opaque alpha without a gamma conversion.
    let rgb = ImageReader::with_format(BufReader::new(file), ImageFormat::Hdr)
        .decode()
        .map_err(|source| AssetError::HdrDecode {
            path: resolved,
            source,
        })?
        .into_rgb32f();
    let rgba = rgb
        .pixels()
        .map(|pixel| [pixel[0], pixel[1], pixel[2], 1.0])
        .collect();
    EnvironmentMapData::new(rgb.width(), rgb.height(), rgba)
}

pub(crate) fn procedural_sky() -> Result<EnvironmentMapData, AssetError> {
    const WIDTH: u32 = 256;
    const HEIGHT: u32 = 128;
    const HORIZON: Vec3 = Vec3::new(0.72, 0.73, 0.76);
    const ZENITH: Vec3 = Vec3::new(0.055, 0.28, 0.92);
    const NADIR: Vec3 = Vec3::new(0.18, 0.085, 0.026);

    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT) as usize);
    for row in 0..HEIGHT {
        let uv = Vec2::new(0.5, (row as f32 + 0.5) / HEIGHT as f32);
        let up = equirect_direction(uv).y;
        let color = if up >= 0.0 {
            HORIZON.lerp(ZENITH, up.sqrt())
        } else {
            HORIZON.lerp(NADIR, (-up).powf(0.4))
        };
        pixels.extend(std::iter::repeat_n(
            color.extend(1.0).to_array(),
            WIDTH as usize,
        ));
    }
    EnvironmentMapData::new(WIDTH, HEIGHT, pixels)
}

fn equirect_direction(uv: Vec2) -> Vec3 {
    let longitude = TAU * (uv.x - 0.5);
    let latitude = PI * (0.5 - uv.y);
    let (sin_longitude, cos_longitude) = longitude.sin_cos();
    let (sin_latitude, cos_latitude) = latitude.sin_cos();
    Vec3::new(
        cos_latitude * sin_longitude,
        sin_latitude,
        -cos_latitude * cos_longitude,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equirect_faces_negative_z_at_center_and_positive_y_at_top() {
        let samples = [
            (Vec2::new(0.5, 0.5), Vec3::NEG_Z),
            (Vec2::new(0.5, 0.0), Vec3::Y),
            (Vec2::new(0.5, 1.0), Vec3::NEG_Y),
            (Vec2::new(0.75, 0.5), Vec3::X),
            (Vec2::new(0.25, 0.5), Vec3::NEG_X),
            (Vec2::new(0.0, 0.5), Vec3::Z),
            (Vec2::new(1.0, 0.5), Vec3::Z),
        ];
        for (uv, direction) in samples {
            assert!(equirect_direction(uv).abs_diff_eq(direction, 1e-6));
        }
    }

    #[test]
    fn procedural_sky_is_finite_and_distinguishes_sky_horizon_and_ground() -> Result<(), AssetError>
    {
        let map = procedural_sky()?;
        let [width, height] = map.size();
        assert_eq!(width, height * 2);
        assert!(
            map.pixels()
                .iter()
                .flatten()
                .all(|channel| channel.is_finite())
        );
        let sky = map.pixels()[0];
        let horizon = map.pixels()[(width * (height / 2)) as usize];
        let ground = map.pixels()[((height - 1) * width) as usize];
        assert!(sky[2] > sky[0] && ground[0] > ground[2]);
        assert!(horizon[0] > sky[0].max(ground[0]));
        assert!(map.pixels().iter().all(|color| color[3] == 1.0));
        Ok(())
    }
}
