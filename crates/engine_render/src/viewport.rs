#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewportResize {
    Hidden,
    Unchanged,
    Replace([u32; 2]),
}

fn viewport_resize(current: [u32; 2], desired: [u32; 2], limit: u32) -> ViewportResize {
    if desired.contains(&0) || limit == 0 {
        return ViewportResize::Hidden;
    }
    let longest = desired[0].max(desired[1]);
    // Reduce both axes together so a capped texture remains proportional to the panel.
    let target = if longest > limit {
        desired.map(|n| {
            let rounded =
                (u64::from(n) * u64::from(limit) + u64::from(longest) / 2) / u64::from(longest);
            (rounded as u32).max(1)
        })
    } else {
        desired
    };
    if current == target {
        ViewportResize::Unchanged
    } else {
        ViewportResize::Replace(target)
    }
}

/// The final gamma-coded unorm image sampled by the editor. HDR/depth targets belong to the renderer.
pub struct ViewportTarget {
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    srgb_overlay: wgpu::TextureView,
}

impl ViewportTarget {
    /// The initial texel lets the UI register its texture id before the first layout.
    pub fn new(device: &wgpu::Device) -> Self {
        Self::allocate(device, [1, 1])
    }

    fn allocate(device: &wgpu::Device, size: [u32; 2]) -> Self {
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let mut color_usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        if cfg!(test) {
            color_usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport gamma color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: color_usage,
            view_formats: &[wgpu::TextureFormat::Rgba8UnormSrgb],
        });
        Self {
            color_view: color.create_view(&Default::default()),
            srgb_overlay: color.create_view(&wgpu::TextureViewDescriptor {
                label: Some("linear blending for game UI"),
                format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
                ..Default::default()
            }),
            color,
        }
    }

    #[cfg(test)]
    pub(crate) fn color_texture(&self) -> &wgpu::Texture {
        &self.color
    }

    /// Does not modify the allocation when hidden or when its effective size is unchanged.
    /// Returns whether the UI must rebind its texture view.
    pub fn resize(&mut self, device: &wgpu::Device, desired: [u32; 2]) -> bool {
        let limit = device.limits().max_texture_dimension_2d;
        let ViewportResize::Replace(size) = viewport_resize(self.size(), desired, limit) else {
            return false;
        };
        *self = Self::allocate(device, size);
        true
    }

    pub fn color_view(&self) -> &wgpu::TextureView {
        &self.color_view
    }

    /// The same presented gamma bytes, interpreted as sRGB so the game UI
    /// blends in the same space as on a native standalone sRGB surface.
    pub fn srgb_overlay(&self) -> &wgpu::TextureView {
        &self.srgb_overlay
    }

    pub fn size(&self) -> [u32; 2] {
        [self.color.width(), self.color.height()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_never_replaces_with_zero() {
        for size in [[0, 0], [0, 5], [5, 0]] {
            assert_eq!(viewport_resize([5, 5], size, 1024), ViewportResize::Hidden);
        }
    }

    #[test]
    fn clamping_preserves_proportions_and_skips_an_unchanged_allocation() {
        assert_eq!(
            viewport_resize([1, 1], [4000, 2000], 1024),
            ViewportResize::Replace([1024, 512])
        );
        assert_eq!(
            viewport_resize([1024, 512], [5000, 2500], 1024),
            ViewportResize::Unchanged
        );
        assert_eq!(
            viewport_resize([64, 64], [64, 64], 1024),
            ViewportResize::Unchanged
        );
        assert_eq!(
            viewport_resize([1, 1], [1, u32::MAX], 1024),
            ViewportResize::Replace([1, 1024])
        );
    }
}
