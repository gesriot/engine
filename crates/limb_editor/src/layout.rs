//! Panels and window place, kept between launches with the user's own data.

use std::{fs, io, path::Path};

use anyhow::{Result, ensure};
use egui_dock::{DockState, Node, NodeIndex, Split, Tree};
use serde::{Deserialize, Serialize};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    window::Window,
};

use crate::{dock::Tab, document_files::write_set};

const FILE: &str = "editor-layout.ron";
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Layout {
    version: u32,
    pub(crate) window: WindowPlace,
    pub(crate) panels: Panels,
}

impl Layout {
    pub(crate) fn new(window: WindowPlace, panels: Panels) -> Self {
        Self {
            version: VERSION,
            window,
            panels,
        }
    }

    /// The standard layout replaces one that is missing or cannot be used.
    pub(crate) fn load(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let standard = || Self::new(WindowPlace::default(), Panels::default());
        let read = match fs::read(&path) {
            Ok(bytes) => Self::parse(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return standard(),
            Err(error) => Err(error.into()),
        };
        read.unwrap_or_else(|error| {
            tracing::warn!(
                path = %path.display(),
                error = %format_args!("{error:#}"),
                "Could not use the saved layout; opening the standard one"
            );
            standard()
        })
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let layout: Self = ron::de::from_bytes(bytes)?;
        ensure!(
            layout.version == VERSION,
            "unknown version {}",
            layout.version
        );
        layout.panels.check()?;
        Ok(layout)
    }

    pub(crate) fn save(&self, dir: &Path) -> Result<()> {
        let text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())?;
        write_set(vec![(dir.join(FILE), text.into_bytes())])
    }
}

/// How the dock is divided. Every tab is in it exactly once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Panels {
    Tabs {
        tabs: Vec<Tab>,
        active: usize,
    },
    Split {
        side_by_side: bool,
        /// The part of the area that belongs to `first`.
        fraction: f32,
        first: Box<Panels>,
        second: Box<Panels>,
    },
}

impl Default for Panels {
    fn default() -> Self {
        let tabs = |tabs: &[Tab]| {
            Box::new(Self::Tabs {
                tabs: tabs.to_vec(),
                active: 0,
            })
        };
        let row = |fraction, first, second| {
            Box::new(Self::Split {
                side_by_side: true,
                fraction,
                first,
                second,
            })
        };
        let documents = tabs(&[Tab::Viewport, Tab::Dialogue, Tab::Blueprint, Tab::Item]);
        let scene = row(0.72, documents, tabs(&[Tab::Inspector]));
        Self::Split {
            side_by_side: false,
            fraction: 0.74,
            first: row(0.19, tabs(&[Tab::Hierarchy]), scene),
            second: tabs(&[
                Tab::Assets,
                Tab::Console,
                Tab::Problems,
                Tab::Stats,
                Tab::GameState,
            ]),
        }
    }
}

impl Panels {
    pub(crate) fn from_dock(state: &DockState<Tab>) -> Self {
        Self::read(state.main_surface(), NodeIndex::root()).unwrap_or_default()
    }

    fn read(tree: &Tree<Tab>, node: NodeIndex) -> Option<Self> {
        let (split, side_by_side) = match tree.iter().nth(node.0)? {
            Node::Empty => return None,
            Node::Leaf(leaf) => {
                // Documents are not reopened, so the scene is in front.
                let viewport = leaf.tabs.iter().position(|tab| *tab == Tab::Viewport);
                return Some(Self::Tabs {
                    tabs: leaf.tabs.clone(),
                    active: viewport.unwrap_or(leaf.active.0),
                });
            }
            Node::Horizontal(split) => (split, true),
            Node::Vertical(split) => (split, false),
        };
        Some(Self::Split {
            side_by_side,
            fraction: split.fraction,
            first: Box::new(Self::read(tree, node.left())?),
            second: Box::new(Self::read(tree, node.right())?),
        })
    }

    pub(crate) fn to_dock(&self) -> DockState<Tab> {
        let mut state = DockState::new(self.first_tabs().to_vec());
        self.divide(state.main_surface_mut(), NodeIndex::root());
        state
    }

    /// `node` is a leaf with the first tabs of these panels.
    fn divide(&self, tree: &mut Tree<Tab>, node: NodeIndex) {
        match self {
            Self::Tabs { active, .. } => {
                if let Err(error) = tree.set_active_tab(node, *active) {
                    tracing::error!(%error, "Could not activate a restored tab");
                }
            }
            Self::Split {
                side_by_side,
                fraction,
                first,
                second,
            } => {
                let direction = if *side_by_side {
                    Split::Right
                } else {
                    Split::Below
                };
                let new = Node::leaf_with(second.first_tabs().to_vec());
                let [old, new] = tree.split(node, direction, *fraction, new);
                first.divide(tree, old);
                second.divide(tree, new);
            }
        }
    }

