// KWin 6 has no wlr-foreign-toplevel manager. Only the dock's private session bus
// connection receives these snapshots. A window title is always data, never script.
const live = new Map();
let serial = 0;
const changes = new QTimer();
changes.singleShot = true;
const expiry = new QTimer();
expiry.singleShot = true;

function unload() {
    changes.stop();
    expiry.stop();
    callDBus("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "unloadScript", plugin);
}
expiry.timeout.connect(unload);

function visible(w) {
    return !w.skipTaskbar && !w.deleted && (w.normalWindow || w.dialog);
}

// KWin's logical screen positions include fractional scaling. wl_output
// only reports an integer scale, which can put a window on the wrong dock.
let lastOutputs;
function outputs() {
    const screens = [];
    for (const screen of workspace.screens) {
        const r = screen.geometry;
        screens.push([screen.name, [r.x, r.y, r.width, r.height].map(Math.round)]);
    }
    const json = JSON.stringify(screens);
    if (lastOutputs !== json) {
        lastOutputs = json;
        callDBus(service, objectPath, iface, "Outputs", json);
    }
}

function publish() {
    outputs();
    const rows = [];
    for (const entry of live.values()) {
        const w = entry.window;
        if (!visible(w)) continue;
        const desktop = String(w.desktopFileName || w.resourceClass || "");
        const frame = w.frameGeometry;
        const area = workspace.clientArea(KWin.MaximizeArea, w);
        rows.push({
            id: entry.id,
            title: String(w.caption || ""),
            app: desktop.split("/").pop().replace(/\.desktop$/i, ""),
            active: !!w.active,
            minimized: !!w.minimized,
            frame: [frame.x, frame.y, frame.width, frame.height].map(Math.round),
            fullscreen: !!w.fullScreen,
            maximized: !w.fullScreen && frame.width >= area.width && frame.height >= area.height,
            attention: !!w.demandsAttention,
            elsewhere: !w.onAllDesktops && !w.desktops.includes(workspace.currentDesktop),
        });
    }
    callDBus(service, objectPath, iface, "Windows", JSON.stringify(rows));
}

function changed() {
    if (!changes.active) changes.start(30);
}
changes.timeout.connect(publish);

function added(w) {
    const key = String(w.internalId);
    if (live.has(key)) return;
    live.set(key, {id: ++serial, window: w});
    w.captionChanged.connect(changed);
    w.minimizedChanged.connect(changed);
    w.skipTaskbarChanged.connect(changed);
    w.desktopFileNameChanged.connect(changed);
    w.frameGeometryChanged.connect(changed);
    w.fullScreenChanged.connect(changed);
    w.demandsAttentionChanged.connect(changed);
    w.desktopsChanged.connect(changed);
    changed();
}

function removed(w) {
    live.delete(String(w.internalId));
    changed();
}

// Wait for the next dock action asynchronously. An empty reply is a keepalive.
// If the dock exits without a chance to unload the script the watchdog does it.
function next() {
    expiry.start(12000);
    callDBus(service, objectPath, iface, "Next", function (action, id) {
        if (typeof action !== "string") {
            unload();
            return;
        }
        if (action === "stop") return;
        if (action) {
            for (const entry of live.values()) {
                if (entry.id !== id || !visible(entry.window)) continue;
                const w = entry.window;
                if (action === "activate") {
                    w.minimized = false;
                    workspace.activeWindow = w;
                } else if (action === "minimize" && w.minimizable) {
                    w.minimized = true;
                } else if (action === "close" && w.closeable) {
                    w.closeWindow();
                }
                break;
            }
        }
        next();
    });
}

workspace.windowAdded.connect(added);
workspace.windowRemoved.connect(removed);
workspace.windowActivated.connect(changed);
workspace.currentDesktopChanged.connect(changed);
workspace.screensChanged.connect(changed);
workspace.virtualScreenGeometryChanged.connect(changed);
for (const w of workspace.windowList()) added(w);
changed();
next();
