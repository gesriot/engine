use anyhow::Result;
use egui::{
    Context as EguiContext, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape,
    TextureId, vec2,
};
use engine_scene::{Entity, Tag};
use glam::Vec3;

use crate::{
    camera::EditorCamera,
    dock::{EditorDock, ViewportInput},
    state::Primitive,
};

use super::*;

const TEXTURE: TextureId = TextureId::User(533);

fn run(
    editor: &mut EditorState,
    dock: &mut EditorDock,
    ctx: &EguiContext,
    events: Vec<Event>,
) -> (ViewportInput, egui::FullOutput) {
    let mut viewport = ViewportInput::default();
    let output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1080.0, 680.0))),
            events,
            ..Default::default()
        },
        |ui| {
            viewport = dock.show(ui, TEXTURE, editor, false, EditorCamera::default(), 8192);
        },
    );
    (viewport, output)
}

fn button(pos: Pos2, modifiers: Modifiers, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        modifiers,
        pressed,
        button: PointerButton::Primary,
    }
}

fn key(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}

fn pointer_click(
    editor: &mut EditorState,
    dock: &mut EditorDock,
    ctx: &EguiContext,
    pos: Pos2,
    mods: Modifiers,
) -> ViewportInput {
    run(
        editor,
        dock,
        ctx,
        vec![
            Event::ModifiersChanged(mods),
            Event::PointerMoved(pos),
            button(pos, mods, true),
        ],
    )
    .1
    .drop_without_applying_deltas();
    let (input, output) = run(editor, dock, ctx, vec![button(pos, mods, false)]);
    output.drop_without_applying_deltas();
    input
}

fn shortcut(
    editor: &mut EditorState,
    dock: &mut EditorDock,
    ctx: &EguiContext,
    key_: Key,
    modifiers: Modifiers,
) -> ViewportInput {
    let (input, output) = run(
        editor,
        dock,
        ctx,
        vec![
            Event::ModifiersChanged(modifiers),
            key(key_, modifiers, true),
            key(key_, modifiers, false),
        ],
    );
    output.drop_without_applying_deltas();
    input
}

fn label_center(shape: &Shape, label: &str) -> Option<Pos2> {
    match shape {
        Shape::Text(text) if text.galley.text() == label => {
            Some(text.visual_bounding_rect().center())
        }
        Shape::Vec(shapes) => shapes.iter().find_map(|shape| label_center(shape, label)),
        _ => None,
    }
}

fn viewport_center(shape: &Shape) -> Option<Pos2> {
    match shape {
        Shape::Mesh(mesh) if mesh.texture_id == TEXTURE => {
            Some(mesh.calc_bounds().lerp_inside(vec2(0.8, 0.65)))
        }
        Shape::Vec(shapes) => shapes.iter().find_map(viewport_center),
        _ => None,
    }
}

fn world_object(
    editor: &mut EditorState,
    primitive: Primitive,
    name: &str,
    position: Vec3,
    scale: Vec3,
) -> Result<(Entity, Uuid)> {
    editor.create_entity(None, Some(primitive))?;
    let uuid = editor.selected.context("new object is selected")?;
    let entity = editor.resolve(uuid)?;
    editor.scene_mut().set_tag(entity, Tag(name.into()))?;
    editor.scene_mut().set_transform(
        entity,
        Transform {
            position,
            scale,
            ..Transform::default()
        },
    )?;
    Ok((entity, uuid))
}

