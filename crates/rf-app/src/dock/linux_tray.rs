//! Linux joins the existing strip and overflow panel at the same boundary
//! as the Windows tray host (#4875). Keep picture conversion off the UI thread.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures::StreamExt;
use gpui::{App, Global, Task};
use rf_win::dock::panel::CloseCause;
use rf_win::dock::status_notifier::{self, Item};
use rf_win::dock::tray_order::StableId;

use super::tray_source::{Bitmap, IconKey, TrayClick, TrayIcon, TraySnapshot};

struct Feed {
    host: status_notifier::Host,
    generation: u64,
    menu: Option<Menu>,
    request: u64,
    icons: Vec<(Item, TrayIcon)>,
    _pump: Task<()>,
}

impl Global for Feed {}

static NEXT: AtomicU64 = AtomicU64::new(1);

fn convert(items: Vec<Item>, old: &[(Item, TrayIcon)]) -> Vec<(Item, TrayIcon)> {
    items.into_iter().map(|it| {
        let previous = old.iter().find(|(item, _)| it.same_registration(item));
        if let Some((item, icon)) = previous && item == &it {
            return (it, icon.clone());
        }
        let key = previous.map_or_else(|| NEXT.fetch_add(1, Ordering::Relaxed), |(_, icon)| icon.key);
        let generation = previous.map_or(1, |(_, icon)| icon.generation + 1);
        let picture = it.picture.as_ref().map(|p| Arc::new(Bitmap {
            width: p.width, height: p.height, rgba: p.rgba.clone(),
        }));
        let id = StableId::from_program(&format!("sni:{}", it.id), 0);
        let icon = TrayIcon { key, generation, picture, tip: it.tip.clone(), id };
        (it, icon)
    }).collect()
}

pub fn on_settings(cx: &mut App) {
    if !cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.shell_tray_host && !s.desktop_only)
        || super::tray_source::simulated()
    {
        stop(cx);
        return;
    }
    if cx.has_global::<Feed>() { return; }
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let mut old = Vec::new();
    let Some(host) = status_notifier::subscribe(move |items| {
        old = convert(items, &old);
        let _ = tx.unbounded_send(old.clone());
    }) else { return };
    let pump = cx.spawn(async move |cx| {
        while let Some(mut icons) = rx.next().await {
            while let Ok(latest) = rx.try_recv() { icons = latest; }
            cx.update(|cx| {
                if cx.has_global::<Feed>() {
                    let feed = cx.global_mut::<Feed>();
                    let gone = feed.menu.as_ref().is_some_and(|m| !icons.iter().any(|(_, i)| i.key == m.key));
                    feed.icons = icons;
                    feed.generation += 1;
                    if gone { super::panel::close(CloseCause::Chosen, cx); }
                    super::tray_strip::layout_changed(cx);
                }
            });
        }
    });
    cx.set_global(Feed { host, generation: 0, menu: None, request: 0, icons: Vec::new(), _pump: pump });
}

pub fn stop(cx: &mut App) {
    if cx.has_global::<Feed>() {
        if super::panel::overflow_rect(cx).is_some() { super::panel::close(CloseCause::Chosen, cx); }
        cx.remove_global::<Feed>();
        super::tray_strip::layout_changed(cx);
    }
}

pub(super) fn snapshot(cx: &App) -> Option<TraySnapshot> {
    let feed = cx.try_global::<Feed>()?;
    Some(TraySnapshot {
        generation: feed.generation,
        icons: feed.icons.iter().map(|(_, icon)| icon.clone()).collect(),
    })
}

pub(super) fn refresh(cx: &App) {
    if let Some(feed) = cx.try_global::<Feed>() { feed.host.refresh(); }
}

fn wheel(delta: gpui::ScrollDelta) -> (i32, bool) {
    // GPUI reports three lines per Linux wheel notch. SNI clients normally
    // expect 120 units, with smaller deltas for a touchpad (#4875).
    let (x, y) = match delta {
        gpui::ScrollDelta::Lines(p) => (p.x, p.y),
        gpui::ScrollDelta::Pixels(p) => (f32::from(p.x) / 16., f32::from(p.y) / 16.),
    };
    let horizontal = x.abs() > y.abs();
    let delta = if horizontal { x } else { y };
    ((delta * 40.).round() as i32, horizontal)
}

pub(super) fn scroll(key: IconKey, delta: gpui::ScrollDelta, cx: &App) -> bool {
    let Some(feed) = cx.try_global::<Feed>() else { return false };
    let Some((item, _)) = feed.icons.iter().find(|(_, icon)| icon.key == key) else { return false };
    let (delta, horizontal) = wheel(delta);
    feed.host.scroll(item, delta, horizontal)
}

#[test]
fn a_notch_and_smooth_horizontal_motion_keep_their_sign_and_axis() {
    use gpui::{ScrollDelta, point, px};
    assert_eq!(wheel(ScrollDelta::Lines(point(0., -3.))), (-120, false));
    assert_eq!(wheel(ScrollDelta::Pixels(point(px(4.), px(0.1)))), (10, true));
}

pub(super) fn opens_menu(key: IconKey, kind: rf_win::dock::tray_strip::ClickKind, cx: &App) -> bool {
    cx.try_global::<Feed>().is_some_and(|feed| feed.icons.iter().any(|(item, icon)| icon.key == key && item.opens_menu(kind)))
}

pub(super) fn deliver(key: IconKey, click: &TrayClick, cx: &mut App) -> bool {
    let Some(feed) = cx.try_global::<Feed>() else { return false };
    let Some((item, _)) = feed.icons.iter().find(|(_, icon)| icon.key == key && icon.id == click.id) else { return false };
    if !item.opens_menu(click.kind) { return feed.host.click(item, click.kind, click.at); }
    open_menu(key, item.clone(), vec![0], click.clone(), cx);
    true
}

