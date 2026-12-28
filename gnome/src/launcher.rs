//! The desktop entry and icon of a copy that nothing installed, as in Meron:
//! an AppImage keeps its own out of sight, and the tarball's works only where
//! the session looks for apps and programs.

use super::ICON_NAME;
use super::update_install::Channel;
use gtk::{gio, glib};
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// The one packages install; only what it starts differs.
const ENTRY: &str = include_str!("../data/jp.nonbili.meron.gnome.desktop");

/// Have the user's launcher start this copy, if it is an AppImage or from the
/// tarball. Others have an entry from whoever installed them, or are builds
/// that shouldn't take its place.
pub fn install() {
    let Some(channel) = Channel::detect() else {
        return;
    };
    let program = channel.program();
    let Some(program) = program.to_str() else {
        eprintln!("meron-gnome: no launcher for {}", program.display());
        return;
    };
    let icon = format!("/jp/nonbili/meron/icons/512x512/apps/{ICON_NAME}.png");
    let icon = gio::resources_lookup_data(&icon, gio::ResourceLookupFlags::NONE)
        .expect("the app's icon is bundled");
    let data = glib::user_data_dir();
    match install_in(&data, program, &icon) {
        Ok(true) => {
            // For mailto: links and .eml files. Not every system has it.
            let _ = gio::Subprocess::newv(
                &[
                    OsStr::new("update-desktop-database"),
                    data.join("applications").as_os_str(),
                ],
                gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE,
            );
        }
        Ok(false) => {}
        Err(err) => eprintln!(
            "meron-gnome: cannot write a launcher in {}: {err}",
            data.display()
        ),
    }
}

/// Whether anything had to be written.
fn install_in(data: &Path, program: &str, icon: &[u8]) -> std::io::Result<bool> {
    let icons = data.join("icons/hicolor");
    let entry = data.join(format!("applications/{ICON_NAME}.desktop"));
    // The icon goes first, to be there once the shell sees the entry.
    let drawn = write_if_changed(&icons.join(format!("512x512/apps/{ICON_NAME}.png")), icon)?;
    let stale = fs::read(&entry).ok().as_deref() != Some(entry_for(program).as_bytes());
    if drawn || stale {
        // An icon cache there counts as current until its folder changes, and
        // would hide the icon, also one unpacked from the tarball.
        fs::File::open(&icons)?.set_modified(std::time::SystemTime::now())?;
    }
    Ok(write_if_changed(&entry, entry_for(program).as_bytes())? || drawn)
}

fn entry_for(program: &str) -> String {
    ENTRY.replace(
        "\nExec=meron-gnome ",
        &format!("\nExec={} ", quoted(program)),
    )
}

/// As the Desktop Entry Specification has it: quoted as an argument, then
/// escaped as a value.
fn quoted(program: &str) -> String {
    let mut argument = String::from("\"");
    for c in program.chars() {
        match c {
            '"' | '`' | '$' | '\\' => argument.extend(['\\', c]),
            '%' => argument.push_str("%%"),
            _ => argument.push(c),
        }
    }
    argument.push('"');
    argument
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

/// A new file takes the old one's place, which may be read-only: tools that
/// integrate AppImages leave such entries.
fn write_if_changed(path: &Path, data: &[u8]) -> std::io::Result<bool> {
    match fs::read(path) {
        Ok(old) if old == data => return Ok(false),
        Err(err) if err.kind() != ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let done = fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, path));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done.map(|_| true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, SystemTime};

    #[test]
    fn a_launcher_follows_the_copy_started() {
        let dir = std::env::temp_dir().join(format!("meron-gnome-launcher-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let entry = dir.join(format!("applications/{ICON_NAME}.desktop"));
        let icons = dir.join("icons/hicolor");
        assert!(install_in(&dir, "/a/Meron.AppImage", b"icon").unwrap());
        let text = fs::read_to_string(&entry).unwrap();
        assert!(text.contains("\nExec=\"/a/Meron.AppImage\" %U\n"));
        assert_eq!(text.lines().count(), ENTRY.lines().count());
        let icon = icons.join(format!("512x512/apps/{ICON_NAME}.png"));
        assert_eq!(fs::read(icon).unwrap(), b"icon");

        // Started again, it leaves all as it is.
        let old = SystemTime::now() - Duration::from_secs(3600);
        let changed = || fs::metadata(&icons).unwrap().modified().unwrap();
        fs::File::open(&icons).unwrap().set_modified(old).unwrap();
        assert!(!install_in(&dir, "/a/Meron.AppImage", b"icon").unwrap());
        assert_eq!(changed(), old);

        // Moved, with an entry that can't be written into.
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(install_in(&dir, "/b/Meron.AppImage", b"icon").unwrap());
        assert!(fs::read_to_string(&entry).unwrap().contains("\"/b/Meron"));
        assert!(changed() > old);
        assert_eq!(fs::read_dir(entry.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn any_path_can_be_started() {
        for path in ["/opt/meron/bin/meron-gnome", "/a b/\"$x`\\y'\t.AppImage"] {
            let file = glib::KeyFile::new();
            file.load_from_data(&entry_for(path), glib::KeyFileFlags::NONE)
                .unwrap();
            let exec = file.string("Desktop Entry", "Exec").unwrap();
            let args = glib::shell_parse_argv(exec.as_str()).unwrap();
            assert_eq!(args, [path, "%U"]);
        }
        assert_eq!(quoted("/50%"), "\"/50%%\"");
    }
}
