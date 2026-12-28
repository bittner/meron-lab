# Using Meron GNOME

See the [README](../README.md#install) for installing the AppImage.

## Tarball

Unpack it, for example into `~/.local`, and run `bin/meron-gnome` there.

```sh
mkdir -p ~/.local
tar -xzf meron-gnome-linux-amd64.tar.gz -C ~/.local --strip-components=1
~/.local/bin/meron-gnome
```

Like the AppImage, it uses your system's libraries: libadwaita 1.7 or newer,
GTK 4 and WebKitGTK 6.0.

## Updates

The AppImage and the tarball tell you of a new version, and install it once
you ask them to. "Check for Updates" in the main menu looks for one at once,
and Settings has a switch for looking in the background. Tools that update
AppImages work too.

## Moving and uninstalling

Once started, the app is among your apps, wherever you keep it. After moving
it, start it once from its new place.

To uninstall it, delete it along with the two files it wrote in
`~/.local/share`:

- `applications/jp.nonbili.meron.gnome.desktop`
- `icons/hicolor/512x512/apps/jp.nonbili.meron.gnome.png`

## Beside Meron

Meron GNOME opens the same accounts and mail as Meron from its AppImage or
tarball. Only one of the two can run at a time, and the second offers to quit
the first. To try Meron GNOME apart from your mail, give it a profile of its
own:

```sh
MERON_PROFILE=meron-gnome ./meron-gnome-linux-amd64.AppImage
```

## Language

The app uses the system's language, or the one chosen in Settings.

## Voice messages

Recording voice messages in chats needs GStreamer's tools and its base and good
plugins. Without them there is no button to record.

| System | Packages |
| --- | --- |
| Debian, Ubuntu | `gstreamer1.0-tools` `gstreamer1.0-plugins-good` |
| Fedora | `gstreamer1-plugins-good` |
| Arch | `gst-plugins-good` |

## Tray icon

The tray icon shows where the desktop has a tray. GNOME needs an extension for
that, such as
[AppIndicator](https://extensions.gnome.org/extension/615/appindicator-support/),
which Ubuntu comes with.

## AI assistants

Assistants can be given access to your mail over MCP. It is optional, and
allowed per account.

## Meron servers

Mail can be kept on a
[Meron server](https://github.com/nonbili/meron/tree/main/server) instead of
this computer: sign in under Advanced › Meron Servers in Settings.

With a server open, the app offers what the server does. Feeds, encryption,
sync between devices, CalDAV and CardDAV accounts, local folders and access for
AI assistants work only with this computer's mail. Accounts that sign in in the
browser, such as Google's, are added on the server's web page.

The app shows one of the two at a time: with a server open, this computer's own
accounts raise no notifications.

## Reporting a problem

The log, under Settings, helps in
[an issue](https://github.com/nonbili/meron-lab/issues). Look it over before
sharing it.
