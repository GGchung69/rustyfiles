//! Wayland open windows through wlr-foreign-toplevel-management, and the actions on them.
//!
//! One background thread owns the Wayland connection and event queue: it binds `zwlr_foreign_toplevel_manager_v1` and
//! `wl_seat`, applies the toplevel title/app_id/state/done/closed events to a live list and publishes a copy for the task
//! list; requests (activate, minimize, close) arrive on a channel. When the compositor has no such global, or the connection
//! fails, the list stays empty. Plasma uses KWin scripting. On GNOME, an optional extension supplements XWayland.

mod bridge;
pub(super) use bridge::stop as stop_script;

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex, OnceLock};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{Event as HandleEvent, ZwlrForeignToplevelHandleV1};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{self, Event as ManagerEvent, ZwlrForeignToplevelManagerV1};

use super::Task;

/// The task-list backend is Wayland when `WAYLAND_DISPLAY` names a non-empty socket.
pub(crate) fn uses_wayland(wayland_display: Option<&OsStr>) -> bool {
    wayland_display.is_some_and(|v| !v.is_empty())
}

/// The dock needs a panel surface, not just a regular Wayland toplevel (#4875).
/// Check the registry once, before GPUI starts. Never take its inherited socket.
pub(super) fn has_layer_shell() -> Option<bool> {
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let conn = Connection::connect_to_env().ok()?;
    let (globals, _queue) = registry_queue_init::<State>(&conn).ok()?;
    Some(globals.contents().with_list(|list| list.iter().any(|g| g.interface == "zwlr_layer_shell_v1")))
}

/// One open Wayland toplevel as the task list sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WaylandWindow {
    pub id: isize,
    pub title: String,
    pub app_id: Option<String>,
    pub minimized: bool,
    pub activated: bool,
}

impl WaylandWindow {
    fn new(id: u32) -> Self {
        WaylandWindow { id: id as isize, title: String::new(), app_id: None, minimized: false, activated: false }
    }
}

/// The toplevel states in a `state` event on the wire: an array of native-endian 32-bit values (0 maximized, 1 minimized,
/// 2 activated, 3 fullscreen). Shorter slices are the values padded with zero bytes, as the pure tests give them.
pub(crate) fn flags_from_state(bytes: &[u8]) -> (bool, bool, bool, bool) {
    let mut flags = (false, false, false, false);
    let mut rest = bytes;
    while !rest.is_empty() {
        let n = rest.len().min(4);
        let mut buf = [0u8; 4];
        buf[..n].copy_from_slice(&rest[..n]);
        let value = u32::from_ne_bytes(buf);
        match value {
            0 => flags.0 = true,
            1 => flags.1 = true,
            2 => flags.2 = true,
            3 => flags.3 = true,
            _ => {}
        }
        rest = &rest[n..];
    }
    flags
}

