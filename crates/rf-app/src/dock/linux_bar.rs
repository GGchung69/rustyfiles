//! On Wayland the compositor chooses the stacking order of layer surfaces.
//! Draw one part of the bar in each island's existing window so the bar
//! cannot cover another island or take its clicks. The layout uses logical
//! coordinates on Wayland and device pixels on X11 (#4875).

use gpui::{App, Bounds, Div, InteractiveElement, MouseButton, Pixels, Styled, div, point, px, size};
use rf_win::dock::layout::{DockEdge, Placements, Rect, edge_axes, edge_axes_back};

use super::{Geo, Host, Kind, MonId, Prefs, shift_rect};
use crate::dock::{backdrop, linux, plan, thin};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bar([Rect; 3]);

impl Geo {
    pub(super) fn styled(mut self, prefs: &Prefs, area: Rect, screen: Rect) -> Self {
        let edge = prefs.position;
        let layers = linux::wayland();
        if prefs.reserve && prefs.maximized_backdrop.is_on() && !prefs.unified {
            let depth = super::band_thickness_for(self.unit, self.side_unit, edge.is_vertical(), prefs.window_titles);
            let a = edge_axes(area, edge);
            let band = Rect::new(a.left, (a.bottom - depth).max(a.top), a.right, a.bottom);
            self.bar = Some(split(&mut self.placements, band, self.merged, edge, layers));
        }
        if layers {
            // Keep the middle layer centred with its single exclusive edge.
            linux::layer_windows(&mut self.placements, screen, edge);
        }
        self
    }
}

// No backdrop window is created or destroyed on Linux. A change to the
// style alone must resize the three existing windows too (#4875).
pub(super) fn layout_changed(old: &Prefs, new: &Prefs) -> bool {
    let style = |p: &Prefs| (p.reserve && p.maximized_backdrop.is_on(), p.backdrop_always, p.hide_maximized, p.window_titles);
    style(old) != style(new)
}

fn split(p: &mut Placements, band: Rect, merged: bool, edge: DockEdge, layers: bool) -> Bar {
    // Each Wayland surface is rasterized separately. Round out into the
    // gap so the seams land on whole pixels at 125%, 150% and 175%.
    let align = |n: i32| if layers { (n + 3) & !3 } else { n };
    let middle = edge_axes(p.middle.glass, edge);
    let lead = edge_axes(p.left.glass, edge).right;
    let trail = edge_axes(p.right.glass, edge).left;
    let left = if merged { band.left } else {
        (band.left + align(lead - band.left)).min(middle.left.max(lead)).clamp(band.left, band.right)
    };
    let right = (band.right - align(band.right - trail)).max(middle.right.min(trail)).clamp(left, band.right);
    let mut ranges = [band; 3];
    for (i, (place, x, end)) in [
        (&mut p.left, band.left, left),
        (&mut p.middle, left, right),
        (&mut p.right, right, band.right),
    ].into_iter().enumerate() {
        let strip = edge_axes_back(Rect::new(x, band.top, end, band.bottom), edge);
        ranges[i] = strip;
        if end <= x { continue; }
        // In an uncomposited X11 session an overlapping transparent margin
        // is black. Keep headroom for magnification, but stop each window at
        // its seam, even if a neighbour is raised by a click.
        let r = edge_axes(place.window, edge);
        let glass = edge_axes(place.glass, edge);
        let bottom = r.bottom.max(band.bottom);
        let top = bottom - align(bottom - r.top.min(band.top));
        place.window = edge_axes_back(Rect::new(x.min(glass.left), top, end.max(glass.right), bottom), edge);
    }
    Bar(ranges)
}

pub(in crate::dock) fn part(mon: MonId, kind: Kind, cx: &App) -> Option<Rect> {
    let host = cx.try_global::<Host>()?;
    let geo = host.dock(mon)?.geo?;
    let bar = geo.bar?;
    let prefs = &host.prefs;
    let maximized = if prefs.hide_maximized { thin::is_zoomed_on(mon, cx) } else { thin::is_maximized_on(mon, cx) };
    if !rf_win::dock::band_backdrop::wanted(prefs.reserve, false, false, maximized, prefs.backdrop_always, prefs.hide_maximized) {
        return None;
    }
    let window = geo.placement(kind).window;
    Some(shift_rect(bar.0[kind as usize], (-window.left, -window.top)))
}

pub(super) fn bounds(rect: Rect, scale: f32, (x, y): (f32, f32)) -> Bounds<Pixels> {
    let (l, t, w, h) = plan::logical(rect, scale);
    Bounds::new(point(px(l + x), px(t + y)), size(px(w), px(h)))
}

