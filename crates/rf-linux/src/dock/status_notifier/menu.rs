//! AppIndicators export a D-Bus menu rather than drawing their own popup.
//! Read one level on demand. Never execute a command or open a path from a menu.
use super::{ClickKind, Item, Reader, SessionBus, Writer, action};
use std::time::Duration;

const MENU: &str = "com.canonical.dbusmenu";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub checked: bool,
    pub submenu: bool,
    pub separator: bool,
}

fn caption(text: &str) -> String {
    // GTK underscores introduce mnemonics. A doubled underscore is literal.
    let mut chars = text.chars().take(320).peekable();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        if ch == '_' {
            if chars.peek() != Some(&'_') { continue; }
            chars.next();
        }
        if !ch.is_control() { out.push(ch); }
    }
    out
}

fn layout(body: &[u8], le: bool, parent: i32) -> Option<Vec<Entry>> {
    let mut r = Reader::new(body, le);
    r.u32()?; // revision
    r.pad(8)?;
    if r.u32()? as i32 != parent { return None; }
    r.skip_property("a{sv}")?;
    let mut rows = Vec::new();
    let mut left = 512usize;
    r.array(1, |r| {
        left = left.checked_sub(1)?;
        if r.signature()? != "(ia{sv}av)" { return None; }
        r.pad(8)?;
        let mut row = Entry {
            id: r.u32()? as i32, label: String::new(), enabled: true,
            checked: false, submenu: false, separator: false,
        };
        let mut visible = true;
        r.properties(|key, ty, r| {
            match (key, ty) {
                ("label", "s") => row.label = caption(r.string()?),
                ("type", "s") => row.separator = r.string()? == "separator",
                ("visible", "b") => visible = r.u32()? != 0,
                ("enabled", "b") => row.enabled = r.u32()? != 0,
                ("toggle-state", "i") => row.checked = r.u32()? == 1,
                ("children-display", "s") => row.submenu = r.string()? == "submenu",
                _ => r.skip_property(ty)?,
            }
            Some(())
        })?;
        r.skip_property("av")?;
        if visible && (row.separator || !row.label.is_empty()) { rows.push(row); }
        Some(())
    })?;
    Some(rows)
}

fn connection() -> Option<SessionBus> {
    let bus = SessionBus::connect().ok()?;
    bus.stream.set_read_timeout(Some(Duration::from_millis(750))).ok()?;
    Some(bus)
}

impl Item {
    pub fn opens_menu(&self, kind: ClickKind) -> bool {
        self.menu.is_some() && action(kind, self.menu_only || self.menu.as_deref() == Some("/MenuBar")) == Some("ContextMenu")
    }

    /// Run on a background executor. Dynamic submenus may change at AboutToShow.
    pub fn menu_rows(&self, parent: i32) -> Option<Vec<Entry>> {
        let path = self.menu.as_deref()?;
        let mut bus = connection()?;
        let mut w = Writer::new();
        w.u32(parent as u32);
        let serial = bus.send_call(&self.address.owner, path, MENU, "AboutToShow", Some("i"), &w.into_bytes()).ok()?;
        let _ = bus.wait_reply(serial);
        let mut w = Writer::new();
        w.u32(parent as u32);
        w.u32(1);
        w.array(4, |w| for property in ["label", "type", "enabled", "visible", "toggle-state", "children-display"] {
            w.string(property);
        });
        let serial = bus.send_call(&self.address.owner, path, MENU, "GetLayout", Some("iias"), &w.into_bytes()).ok()?;
        let reply = bus.wait_reply(serial).ok()?;
        if reply.signature.as_deref() != Some("u(ia{sv}av)") || reply.sender.as_ref() != Some(&self.address.owner) {
            return None;
        }
        layout(&reply.body, reply.le, parent).filter(|rows| rows.iter().any(|r| !r.separator))
    }

    pub fn select(&self, id: i32) {
        let (Some(path), Some(mut bus)) = (self.menu.as_deref(), connection()) else { return };
        let mut w = Writer::new();
        w.u32(id as u32);
        w.string("clicked");
        w.signature("i");
        w.u32(0);
        w.u32(0);
        if let Ok(serial) = bus.send_call(&self.address.owner, path, MENU, "Event", Some("isvu"), &w.into_bytes()) {
            let _ = bus.wait_reply(serial);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_keeps_disabled_items_but_not_hidden_ones_or_mnemonics() {
        let mut w = Writer::new();
        w.u32(123);
        w.pad(8);
        w.u32(0);
        w.array(8, |_| {});
        w.array(1, |w| {
            for i in 1..=3 {
                w.signature("(ia{sv}av)");
                w.pad(8);
                w.u32(i);
                w.array(8, |w| {
                    w.string("label");
                    w.signature("s");
                    w.string("_Open __demo");
                    w.pad(8);
                    w.string(if i == 2 { "visible" } else { "enabled" });
                    w.signature("b");
                    w.u32(u32::from(i == 1));
                });
                w.array(1, |_| {});
            }
        });
        let data = w.into_bytes();
        let rows = layout(&data, true, 0).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "Open _demo");
        assert!(rows[0].enabled);
        assert_eq!(rows[1].id, 3);
        assert!(!rows[1].enabled);
        assert!(layout(&data, true, 1).is_none());
        assert!(layout(&data[..data.len() - 1], true, 0).is_none());
    }
}
