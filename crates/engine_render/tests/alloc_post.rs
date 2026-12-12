//! Allocate-count the production CPU plan and traversal used on a warmed
//! effects frame. wgpu command recording (which allocates even for an empty
//! encoder), driver allocations and first-use/resize GPU resources are not
//! part of the engine-owned allocation budget.

use std::hint::black_box;

use engine_scene::{Bloom, ColorGrading, Fog, PostProcess};

#[path = "support/allocation_scope.rs"]
mod allocation_scope;
#[path = "../src/post_plan.rs"]
mod post_plan;

use allocation_scope::measure;
use post_plan::PostPlan;

#[test]
fn warmed_post_frame_plans_and_traverses_resources_without_allocations() {
    let (_, (calls, bytes)) = measure(|| drop(black_box(Box::new(black_box(17_u64)))));
    assert!(calls > 0 && bytes >= 8, "positive allocation control");

    let size = [1921, 1081];
    let mut settings = PostProcess {
        bloom: Some(Bloom::default()),
        fog: Some(Fog::default()),
        grading: Some(ColorGrading::default()),
    };
    let plan = PostPlan::new(Some(settings), size);
    let levels: Vec<_> = plan.pyramid.levels().to_vec();
    let up: Vec<_> = plan.pyramid.up().collect();
    assert_eq!(
        levels,
        [[961, 541], [481, 271], [241, 136], [121, 68], [61, 34]]
    );
    assert_eq!(up, [3, 2, 1, 0]);

    for index in 0..64 {
        // Time-of-day settings may change even after resources are warmed.
        settings.fog.as_mut().expect("fog remains enabled").density += 0.0001;
        settings
            .grading
            .as_mut()
            .expect("grading remains enabled")
            .temperature += 0.001;
        let ((rendered, down_extent, up_extent), counts) = measure(|| {
            let frame = black_box(PostPlan::new(Some(settings), size));
            let mut down_extent = 0;
            let mut up_extent = 0;
            for step in frame.pyramid.down() {
                down_extent += levels[step][0];
            }
            for (resource, step) in up.iter().zip(frame.pyramid.up()) {
                assert_eq!(*resource, step);
                up_extent += levels[step][1];
            }
            black_box(frame.fog_start);
            black_box(frame.fog_color_density);
            black_box(frame.uniforms);
            (frame.styled_output(), down_extent, up_extent)
        });
        assert!(rendered);
        assert_eq!((down_extent, up_extent), (1865, 1016));
        assert_eq!(
            counts,
            (0, 0),
            "warmed post-process frame {index} allocated"
        );
    }
}
