//! Without a compositor, transparent pixels in an ARGB window show up
//! black. Clip the window to the dock and any magnified icons so the
//! desktop stays visible through the empty headroom (#4875).

use std::sync::{OnceLock, mpsc};
use x11rb::connection::Connection;
use x11rb::protocol::{shape, xproto::{ClipOrdering, ConnectionExt as _, Rectangle}};
use super::{hit::{Part, RoundRect}, layout::Rect, x11};

static SHAPES: OnceLock<mpsc::Sender<(u32, Vec<Part>)>> = OnceLock::new();

pub(super) fn prepare() {
    // XWayland surfaces are always composited. Keep their alpha and
    // antialiasing even when nobody claims X11's compositor selection.
    if SHAPES.get().is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) { return; }
    let Ok(conn) = x11::conn() else { return };
    let Ok(selection) = x11::atom("_NET_WM_CM_S0") else { return };
    let Some(owner) = conn.get_selection_owner(selection).ok().and_then(|q| q.reply().ok()) else { return };
    if owner.owner != x11rb::NONE || shape::query_version(conn).ok().and_then(|q| q.reply().ok()).is_none() { return; }
    // Changes must reach the X server in frame order without waiting for
    // it on the UI thread. Only changed shapes are sent.
    let (tx, rx) = mpsc::channel::<(u32, Vec<Part>)>();
    if std::thread::Builder::new().name("dock-shape".into()).spawn(move || {
        for (window, parts) in rx {
            let rects = rectangles(&parts);
            if let Ok(cookie) = shape::rectangles(conn, shape::SO::SET, shape::SK::BOUNDING, ClipOrdering::UNSORTED, window, 0, 0, &rects) {
                cookie.ignore_error();
                if conn.flush().is_err() { break; }
            }
        }
    }).is_ok() {
        let _ = SHAPES.set(tx);
    }
}

pub fn active() -> bool {
    SHAPES.get().is_some()
}

pub fn clip(hwnd: isize, parts: &[Part]) {
    if let Some(tx) = SHAPES.get() && let Ok(window) = u32::try_from(hwnd) && window != 0 {
        let _ = tx.send((window, parts.to_vec()));
    }
}

/// Use the painted bounds, without the extra pixels around pointer targets.
/// Raised icons get a small rounded backing in the dock's own colour.
pub fn outline(glass: [f32; 4], radius: f32, boxes: &[[f32; 4]], square_end: bool, bar: Option<Rect>) -> Vec<Part> {
    let rect = |[x, y, w, h]: [f32; 4]| Rect::new(x.round() as i32, y.round() as i32, (x + w).round() as i32, (y + h).round() as i32);
    let mut parts = Vec::with_capacity(1 + boxes.len());
    if let Some(strip) = bar {
        parts.push(Part::Rect(strip));
    } else {
        parts.push(Part::Round(RoundRect { rect: rect(glass), radius: radius.round() as i32 }));
    }
    for (i, &b) in boxes.iter().enumerate() {
        let r = rect(b);
        if square_end && i + 1 == boxes.len() {
            parts.push(Part::Rect(r));
        } else {
            parts.push(Part::Round(RoundRect { rect: r, radius: r.width().min(r.height()) / 5 }));
        }
    }
    parts
}

fn rectangle(r: Rect) -> Option<Rectangle> {
    if r.width() <= 0 || r.height() <= 0 { return None; }
    Some(Rectangle {
        x: r.left.try_into().ok()?, y: r.top.try_into().ok()?,
        width: r.width().try_into().ok()?, height: r.height().try_into().ok()?,
    })
}

fn rectangles(parts: &[Part]) -> Vec<Rectangle> {
    let mut out = Vec::new();
    for &part in parts {
        let round = match part {
            Part::Rect(r) => { out.extend(rectangle(r)); continue; }
            Part::Round(round) => round,
        };
        let r = round.rect;
        let radius = round.radius.min(r.width() / 2).min(r.height() / 2).max(0);
        out.extend(rectangle(Rect::new(r.left, r.top + radius, r.right, r.bottom - radius)));
        for row in 0..radius {
            let k = radius as f32;
            let dy = k - row as f32 - 0.5;
            let inset = (k - (k * k - dy * dy).sqrt()).round() as i32;
            for y in [r.top + row, r.bottom - row - 1] {
                out.extend(rectangle(Rect::new(r.left + inset, y, r.right - inset, y + 1)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_keeps_raised_icons_but_no_empty_headroom() {
        let strip = Rect::new(0, 53, 853, 109);
        let bar = |boxes: &[[f32; 4]]| rectangles(&outline([310., 52., 100., 56.], 18., boxes, false, Some(strip)));
        let rows = bar(&[]);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!((r.x, r.y, r.width, r.height), (0, 53, 853, 56));
        let raised = bar(&[[355., 28., 65., 75.]]);
        assert!(raised.iter().any(|r| r.y == 28 && r.x > 355));
        assert!(!raised.iter().any(|r| r.y < 28));
        assert!(rectangles(&[Part::Rect(Rect::default())]).is_empty());
    }

    #[test]
    fn a_rounded_island_keeps_its_corners_clear() {
        let p = outline([10., 5., 64., 48.], 12., &[], false, None);
        let rows = rectangles(&p);
        for y in 0..58 {
            for x in 0..84 {
                let drawn = rows.iter().any(|r| Rect::from_xywh(r.x.into(), r.y.into(), r.width.into(), r.height.into()).contains(x, y));
                let glass = Part::Round(RoundRect { rect: Rect::new(10, 5, 74, 53), radius: 12 });
                assert_eq!(drawn, super::super::hit::takes_pointer(&[glass], x, y), "{x} {y}");
            }
        }
    }
}