/// The taskbar entry of a Wayland toplevel: the opaque handle id, its title and app id, and whether it is minimized.
pub(crate) fn toplevel_task(w: &WaylandWindow) -> Task {
    Task {
        hwnd: w.id,
        title: w.title.clone(),
        pid: 0,
        exe: None,
        app_id: w.app_id.clone(),
        minimized: w.minimized,
        relaunch: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaylandCommand {
    Activate(u32),
    Minimize(u32, bool),
    Close(u32),
    Notifications,
}

struct WaylandShared {
    windows: Arc<Mutex<HashMap<u32, WaylandWindow>>>,
    commands: Sender<WaylandCommand>,
}

/// The one Wayland task-list connection, started on first use. A failed start is remembered (the list is empty).
fn shared() -> Option<&'static WaylandShared> {
    static SHARED: OnceLock<Option<WaylandShared>> = OnceLock::new();
    SHARED
        .get_or_init(|| {
            let windows = Arc::new(Mutex::new(HashMap::new()));
            let (tx, rx) = crossbeam_channel::unbounded();
            let thread_windows = Arc::clone(&windows);
            let spawned = std::thread::Builder::new().name("rf-linux-wayland".into()).spawn(move || {
                if let Err(e) = run(thread_windows, rx) {
                    log::debug!("tasklist: Wayland window list is unavailable: {e:#}");
                }
            });
            if let Err(e) = spawned {
                log::debug!("tasklist: cannot start the Wayland window thread: {e}");
                return None;
            }
            // The task watcher picks up the initial snapshot. Never wait for the
            // compositor (or the session bus) on the first read from the UI.
            Some(WaylandShared { windows, commands: tx })
        })
        .as_ref()
}

/// The tasks of the current Wayland snapshot (sorted by handle id) and the activated window's id (0 when none).
pub(super) fn snapshot() -> (Vec<Task>, isize) {
    let Some(shared) = shared() else { return (Vec::new(), 0) };
    let map = shared.windows.lock().unwrap_or_else(|p| p.into_inner());
    let mut wins: Vec<&WaylandWindow> = map.values().collect();
    wins.sort_by_key(|w| w.id);
    let foreground = wins.iter().find(|w| w.activated).map(|w| w.id).unwrap_or(0);
    (wins.into_iter().map(toplevel_task).collect(), foreground)
}

fn window_id(hwnd: isize) -> Option<u32> {
    if hwnd <= 0 { return None }
    u32::try_from(hwnd).ok().filter(|&id| id != 0)
}

fn send_command(id: u32, make: impl FnOnce(u32) -> WaylandCommand) -> bool {
    let Some(shared) = shared() else { return false };
    let present = {
        let map = shared.windows.lock().unwrap_or_else(|p| p.into_inner());
        map.contains_key(&id)
    };
    present && shared.commands.send(make(id)).is_ok()
}

pub(crate) fn has_date_menu() -> bool {
    bridge::has_date_menu()
}

pub(crate) fn toggle_date_menu() -> bool {
    has_date_menu() && shared().is_some_and(|w| w.commands.send(WaylandCommand::Notifications).is_ok())
}

pub(super) fn activate_window(hwnd: isize) -> bool {
    window_id(hwnd).is_some_and(|id| send_command(id, WaylandCommand::Activate))
}

pub(super) fn minimize_window(hwnd: isize) -> bool {
    window_id(hwnd).is_some_and(|id| send_command(id, |id| WaylandCommand::Minimize(id, true)))
}

pub(super) fn close_window(hwnd: isize) -> bool {
    window_id(hwnd).is_some_and(|id| send_command(id, WaylandCommand::Close))
}

struct State {
    shared: Arc<Mutex<HashMap<u32, WaylandWindow>>>,
    live: HashMap<u32, WaylandWindow>,
    handles: HashMap<u32, ZwlrForeignToplevelHandleV1>,
    seat: Option<WlSeat>,
    finished: bool,
}

impl State {
    fn new(shared: Arc<Mutex<HashMap<u32, WaylandWindow>>>, seat: Option<WlSeat>) -> Self {
        State { shared, live: HashMap::new(), handles: HashMap::new(), seat, finished: false }
    }

    fn publish(&self) {
        let mut shared = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        shared.clear();
        shared.extend(self.live.iter().map(|(k, v)| (*k, v.clone())));
    }

    fn add_toplevel(&mut self, handle: &ZwlrForeignToplevelHandleV1) {
        let id = handle.id().protocol_id();
        self.handles.insert(id, handle.clone());
        self.live.entry(id).or_insert_with(|| WaylandWindow::new(id));
    }

    fn window_mut(&mut self, id: u32) -> &mut WaylandWindow {
        self.live.entry(id).or_insert_with(|| WaylandWindow::new(id))
    }

    fn remove_toplevel(&mut self, id: u32) {
        self.handles.remove(&id);
        self.live.remove(&id);
        self.publish();
    }

    fn apply_command(&mut self, command: WaylandCommand) {
        match command {
            WaylandCommand::Activate(id) => {
                if let Some(handle) = self.handles.get(&id) {
                    if let Some(seat) = &self.seat {
                        handle.activate(seat);
                    } else {
                        log::debug!("tasklist: Wayland has no seat to activate a window with");
                    }
                }
            }
            WaylandCommand::Minimize(id, minimize) => {
                let current = self.live.get(&id).map(|w| w.minimized).unwrap_or(false);
                if let Some(handle) = self.handles.get(&id) {
                    if minimize && !current {
                        handle.set_minimized();
                    } else if !minimize && current {
                        handle.unset_minimized();
                    }
                }
            }
            WaylandCommand::Notifications => {} // Handled by the GNOME bridge only.
            WaylandCommand::Close(id) => {
                if let Some(handle) = self.handles.get(&id) {
                    handle.close();
                }
            }
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(_state: &mut Self, _proxy: &WlSeat, _event: wl_seat::Event, _data: &(), _conn: &Connection, _qh: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: ManagerEvent,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ManagerEvent::Toplevel { toplevel } => state.add_toplevel(&toplevel),
            ManagerEvent::Finished => state.finished = true,
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: HandleEvent,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let id = proxy.id().protocol_id();
        match event {
            HandleEvent::Title { title } => state.window_mut(id).title = title,
            HandleEvent::AppId { app_id } => {
                state.window_mut(id).app_id = (!app_id.is_empty()).then_some(app_id);
            }
            HandleEvent::State { state: bytes } => {
                let (_, minimized, activated, _) = flags_from_state(&bytes);
                let w = state.window_mut(id);
                w.minimized = minimized;
                w.activated = activated;
            }
            HandleEvent::Done => state.publish(),
            HandleEvent::Closed => {
                proxy.destroy();
                state.remove_toplevel(id);
            }
            _ => {}
        }
    }
}

fn run(
    shared: Arc<Mutex<HashMap<u32, WaylandWindow>>>,
    commands: Receiver<WaylandCommand>,
) -> anyhow::Result<()> {
    if super::gnome_dock() {
        return bridge::run(shared, commands, true);
    }
    let conn = Connection::connect_to_env().map_err(|e| anyhow::anyhow!("Wayland connect: {e}"))?;
    let (globals, mut event_queue) = registry_queue_init::<State>(&conn).map_err(|e| anyhow::anyhow!("Wayland registry: {e}"))?;
    let qh = event_queue.handle();
    let manager: ZwlrForeignToplevelManagerV1 = match globals.bind(&qh, 1..=3, ()) {
        Ok(manager) => manager,
        Err(_) if crate::kio::on_kde() && std::env::args_os().nth(1).as_deref() == Some(OsStr::new("--dock")) => {
            return bridge::run(shared, commands, false);
        }
        Err(e) => anyhow::bail!("no zwlr_foreign_toplevel_manager_v1: {e}"),
    };
    let seat: Option<WlSeat> = globals.bind(&qh, 1..=3, ()).ok();
    let mut state = State::new(Arc::clone(&shared), seat);
    event_queue.roundtrip(&mut state).map_err(|e| anyhow::anyhow!("Wayland roundtrip: {e}"))?;
    state.publish();
    let result = event_loop(&conn, &mut event_queue, &mut state, &commands);
    {
        let mut shared = shared.lock().unwrap_or_else(|p| p.into_inner());
        shared.clear();
    }
    manager.stop();
    let _ = conn.flush();
    result
}

fn event_loop(conn: &Connection, event_queue: &mut EventQueue<State>, state: &mut State, commands: &Receiver<WaylandCommand>) -> anyhow::Result<()> {
    loop {
        loop {
            match commands.try_recv() {
                Ok(cmd) => state.apply_command(cmd),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        if state.finished {
            return Ok(());
        }
        conn.flush().map_err(|e| anyhow::anyhow!("Wayland flush: {e}"))?;
        event_queue.dispatch_pending(state).map_err(|e| anyhow::anyhow!("Wayland dispatch: {e}"))?;
        if let Some(guard) = conn.prepare_read() {
            let fd = guard.connection_fd().as_raw_fd();
            let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let n = unsafe { libc::poll(&mut pfd, 1, 20) };
            if n > 0 {
                if let Err(e) = guard.read() {
                    let would_block = matches!(&e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock);
                    if !would_block {
                        return Err(anyhow::anyhow!("Wayland read: {e}"));
                    }
                }
            } else if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    return Err(anyhow::anyhow!("Wayland poll: {err}"));
                }
            } else {
                drop(guard);
            }
        }
        event_queue.dispatch_pending(state).map_err(|e| anyhow::anyhow!("Wayland dispatch: {e}"))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn a_non_empty_wayland_display_selects_wayland() {
        assert!(uses_wayland(Some(OsStr::new("wayland-0"))));
        assert!(!uses_wayland(None));
        assert!(!uses_wayland(Some(OsStr::new(""))));
    }

    #[test]
    fn state_flags_name_the_toplevel_states() {
        assert_eq!(flags_from_state(&[0]), (true, false, false, false));
        assert_eq!(flags_from_state(&[1]), (false, true, false, false));
        assert_eq!(flags_from_state(&[2]), (false, false, true, false));
        assert_eq!(flags_from_state(&[3, 0]), (false, false, false, true));
        assert_eq!(flags_from_state(&[]), (false, false, false, false));
        assert_eq!(flags_from_state(&[0, 0, 0, 0, 2, 0, 0, 0]), (true, false, true, false));
    }

    #[test]
    fn a_toplevel_becomes_a_task_with_its_app_id_and_state() {
        let w = WaylandWindow {
            id: 42,
            title: "foot".into(),
            app_id: Some("foot".into()),
            minimized: true,
            activated: false,
        };
        let t = toplevel_task(&w);
        assert_eq!(t.hwnd, 42);
        assert_eq!(t.title, "foot");
        assert_eq!(t.pid, 0);
        assert_eq!(t.exe, None);
        assert_eq!(t.app_id.as_deref(), Some("foot"));
        assert!(t.minimized);
        assert_eq!(t.relaunch, None);
    }
}