#[test]
fn synthetic_hierarchy_clicks_toggle_and_extend_visible_order_and_viewport_passes_command()
-> Result<()> {
    let mut editor = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
    let items = ["Alpha", "Bravo", "Charlie", "Delta"]
        .into_iter()
        .enumerate()
        .map(|(i, tag)| {
            world_object(
                &mut editor,
                Primitive::Cube,
                tag,
                Vec3::X * 10.0 * i as f32,
                Vec3::ONE,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let mut dock = EditorDock::default();
    let ctx = EguiContext::default();
    let (_, output) = run(&mut editor, &mut dock, &ctx, vec![]);
    let pos = |label| {
        output
            .shapes
            .iter()
            .find_map(|shape| label_center(&shape.shape, label))
            .context("Hierarchy row is rendered")
    };
    let viewport = output
        .shapes
        .iter()
        .find_map(|shape| viewport_center(&shape.shape))
        .context("viewport is rendered")?;
    let [a, b, c, d] = [pos("Alpha")?, pos("Bravo")?, pos("Charlie")?, pos("Delta")?];
    output.drop_without_applying_deltas();

    pointer_click(&mut editor, &mut dock, &ctx, b, Modifiers::NONE);
    pointer_click(&mut editor, &mut dock, &ctx, d, Modifiers::COMMAND);
    assert_eq!(
        editor.selection_ids().collect::<Vec<_>>(),
        [items[1].1, items[3].1]
    );
    pointer_click(&mut editor, &mut dock, &ctx, a, Modifiers::SHIFT);
    assert_eq!(
        editor.selection_ids().collect::<Vec<_>>(),
        [items[1].1, items[2].1, items[3].1, items[0].1]
    );
    pointer_click(&mut editor, &mut dock, &ctx, c, Modifiers::COMMAND);
    assert!(!editor.is_selected(items[2].1));

    let input = pointer_click(&mut editor, &mut dock, &ctx, viewport, Modifiers::COMMAND);
    assert!(input.pick_uv.is_some() && input.pick_toggle);
    editor.select_viewport(Some(items[2].1), input.pick_toggle)?;
    assert_eq!(editor.selected, Some(items[2].1));
    assert_eq!(editor.selection_ids().count(), 4);
    editor.select_viewport(None, true)?;
    assert_eq!(editor.selection_ids().count(), 4);
    Ok(())
}

#[test]
fn synthetic_arrangement_shortcuts_duplicate_copy_paste_and_delete_in_single_transactions()
-> Result<()> {
    let mut editor = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
    let (first, a) = world_object(&mut editor, Primitive::Cube, "Family", Vec3::X, Vec3::ONE)?;
    let (child, b) = world_object(&mut editor, Primitive::Sphere, "Child", Vec3::Y, Vec3::ONE)?;
    let (_, c) = world_object(&mut editor, Primitive::Cube, "Other", Vec3::Z, Vec3::ONE)?;
    editor.scene_mut().set_parent(child, Some(first))?;
    editor.set_selection(vec![a, b, c])?;
    let mut dock = EditorDock::default();
    let ctx = EguiContext::default();
    run(&mut editor, &mut dock, &ctx, vec![])
        .1
        .drop_without_applying_deltas();
    shortcut(&mut editor, &mut dock, &ctx, Key::D, Modifiers::COMMAND);
    let group: Vec<_> = editor.selection_ids().collect();
    assert_eq!(group.len(), 3);
    assert_eq!(editor.scene().entity_count(), 6);
    assert!([a, b, c].iter().all(|id| !group.contains(id)));
    assert_eq!(
        editor.scene().parent(editor.resolve(group[1])?),
        Some(editor.resolve(group[0])?)
    );
    editor.undo_or_redo(false)?;
    assert_eq!(editor.scene().entity_count(), 3);
    editor.undo_or_redo(true)?;
    assert_eq!(editor.scene().entity_count(), 6);
    editor.set_selection(group.clone())?;

    shortcut(&mut editor, &mut dock, &ctx, Key::C, Modifiers::COMMAND);
    shortcut(&mut editor, &mut dock, &ctx, Key::V, Modifiers::COMMAND);
    let pasted: Vec<_> = editor.selection_ids().collect();
    assert_eq!(pasted.len(), 3);
    assert_eq!(editor.scene().entity_count(), 9);
    assert!(group.iter().all(|id| !pasted.contains(id)));
    shortcut(&mut editor, &mut dock, &ctx, Key::Delete, Modifiers::NONE);
    assert_eq!(editor.scene().entity_count(), 6);
    editor.undo_or_redo(false)?;
    assert_eq!(editor.scene().entity_count(), 9);
    editor.undo_or_redo(false)?;
    assert_eq!(editor.scene().entity_count(), 6);
    Ok(())
}

#[test]
fn snap_world_uses_absolute_grid_local_uses_rotation_and_increment_and_shift_inverts() {
    let snap = SnapSettings::default();
    let origin = Vec3::new(0.23, 3.9, -0.75);
    let delta = Vec3::X * 0.32;
    assert!(
        snap.translate(origin, delta, None)
            .abs_diff_eq(Vec3::new(0.5, 3.9, -0.75), 1e-6)
    );
    let rotation = Quat::from_rotation_y(0.7);
    assert!(
        snap.translate(origin, rotation * delta, Some(rotation))
            .abs_diff_eq(origin + rotation * Vec3::X * 0.5, 1e-6)
    );
    assert!((snap.rotate(31.0_f32.to_radians()).to_degrees() - 30.0).abs() < 1e-5);
    let factor = Vec3::new(1.16, 1.0, 1.0);
    assert!(
        snap.scale(Vec3::ONE, factor, true)
            .abs_diff_eq(Vec3::new(1.2, 1.0, 1.0), 1e-6)
    );
    assert!(!snap.active(false) && snap.active(true));
    let snap = SnapSettings {
        enabled: true,
        ..snap
    };
    assert!(snap.active(false) && !snap.active(true));
}

#[test]
fn frame_and_drop_shortcuts_use_group_bounds_and_first_unselected_surface() -> Result<()> {
    let mut editor = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
    world_object(
        &mut editor,
        Primitive::Plane,
        "Ground",
        Vec3::Y * -0.75,
        Vec3::splat(10.0),
    )?;
    world_object(
        &mut editor,
        Primitive::Cube,
        "Raised surface",
        Vec3::new(1.0, 0.5, 0.0),
        Vec3::ONE,
    )?;
    let (_, a) = world_object(
        &mut editor,
        Primitive::Cube,
        "High",
        Vec3::new(-1.0, 6.0, 0.0),
        Vec3::ONE,
    )?;
    let (_, b) = world_object(
        &mut editor,
        Primitive::Cube,
        "Low",
        Vec3::new(-1.0, 2.0, 0.0),
        Vec3::ONE,
    )?;
    let (_, c) = world_object(
        &mut editor,
        Primitive::Cube,
        "Other",
        Vec3::new(1.0, 5.0, 0.0),
        Vec3::ONE,
    )?;
    editor.set_selection(vec![a, b, c])?;
    let mut dock = EditorDock::default();
    let ctx = EguiContext::default();
    run(&mut editor, &mut dock, &ctx, vec![])
        .1
        .drop_without_applying_deltas();
    assert!(
        shortcut(&mut editor, &mut dock, &ctx, Key::F, Modifiers::NONE)
            .placement
            .frame
    );
    let bounds = editor.selected_bounds()?.context("nonempty selection")?;
    let old_cam = EditorCamera::default();
    let aspect = 0.6;
    let camera = old_cam.frame_sphere(bounds.center(), bounds.half_extents().length(), aspect);
    assert_eq!(camera.forward(), old_cam.forward());
    let view_projection = EditorCamera::projection(aspect) * camera.view();
    for x in [bounds.min().x, bounds.max().x] {
        for y in [bounds.min().y, bounds.max().y] {
            for z in [bounds.min().z, bounds.max().z] {
                let p = view_projection.project_point3(Vec3::new(x, y, z));
                assert!(p.x.abs() <= 1.0 && p.y.abs() <= 1.0 && (0.0..1.0).contains(&p.z));
            }
        }
    }
    assert!(
        shortcut(&mut editor, &mut dock, &ctx, Key::End, Modifiers::NONE)
            .placement
            .drop
    );
    editor.drop_selection_to_surfaces()?;
    let height = |editor: &EditorState, uuid| -> Result<f32> {
        Ok(editor
            .scene()
            .component::<Transform>(editor.resolve(uuid)?)
            .context("fixture transform")?
            .position
            .y)
    };
    assert!((height(&editor, a)? - -0.25).abs() < 1e-6);
    assert!((height(&editor, b)? - -0.25).abs() < 1e-6);
    assert!((height(&editor, c)? - 1.5).abs() < 1e-6);
    editor.undo_or_redo(false)?;
    assert_eq!(
        [
            height(&editor, a)?,
            height(&editor, b)?,
            height(&editor, c)?
        ],
        [6.0, 2.0, 5.0]
    );
    Ok(())
}

#[test]
fn duplicate_prefab_keeps_overrides_and_ordinary_children_but_gets_a_new_instance_id() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let project = engine_project::Project::create(dir.path(), "Placement", None)?;
    let mut editor = EditorState::open_project(project, engine_core::logging::LogBuffer::new(8))?;
    editor.new_scene()?;
    let (_, source) = world_object(
        &mut editor,
        Primitive::Cube,
        "Prefab parent",
        Vec3::ZERO,
        Vec3::ONE,
    )?;
    editor.create_entity(Some(source), Some(Primitive::Sphere))?;
    editor.create_prefab(source, "prefabs/attachment.prefab.ron".parse()?)?;
    let original = editor
        .selected
        .context("prefab instance root is selected")?;
    let original_uuid = editor
        .scene()
        .prefab_instance(original)
        .context("live prefab instance")?
        .instance_uuid;
    let member = |editor: &EditorState, root| -> Result<Entity> {
        let parent = editor.resolve(root)?;
        editor
            .scene()
            .children(parent)
            .and_then(|children| children.0.first().copied())
            .context("prefab child projects into the scene")
    };
    let node = member(&editor, original)?;
    let node_uuid = editor.scene().uuid(node).context("prefab child UUID")?;
    editor.scene_mut().set_tag(node, Tag("Overridden".into()))?;
    editor.create_entity(Some(node_uuid), Some(Primitive::Plane))?;
    let attached_uuid = editor.selected.context("scene child selected")?;
    editor.select(original)?;
    editor.apply_placement_shortcut(PlacementShortcut::Duplicate)?;

    let copy = editor.selected.context("copied prefab root is selected")?;
    assert_ne!(copy, original);
    assert_ne!(
        editor
            .scene()
            .prefab_instance(copy)
            .context("copied prefab remains linked")?
            .instance_uuid,
        original_uuid
    );
    let copied_node = member(&editor, copy)?;
    let copied_node_uuid = editor
        .scene()
        .uuid(copied_node)
        .context("copied prefab child UUID")?;
    assert_eq!(
        editor
            .scene()
            .component::<Tag>(copied_node)
            .context("node tag")?
            .0,
        "Overridden"
    );
    let copied_attachment = editor
        .scene()
        .children(copied_node)
        .and_then(|children| children.0.first().copied())
        .context("copied ordinary child remains attached to prefab node")?;
    assert_ne!(editor.scene().uuid(copied_attachment), Some(attached_uuid));
    assert!(editor.scene().prefab_node(copied_attachment).is_none());

    editor.undo_or_redo(false)?;
    assert!(editor.scene().entity_by_uuid(copy).is_none());
    assert!(editor.scene().entity_by_uuid(original).is_some());
    editor.undo_or_redo(true)?;
    assert_eq!(
        editor.scene().uuid(member(&editor, copy)?),
        Some(copied_node_uuid)
    );
    Ok(())
}
