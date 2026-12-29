//! Linux hover previews (#4875). The title layout works on its own, including
//! on Wayland. Only a successful X11 read makes room for a picture.

use super::{PreviewHost, PreviewView, geo, preview};
use futures::channel::oneshot;
use gpui::{App, BgraImage, Context, ImageFrame, RenderImage, Task};
use rf_win::dock::{layout::Rect, x11::preview::Thumbnails};
use rf_win::thumbs::Bgra;
use std::sync::Arc;
use std::time::Duration;

type Frame = Option<Arc<RenderImage>>;

#[derive(Default)]
pub(super) struct Pictures {
    pub(super) images: Vec<Frame>,
    task: Option<Task<()>>,
}

impl Pictures {
    pub(super) fn stop(&mut self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.task = None;
        self.images.drain(..).flatten()
    }
}

pub(super) fn current_rect(cx: &App, generation: u64) -> Option<Rect> {
    let host = cx.try_global::<PreviewHost>()?;
    (host.shown && host.generation == generation && host.machine.shown().is_some()).then_some(host.rect)
}

fn picture(pixels: Bgra, old: &Frame) -> Frame {
    let image = BgraImage::from_premultiplied_bgra(pixels.width, pixels.height, pixels.data).ok()?;
    // Unchanged windows need neither another GPU upload nor a repaint.
    if let Some(last) = old && last.size(0) == image.size() && last.as_bytes(0) == Some(image.as_bytes()) {
        return Some(last.clone());
    }
    Some(Arc::new(RenderImage::from_frames([ImageFrame { image, delay: Duration::ZERO }])))
}

fn has_room(titles: &preview::Layout, height: f32) -> bool {
    let min_height = (preview::pic_w() * preview::MIN_PIC_RATIO).round();
    titles.size().1 + titles.grid().rows as f32 * min_height <= height
}

fn layout(images: &[Frame], room: (f32, f32)) -> preview::Layout {
    let sizes: Vec<_> = images.iter().map(|image| image.as_ref().map(|image| {
        let size = image.size(0);
        (size.width.0, size.height.0)
    })).collect();
    let layout = preview::layout_in(&sizes, room.0, room.1);
    if sizes.iter().all(Option::is_none) { layout.titles_only() } else { layout }
}

impl PreviewView {
    pub(super) fn watch_x11(
        &mut self,
        generation: u64,
        room: (f32, f32),
        place: impl Fn((f32, f32)) -> Rect + 'static,
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<()>> {
        // On short screens even the minimum picture height could push a
        // row of close buttons outside the work area. Don't read unseen cards.
        if !has_room(&self.layout, room.1) { return None; }
        let (ready, first) = oneshot::channel();
        let mut ready = Some(ready);
        let width = (preview::pic_w() * self.scale).ceil() as u16;
        let mut windows: Vec<_> = self.cards.iter().take(self.layout.grid().shown).map(|c| c.win).collect();
        self.x11.task = Some(cx.spawn(async move |this, cx| {
            let Some(mut source) = cx.background_executor().spawn(async { Thumbnails::open() }).await else { return };
            let mut images = vec![None; windows.len()];
            loop {
                // Only one read in flight. Dropping the task on hide or swap
                // releases the connection and prevents a late frame resurfacing.
                (source, windows, images) = cx.background_executor().spawn(async move {
                    for (&win, slot) in windows.iter().zip(&mut images) {
                        *slot = source.frame(win, width).and_then(|pixels| picture(pixels, slot));
                    }
                    (source, windows, images)
                }).await;
                if !this.update(cx, |view, cx| {
                    let Some(old) = current_rect(cx, generation) else { return false };
                    if view.x11.images == images { return true; }
                    view.layout = layout(&images, room);
                    let rect = place(view.layout.size());
                    if rect != old {
                        cx.global_mut::<PreviewHost>().rect = rect;
                        // Before the first show, show_at takes the new rectangle.
                        if ready.as_ref().is_none_or(|tx| tx.is_canceled()) {
                            geo::reposition(view.hwnd, rect);
                        }
                    }
                    let previous = std::mem::replace(&mut view.x11.images, images.clone());
                    let retired: Vec<_> = previous.into_iter().zip(&images)
                        .filter_map(|(a, b)| if &a == b { None } else { a }).collect();
                    cx.defer(move |cx| retired.into_iter().for_each(|img| cx.drop_image(img, None)));
                    cx.notify();
                    true
                }).unwrap_or(false) { break; }
                if let Some(ready) = ready.take() { let _ = ready.send(()); }
                cx.background_executor().timer(Duration::from_millis(200)).await;
            }
        }));
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_pictures_share_an_atlas_entry_until_the_pixels_change() {
        let pixel = |blue| Bgra { width: 1, height: 1, data: vec![blue, 8, 16, 255] };
        let first = picture(pixel(64), &None);
        assert_eq!(first.as_ref().unwrap().as_bytes(0), Some([64, 8, 16, 255].as_slice()));
        assert_eq!(picture(pixel(64), &first), first);
        assert_ne!(picture(pixel(65), &first), first);
        assert!(picture(Bgra { width: 2, ..pixel(64) }, &first).is_none());
    }

    #[test]
    fn unavailable_windows_keep_their_title_and_place_in_the_group() {
        let room = (1200., 800.);
        let titles = layout(&[None, None], room);
        assert_eq!(titles.row_pic_height(0), 0.);
        let image = ImageFrame::from_bgra(160, 90, vec![255; 160 * 90 * 4], Duration::ZERO).unwrap();
        let mixed = [None, Some(Arc::new(RenderImage::from_frames([image])))];
        let live = layout(&mixed, room);
        assert_eq!(live.grid(), titles.grid());
        assert!(live.row_pic_height(0) > 0.);
        assert_eq!(live.card(1).title, titles.card(1).title);
        assert!(has_room(&titles, live.size().1));
        assert!(!has_room(&titles, titles.size().1));
    }
}
