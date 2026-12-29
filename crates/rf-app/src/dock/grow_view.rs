//! What the views of the right island's panels (the control centre, the calendar, the notifications, the tray's overflow) draw while
//! the island's glass has grown into them: the same three things in each, so they are made here once. `grow_host::view_frame` says
//! where the glass is, how much of the panel's content is to be seen and where the island's row is; the view keeps drawing its own
//! body, exactly as it does for an ordinary panel, and hands it to [`body`].
//!
//! * [`wash`]: the panel's fill over its glass, in the glass's rectangle of the moment (the window is bigger than the glass while it
//!   grows). It comes in with the growth, see `Run::wash_alpha`. An ordinary panel paints its fill over the whole window instead.
//! * [`hairline`]: the thin line above the island's row, across the glass.
//! * [`body`]: the panel's own body in its own rectangle of the window (above the island's row and the gap), fading with the motion's
//!   second half. The body is sized to fill its parent, as it is in an ordinary panel's window.

use gpui::*;

use super::grow_host::ViewFrame;
use super::look::Palette;

pub(super) enum Surface {
    Grown,
    Plain,
    #[cfg(target_os = "linux")]
    Popup(rf_win::dock::grow::Frame, Size<Pixels>),
}

/// Native Wayland panels keep their compositor-assigned size. Their
/// background and clipping, not a new surface, follow the motion (#4875).
pub(super) fn panel_frame(
    _id: rf_win::dock::panel::PanelId,
    anim: Option<(std::time::Instant, bool)>,
    grown: bool,
    _window: &Window,
    _cx: &App,
) -> (rf_win::dock::panel::Frame, Surface) {
    use rf_win::dock::panel as geo;
    let still = geo::Frame { opacity: 1.0, drop_px: 0.0, done: true };
    if grown { return (still, Surface::Grown); }
    #[cfg(target_os = "linux")]
    if let Some((frame, done)) = super::panel::popup_frame(_id, _window, _cx) {
        return (geo::Frame { done, ..still }, Surface::Popup(frame, _window.viewport_size()));
    }
    let frame = anim.map_or(still, |(t, opening)| geo::frame(t.elapsed().as_millis() as u32, opening, crate::settings::animations()));
    (frame, Surface::Plain)
}

impl Surface {
    pub fn draw(self, view: Stateful<Div>, fill: Hsla) -> AnyElement {
        match self {
            Self::Grown => view.into_any_element(),
            Self::Plain => {
                #[cfg(target_os = "linux")]
                let view = view.rounded(px(rf_win::dock::layout::panel_radius()));
                view.bg(fill).into_any_element()
            }
            #[cfg(target_os = "linux")]
            Self::Popup(f, size) => {
                let [x, y, w, h] = f.rect;
                // Lay out the content only at its final size. Reflowing on
                // every frame would move the caret and the scroll targets.
                div().relative().size_full().child(
                    div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
                        .rounded(px(f.radius)).overflow_hidden().bg(fill.opacity(f.u))
                        .child(view.absolute().left(px(-x)).top(px(-y)).w(size.width).h(size.height).opacity(f.content)),
                ).into_any_element()
            }
        }
    }
}

/// The panel's fill, over the glass of the moment. `fill` is `glass_watch::panel_fill(dark, g.plain)`.
pub fn wash(g: &ViewFrame, fill: Hsla) -> Div {
    div().absolute().left(px(g.wash[0])).top(px(g.wash[1])).w(px(g.wash[2])).h(px(g.wash[3])).rounded(px(g.wash_radius)).bg(fill.opacity(g.wash_alpha))
}

/// The line above the island's row, as wide as the glass is at this moment, as faint as the content is. `None` for a panel with a row
/// of its own.
pub fn hairline(g: &ViewFrame, pal: Palette) -> Option<Div> {
    g.line_y.map(|y| div().absolute().left(px(g.wash[0])).top(px(y)).w(px(g.wash[2])).h(px(rf_win::dock::startpage::DIVIDER_H)).bg(pal.separator().hsla()).opacity(g.content))
}

/// The panel's body in its rectangle of the window, with the content's opacity of the moment.
pub fn body(g: &ViewFrame, body: impl IntoElement) -> Div {
    div().absolute().left(px(g.area[0])).top(px(g.area[1])).w(px(g.area[2])).h(px(g.area[3])).opacity(g.content).child(body)
}