pub(super) fn background(mon: MonId, kind: Kind, cx: &App) -> Option<Div> {
    let strip = part(mon, kind, cx)?;
    let dock = cx.try_global::<Host>()?.dock(mon)?;
    let geo = dock.geo?;
    let fill = dock.placed_of(kind)?.glass.borrow().palette(backdrop::now_ms()).fallback_fill().hsla();
    let rect = geo.placement(kind).window;
    let b = bounds(strip, geo.scale, (0., 0.));
    let scale = geo.scale;
    Some(div().absolute().left(b.origin.x).top(b.origin.y).w(b.size.width).h(b.size.height).bg(fill)
        .on_mouse_up(MouseButton::Right, move |ev, _, cx| {
            let x = rect.left + (f32::from(ev.position.x) * scale).round() as i32;
            let y = rect.top + (f32::from(ev.position.y) * scale).round() as i32;
            if !super::current_glass_rect_on(mon, kind, cx).is_some_and(|r| r.contains(x, y)) {
                super::open_backdrop_menu(mon, x, y, cx);
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_win::dock::layout::Placement;
    use crate::settings::{DockMaximizedBackdrop, Settings};

    #[test]
    fn switching_bar_styles_without_resizing_still_changes_the_windows() {
        let islands = Prefs::of(&Settings::default());
        let conditional = Prefs { maximized_backdrop: DockMaximizedBackdrop::MergeBar, ..islands.clone() };
        let solid = Prefs { backdrop_always: true, maximized_backdrop: DockMaximizedBackdrop::Solid, ..islands.clone() };
        let titles = Prefs { window_titles: true, ..solid.clone() };
        for (from, to) in [(&islands, &conditional), (&islands, &solid), (&conditional, &solid), (&solid, &titles)] {
            assert!(super::super::changes(from, to).side);
            assert!(super::super::changes(to, from).side);
        }
        assert!(super::super::changes(&solid, &titles).reserve);
        assert!(!super::super::changes(&solid, &solid).side);
    }

    #[test]
    fn x11_does_not_raise_a_transparent_margin_over_the_next_section() {
        let place = |x, w| Placement {
            glass: Rect::from_xywh(x, 946, w, 48),
            window: Rect::from_xywh(x - 4, 942, w + 8, 56),
        };
        let mut p = Placements { left: place(12, 274), middle: place(550, 300), right: place(1139, 249) };
        p.middle.window = Rect::new(506, 889, 894, 998);
        split(&mut p, Rect::new(0, 942, 1400, 998), false, DockEdge::Bottom, false);
        assert_eq!(p.left.window.right, p.middle.window.left);
        assert_eq!(p.middle.window.right, p.right.window.left);
        assert_eq!(p.middle.window.top, 889);
    }

    #[test]
    fn layer_surfaces_keep_the_seams_on_device_pixels_at_fractional_scales() {
        for edge in [DockEdge::Top, DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let band = Rect::new(-1280, -48, 0, 0);
            let place = |x, w, h: i32| Placement {
                window: edge_axes_back(Rect::from_xywh(x - 4, -h, w + 8, h), edge),
                glass: edge_axes_back(Rect::from_xywh(x, -44, w, 40), edge),
            };
            let mut p = Placements { left: place(-1270, 235, 48), middle: place(-685, 96, 93), right: place(-223, 213, 48) };
            let Bar(strips) = split(&mut p, band, false, edge, true);
            linux::layer_windows(&mut p, edge_axes_back(Rect::new(-1280, -800, 0, 0), edge), edge);
            for (strip, place) in strips.into_iter().zip([p.left, p.middle, p.right]) {
                assert!(place.window.covers(&strip) && place.window.covers(&place.glass));
                let w = edge_axes(place.window, edge);
                let s = edge_axes(strip, edge);
                for n in [w.width(), w.height(), s.left - w.left, s.right - w.left] {
                    for scale in [1.25_f32, 1.5, 1.75] {
                        assert_eq!((n as f32 * scale).fract(), 0., "{edge:?} {scale} {w:?} {s:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn each_bar_pixel_has_one_owner_on_every_monitor_edge() {
        for edge in [DockEdge::Top, DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            for merged in [true, false] {
                let band = Rect::new(-1365, -81, 0, 0);
                let place = |x, w| {
                    let r = edge_axes_back(Rect::from_xywh(x, -66, w, 52), edge);
                    Placement { window: r, glass: r }
                };
                let mut p = Placements { left: place(-1351, 218), middle: place(-882, 372), right: place(-236, 199) };
                let old = p;
                let Bar(parts) = split(&mut p, band, merged, edge, false);
                let [l, m, r] = parts.map(|r| edge_axes(r, edge));
                assert_eq!((l.left, l.right, m.right, r.right), (band.left, m.left, r.left, band.right));
                assert_eq!(l.width() == 0, merged);
                for (s, actual, original) in [(l, p.left, old.left), (m, p.middle, old.middle), (r, p.right, old.right)] {
                    assert_eq!(actual.glass, original.glass);
                    assert_eq!((s.top, s.bottom), (band.top, band.bottom));
                    let w = edge_axes(actual.window, edge);
                    assert!(s.width() == 0 || (w.left <= s.left && w.right >= s.right && w.bottom >= s.bottom && w.top <= s.top));
                }
            }
        }
    }
}