struct Menu {
    key: IconKey,
    parents: Vec<i32>,
    click: TrayClick,
    rows: Vec<status_notifier::Entry>,
    cursor: Option<usize>,
}

fn open_menu(key: IconKey, item: Item, parents: Vec<i32>, click: TrayClick, cx: &mut App) {
    let request = NEXT.fetch_add(1, Ordering::Relaxed);
    cx.global_mut::<Feed>().request = request;
    let parent = *parents.last().unwrap_or(&0);
    let fetch = cx.background_executor().spawn(async move { item.menu_rows(parent) });
    cx.spawn(async move |cx| {
        let result = fetch.await;
        cx.update(|cx| {
            let Some(feed) = cx.try_global::<Feed>().filter(|f| f.request == request) else { return };
            let Some((item, _)) = feed.icons.iter().find(|(_, icon)| icon.key == key) else { return };
            let Some(rows) = result else {
                if parent == 0 { feed.host.click(item, click.kind, click.at); }
                return;
            };
            cx.global_mut::<Feed>().menu = Some(Menu { key, parents, click, rows, cursor: None });
            super::tray_tip::block(true, cx);
            if super::panel::overflow_rect(cx).is_none() {
                super::panel::toggle_overflow(cx);
            } else {
                super::tray_strip::layout_changed(cx);
            }
        });
    }).detach();
}

pub(super) fn clear_menu(cx: &mut App) {
    if cx.has_global::<Feed>() {
        let feed = cx.global_mut::<Feed>();
        feed.request = 0;
        if feed.menu.take().is_some() { super::tray_tip::block(false, cx); }
    }
}

pub(super) fn menu_size(cx: &App) -> Option<(f32, f32)> {
    let menu = cx.try_global::<Feed>()?.menu.as_ref()?;
    let back = if menu.parents.len() > 1 { 32. } else { 0. };
    let height = menu.rows.iter().map(|r| if r.separator { 9. } else { 32. }).sum::<f32>();
    let limit = super::host::monitor_work(cx).map_or(500., |(s, work)| work.height() as f32 / s - 120.);
    Some((270., (height + 12. + back).min(limit.max(72.))))
}

fn choose(index: Option<usize>, cx: &mut App) {
    let Some(feed) = cx.try_global::<Feed>() else { return };
    let Some(menu) = &feed.menu else { return };
    let Some((item, _)) = feed.icons.iter().find(|(_, icon)| icon.key == menu.key) else { return };
    let mut parents = menu.parents.clone();
    if let Some(index) = index {
        let Some(row) = menu.rows.get(index).filter(|r| r.enabled && !r.separator) else { return };
        if !row.submenu {
            let (id, item) = (row.id, item.clone());
            super::panel::close(CloseCause::Chosen, cx);
            cx.background_executor().spawn(async move { item.select(id) }).detach();
            return;
        }
        if parents.contains(&row.id) || parents.len() >= 12 { return; }
        parents.push(row.id);
    } else if parents.len() > 1 {
        parents.pop();
    } else {
        super::panel::close(CloseCause::Chosen, cx);
        return;
    }
    open_menu(menu.key, item.clone(), parents, menu.click.clone(), cx);
}

pub(super) fn menu_key(key: &str, cx: &mut App) -> bool {
    let Some(menu) = cx.try_global::<Feed>().and_then(|f| f.menu.as_ref()) else { return false };
    let cursor = menu.cursor;
    match key {
        "escape" | "left" => cx.defer(|cx| choose(None, cx)),
        "enter" | "space" | "right" if cursor.is_some() => cx.defer(move |cx| choose(cursor, cx)),
        "up" | "down" | "tab" => {
            let n = menu.rows.len();
            let next = (1..=n).map(|i| if key == "up" {
                (cursor.unwrap_or(0) + n - i) % n
            } else {
                (cursor.unwrap_or(n - 1) + i) % n
            }).find(|&i| menu.rows[i].enabled && !menu.rows[i].separator);
            if let Some(menu) = &mut cx.global_mut::<Feed>().menu { menu.cursor = next; }
        }
        _ => {}
    }
    true
}

pub(super) fn menu_view(hover: gpui::Hsla, cx: &App) -> Option<gpui::Div> {
    use gpui::*;
    use rf_ui::FluentBuilder as _;
    let menu = cx.try_global::<Feed>()?.menu.as_ref()?;
    let mut list = div().id("sni-menu").size_full().p(px(6.)).overflow_y_scroll();
    if menu.parents.len() > 1 {
        list = list.child(div().id("sni-back").h(px(32.)).px(px(10.)).cursor_pointer().hover(|d| d.bg(hover))
            .on_click(|_, _, cx| cx.defer(|cx| choose(None, cx))).child("←"));
    }
    for (i, row) in menu.rows.iter().enumerate() {
        if row.separator {
            list = list.child(div().h(px(9.)).py(px(4.)).child(div().h(px(1.)).bg(hover)));
            continue;
        }
        list = list.child(div().id(("sni-row", i)).flex().items_center().h(px(32.)).px(px(8.)).rounded(px(6.))
            .when(!row.enabled, |d| d.opacity(0.45))
            .when(menu.cursor == Some(i), |d| d.bg(hover))
            .when(row.enabled, |d| d.cursor_pointer().hover(|d| d.bg(hover))
                .on_click(move |_, _, cx| cx.defer(move |cx| choose(Some(i), cx))))
            .child(div().w(px(18.)).child(if row.checked { "✓" } else { "" }))
            .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
            .when(row.submenu, |d| d.child("›")));
    }
    Some(div().size_full().child(list))
}
