//! Programs the Linux dock can open on this desktop (#4875). Look for them
//! once before GPUI starts so rendering a menu never walks PATH.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Default)]
struct Tools {
    settings: Option<PathBuf>,
    monitor: Option<PathBuf>,
    sound: Option<PathBuf>,
    mixer: bool,
    network: Option<PathBuf>,
    swaync: Option<PathBuf>,
}

static TOOLS: OnceLock<Tools> = OnceLock::new();

fn first(paths: &[PathBuf], programs: &[&str]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    programs.iter().flat_map(|name| paths.iter().map(move |dir| dir.join(name)))
        .find(|path| path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

pub fn prepare() {
    crate::accent::prepare_dock();
    TOOLS.get_or_init(|| {
        let paths: Vec<_> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute()).collect();
        let kde = crate::kio::on_kde();
        let settings = if kde {
            first(&paths, &["systemsettings", "systemsettings6", "systemsettings5"])
        } else {
            first(&paths, &["gnome-control-center", "xfce4-settings-manager", "mate-control-center", "lxqt-config"])
        };
        let monitor = if kde {
            first(&paths, &["plasma-systemmonitor", "ksysguard", "gnome-system-monitor", "xfce4-taskmanager"])
        } else {
            first(&paths, &["gnome-system-monitor", "missioncenter", "xfce4-taskmanager", "mate-system-monitor", "plasma-systemmonitor", "lxtask"])
        };
        let swaync = if !kde && crate::tasklist::wayland_session() {
            first(&paths, &["swaync-client"])
        } else { None };
        let mixer = first(&paths, &["pactl"]).is_some()
            || first(&paths, &["wpctl"]).is_some() && first(&paths, &["pw-dump"]).is_some();
        Tools { settings, monitor, mixer, sound: first(&paths, &["pavucontrol"]), network: first(&paths, &["nm-connection-editor"]), swaync }
    });
}

pub fn has_mixer() -> bool {
    TOOLS.get().is_some_and(|tools| tools.mixer)
}

pub fn has_notifications() -> bool {
    crate::tasklist::has_date_menu() || TOOLS.get().is_some_and(|t| t.swaync.is_some()) || has_page("ms-settings:notifications")
}

pub fn show_notifications() -> anyhow::Result<()> {
    if crate::tasklist::toggle_date_menu() {
        return Ok(());
    }
    if let Some(client) = TOOLS.get().and_then(|t| t.swaync.as_ref())
        && std::process::Command::new(client).arg("-t").output().is_ok_and(|out| out.status.success())
    {
        return Ok(());
    }
    open_page("ms-settings:notifications")
}

pub fn system_monitor() -> Option<&'static Path> {
    TOOLS.get()?.monitor.as_deref()
}

// Translate the shared menu's page identifiers to the desktop's own panels.
// No part of the URI is ever passed to a shell or used as an argument.
fn page(tool: &str, uri: &str) -> Option<&'static str> {
    if uri == "ms-settings:" { return Some("") }
    let (gnome, plasma) = match uri {
        "ms-settings:about" => ("system", "kcm_about-distro"),
        "ms-settings:appsfeatures" => ("applications", "kcm_componentchooser"),
        "ms-settings:powersleep" | "ms-settings:batterysaver" => ("power", "kcm_powerdevilprofilesconfig"),
        "ms-settings:bluetooth" => ("bluetooth", "kcm_bluetooth"),
        "ms-settings:dateandtime" => ("system", "kcm_clock"),
        "ms-settings:notifications" => ("notifications", "kcm_notifications"),
        "ms-settings:regionlanguage" => ("keyboard", "kcm_keyboard"),
        "ms-settings:sound" | "ms-settings:apps-volume" => ("sound", "kcm_pulseaudio"),
        "ms-settings:network" => ("network", "kcm_networkmanagement"),
        "ms-settings:network-wifi" | "ms-settings:network-airplanemode" => ("wifi", "kcm_networkmanagement"),
        "ms-settings:nightlight" => ("display", "kcm_nightlight"),
        _ => return None,
    };
    match tool {
        "gnome-control-center" => Some(gnome),
        "systemsettings" | "systemsettings6" | "systemsettings5" => Some(plasma),
        _ => None,
    }
}

fn command(tools: &Tools, uri: &str) -> Option<(PathBuf, &'static str)> {
    if uri == "ms-settings:apps-volume" && let Some(sound) = &tools.sound {
        return Some((sound.clone(), ""));
    }
    if let Some(path) = &tools.settings
        && let Some(arg) = page(path.file_name()?.to_str()?, uri)
    {
        return Some((path.clone(), arg));
    }
    let fallback = match uri {
        "ms-settings:sound" => tools.sound.as_ref()?,
        "ms-settings:network" | "ms-settings:network-wifi" => tools.network.as_ref()?,
        _ => return None,
    };
    Some((fallback.clone(), ""))
}

pub fn has_page(uri: &str) -> bool {
    TOOLS.get().is_some_and(|tools| command(tools, uri).is_some())
}

pub fn open_page(uri: &str) -> anyhow::Result<()> {
    let (path, arg) = TOOLS.get().and_then(|tools| command(tools, uri))
        .ok_or_else(|| anyhow::anyhow!("no system settings for {uri}"))?;
    crate::shell::spawn_detached(&path, (!arg.is_empty()).then_some(arg), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_pages_are_fixed_arguments_of_the_installed_desktop() {
        assert_eq!(page("gnome-control-center", "ms-settings:network-wifi"), Some("wifi"));
        assert_eq!(page("systemsettings", "ms-settings:sound"), Some("kcm_pulseaudio"));
        assert_eq!(page("gnome-control-center", "ms-settings:about --help"), None);
        assert_eq!(page("xfce4-settings-manager", "ms-settings:network"), None);
        let tools = Tools { sound: Some("/bin/pavucontrol".into()), ..Default::default() };
        assert_eq!(command(&tools, "ms-settings:sound"), Some(("/bin/pavucontrol".into(), "")));
        assert_eq!(command(&tools, "ms-settings:network"), None);
    }
}
