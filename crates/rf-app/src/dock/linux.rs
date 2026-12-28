//! The compositor controls placement and stacking on Wayland. Keep the changing size of each
//! island separate from its fixed anchor, and reserve the edge only once per monitor (#4875).

use gpui::{App, Bounds, DisplayId, Pixels, Window, WindowKind, point, px, size};
use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use rf_win::dock::{Rect, hit, layout::DockEdge};
use super::host::Kind;

pub(super) fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

/// Two outputs can report identical bounds. Select the output by its GPUI id, even if it
/// was connected after startup or has the same resolution as another monitor.
pub(super) fn display_for(name: Option<&str>, cx: &App) -> Option<DisplayId> {
    let monitors = rf_win::dock::monitors::displays();
    let name = name.or_else(|| monitors.iter().find(|m| m.primary).map(|m| m.name.as_str()))?;
    let id = name.strip_prefix("display-")?.parse::<u64>().ok()?;
    cx.displays().into_iter().map(|d| d.id()).find(|&d| u64::from(d) == id)
}

pub(super) fn rect_of(b: Bounds<Pixels>) -> Rect {
    let (x, y) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    Rect::new(x.round() as i32, y.round() as i32, (x + w).round() as i32, (y + h).round() as i32)
}

fn anchor(kind: Kind, edge: DockEdge) -> Anchor {
    let normal = match edge {
        DockEdge::Top => Anchor::TOP,
        DockEdge::Bottom => Anchor::BOTTOM,
        DockEdge::Left => Anchor::LEFT,
        DockEdge::Right => Anchor::RIGHT,
    };
    // A single edge both centres the middle island and allows an exclusive zone even on
    // compositors without layer-shell v5's set_exclusive_edge request.
    normal | match kind {
        Kind::Middle => Anchor::empty(),
        Kind::Left if edge.is_vertical() => Anchor::TOP,
        Kind::Right if edge.is_vertical() => Anchor::BOTTOM,
        Kind::Left => Anchor::LEFT,
        Kind::Right => Anchor::RIGHT,
    }
}

pub(super) fn island(kind: Kind, rect: Rect, monitor: Rect, edge: DockEdge, scale: f32) -> WindowKind {
    if !wayland() {
        return WindowKind::Normal;
    }
    let anchor = anchor(kind, edge);
    let gap = |side, margin: i32| px(if anchor.contains(side) { margin as f32 / scale } else { 0. });
    WindowKind::LayerShell(LayerShellOptions {
        namespace: "rustyfiles-dock".into(),
        layer: Layer::Overlay,
        anchor,
        // The centre gets the actual band when the settings and monitor layout are ready.
        exclusive_zone: Some(px(-1.)),
        exclusive_edge: None,
        margin: Some((
            gap(Anchor::TOP, rect.top - monitor.top), gap(Anchor::RIGHT, monitor.right - rect.right),
            gap(Anchor::BOTTOM, monitor.bottom - rect.bottom), gap(Anchor::LEFT, rect.left - monitor.left),
        )),
        keyboard_interactivity: KeyboardInteractivity::None,
    })
}

/// Leave the empty area above the app icons available to the window behind the Dock.
pub(super) fn input_region(window: &Window, parts: &[hit::Part], scale: f32) {
    let regions: Vec<_> = parts.iter().map(|p| {
        let r = match p { hit::Part::Round(round) => round.rect, hit::Part::Rect(r) => *r };
        let (x, y, w, h) = super::plan::logical(r, scale);
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }).collect();
    window.set_input_region(Some(&regions));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_centred_island_reserves_each_edge_and_the_sides_stay_at_its_ends() {
        for edge in [DockEdge::Top, DockEdge::Left, DockEdge::Right, DockEdge::Bottom] {
            let middle = anchor(Kind::Middle, edge);
            assert_eq!(middle.bits().count_ones(), 1);
            assert_eq!(anchor(Kind::Left, edge) & anchor(Kind::Right, edge), middle);
            assert_eq!(anchor(Kind::Left, edge).bits(), rf_win::dock::island::layer_shell_anchor(edge));
        }
    }
}