    fn first_tabs(&self) -> &[Tab] {
        match self {
            Self::Tabs { tabs, .. } => tabs,
            Self::Split { first, .. } => first.first_tabs(),
        }
    }

    fn check(&self) -> Result<()> {
        let (mut tabs, mut standard) = (Vec::new(), Vec::new());
        self.collect(&mut tabs)?;
        Self::default().collect(&mut standard)?;
        ensure!(
            tabs.len() == standard.len() && standard.iter().all(|tab| tabs.contains(tab)),
            "the tabs are not those of this editor"
        );
        Ok(())
    }

    fn collect(&self, out: &mut Vec<Tab>) -> Result<()> {
        match self {
            Self::Tabs { tabs, active } => {
                ensure!(*active < tabs.len(), "no tab {active} in a panel");
                out.extend(tabs);
            }
            Self::Split {
                fraction,
                first,
                second,
                ..
            } => {
                ensure!(
                    *fraction > 0.0 && *fraction < 1.0,
                    "a panel takes {fraction} of its area"
                );
                first.collect(out)?;
                second.collect(out)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WindowPlace {
    pub(crate) maximized: bool,
    /// The place of the window when it is not maximized, once it had one.
    restored: Option<Area>,
}

impl Default for WindowPlace {
    fn default() -> Self {
        Self {
            maximized: true,
            restored: None,
        }
    }
}

impl WindowPlace {
    pub(crate) fn record(&mut self, window: &Window) {
        self.maximized = window.is_maximized();
        // winit opens a macOS window by the place of its content, not its frame.
        let position = if cfg!(target_os = "macos") {
            window.inner_position()
        } else {
            window.outer_position()
        };
        if !self.maximized
            && window.fullscreen().is_none()
            && let Ok(position) = position
        {
            self.restored = Some(Area::new(position, window.inner_size()));
        }
    }

    /// Where to open the window so that it is on one of the screens.
    pub(crate) fn restored_on(&self, screens: &[Area]) -> Option<Area> {
        self.restored?.fit(screens)
    }
}

/// Physical pixels of the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Area {
    position: [i32; 2],
    size: [u32; 2],
}

impl Area {
    pub(crate) fn new(position: PhysicalPosition<i32>, size: PhysicalSize<u32>) -> Self {
        Self {
            position: position.into(),
            size: size.into(),
        }
    }

    pub(crate) fn position(&self) -> PhysicalPosition<i32> {
        self.position.into()
    }

    pub(crate) fn size(&self) -> PhysicalSize<u32> {
        self.size.into()
    }

    /// Start and end along one axis.
    fn span(&self, axis: usize) -> (i64, i64) {
        let start = i64::from(self.position[axis]);
        (start, start + i64::from(self.size[axis]))
    }

    fn shared_with(&self, other: &Self) -> i64 {
        let shared = [0, 1].map(|axis| {
            let ((a, b), (c, d)) = (self.span(axis), other.span(axis));
            (b.min(d) - a.max(c)).max(0)
        });
        shared[0] * shared[1]
    }

    /// Keeps a window that is on one screen. Another one is moved to the
    /// screen it shares most with and made small enough for it.
    fn fit(self, screens: &[Self]) -> Option<Self> {
        // Windows counts the invisible resize border in the position.
        const BORDER: u32 = 16;
        let border = i64::from(BORDER);
        let inside = |screen: &Self| {
            [0, 1].into_iter().all(|axis| {
                let ((start, end), (from, to)) = (self.span(axis), screen.span(axis));
                start >= from - border && end <= to + border
            })
        };
        if screens.iter().any(inside) {
            return Some(self);
        }
        let screen = screens
            .iter()
            .max_by_key(|screen| self.shared_with(screen))?;
        let [width, height] = screen.size;
        // Leave room for the borders, the title bar and the taskbar.
        let room = [width.saturating_sub(BORDER), height - height / 10];
        let mut fitted = self;
        for (axis, room) in room.into_iter().enumerate() {
            let size = self.size[axis].min(room);
            let from = i64::from(screen.position[axis]);
            let start = self
                .span(axis)
                .0
                .clamp(from, from + i64::from(room) - i64::from(size));
            fitted.position[axis] = i32::try_from(start).ok()?;
            fitted.size[axis] = size;
        }
        Some(fitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: i32, y: i32, width: u32, height: u32) -> Area {
        Area::new((x, y).into(), (width, height).into())
    }

    /// Hierarchy under the documents, and Console in front of the others.
    fn rearranged() -> DockState<Tab> {
        let mut state = Panels::default().to_dock();
        let hierarchy = state.find_tab(&Tab::Hierarchy).expect("standard tab");
        let viewport = state.find_tab(&Tab::Viewport).expect("standard tab");
        state.move_tab(
            hierarchy,
            egui_dock::TabDestination::Node(
                viewport.node_path(),
                egui_dock::TabInsert::Split(Split::Below),
            ),
        );
        for tab in [Tab::Console, Tab::Dialogue] {
            let path = state.find_tab(&tab).expect("standard tab");
            state.set_active_tab(path).expect("the path was just found");
        }
        state
    }

    #[test]
    fn layout_survives_a_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let standard = Layout::new(WindowPlace::default(), Panels::default());
        assert_eq!(Layout::load(dir.path()), standard, "nothing saved yet");

        let panels = Panels::from_dock(&rearranged());
        assert_ne!(panels, standard.panels);
        let window = WindowPlace {
            maximized: false,
            restored: Some(area(-8, 0, 1366, 768)),
        };
        let saved = Layout::new(window, panels);
        saved.save(dir.path())?;
        let loaded = Layout::load(dir.path());
        assert_eq!(loaded, saved);

        let mut state = loaded.panels.to_dock();
        assert_eq!(Panels::from_dock(&state), saved.panels);
        let active = |state: &DockState<Tab>, tab| {
            state.iter_leaves().any(|(_, leaf)| {
                leaf.tabs.iter().position(|other| *other == tab) == Some(leaf.active.0)
            })
        };
        assert!(active(&state, Tab::Console));
        // No dialogue is open after a restart.
        assert!(active(&state, Tab::Viewport) && !active(&state, Tab::Dialogue));

        state = Panels::default().to_dock();
        assert_eq!(Panels::from_dock(&state), standard.panels);
        Ok(())
    }

    #[test]
    fn unusable_layout_files_open_the_standard_layout() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let standard = Layout::new(WindowPlace::default(), Panels::default());
        standard.save(dir.path())?;
        let text = fs::read_to_string(&path)?;
        let edit = |from: &str, to: &str| {
            assert!(text.contains(from), "{from}");
            text.replacen(from, to, 1)
        };
        let broken = [
            text[..text.len() / 2].to_owned(),
            String::new(),
            "\u{0}\u{1}".into(),
            edit("version: 1", "version: 0"),
            edit("version: 1", "version: 2"),
            edit("Item", "Removed"),
            edit("Item", "Viewport"),
            edit("Item,", ""),
            edit("fraction: 0.74", "fraction: 0.0"),
            edit("fraction: 0.74", "fraction: 7.4"),
            edit("fraction: 0.74", "fraction: NaN"),
            edit("active: 0", "active: 9"),
        ];
        for text in broken {
            assert!(Layout::parse(text.as_bytes()).is_err(), "{text}");
            fs::write(&path, &text)?;
            assert_eq!(Layout::load(dir.path()), standard);
        }
        Ok(())
    }

    #[test]
    fn windows_open_on_a_screen() {
        let screens = [area(0, 0, 1920, 1080), area(1920, -200, 2560, 1440)];
        let fit = |window: Area| window.fit(&screens);
        // Left as they were, also when snapped to an edge or under the taskbar.
        for kept in [
            area(100, 50, 1280, 720),
            area(-8, 0, 966, 1040),
            area(1912, -200, 1280, 1400),
        ] {
            assert_eq!(fit(kept), Some(kept));
        }
        // Partly outside, on a screen that is gone, larger than any screen.
        assert_eq!(fit(area(-500, 900, 800, 600)), Some(area(0, 372, 800, 600)));
        assert_eq!(
            fit(area(9000, 100, 800, 600)),
            Some(area(3664, 100, 800, 600))
        );
        assert_eq!(
            fit(area(10, 10, 9000, 9000)),
            Some(area(1920, -200, 2544, 1296))
        );
        for far in [i32::MIN, i32::MAX] {
            let window = fit(area(far, far, u32::MAX, 1)).expect("there are screens");
            assert!(screens.iter().any(|screen| window.shared_with(screen) > 0));
        }
        assert_eq!(area(0, 0, 800, 600).fit(&[]), None);
    }
}
