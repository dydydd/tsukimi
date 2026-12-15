project(
    'tsukimi',
    'rust',
    version: '26.11.1',
    meson_version: '>= 1.1',
    default_options: ['warning_level=2', 'werror=false', 'buildtype=release'],
)

version = meson.project_version()

prefix = get_option('prefix')
bindir = prefix / get_option('bindir')
localedir = prefix / get_option('localedir')
datadir = prefix / get_option('datadir')
pkgdatadir = datadir / meson.project_name()

i18n = import('i18n')

gnome = import('gnome')
python = import('python').find_installation()

# The GTK4/libadwaita/glycin/GStreamer dependencies are gone: the UI is GPUI,
# which talks to the display server directly through its own wgpu backend.
# What remains is what the application genuinely links against.
dependency('mpv', version: '>=0.38')

# Runtime integration: MPRIS and desktop notifications go over the session bus,
# and `open` shells out to xdg-open.
dependency('dbus-1')

# rustls needs a crypto provider; openssl is not linked by the new tree, but the
# `rustls` build in the Rust dependency set does need a working TLS toolchain at
# runtime for the system trust store. Keep the check explicit rather than
# letting a broken trust store surface at first request.
dependency('openssl', version: '>= 1.0', required: false)

find_program('xdg-open', required: false)
find_program('xdg-mime', required: false)

cargo = find_program('cargo', required: true)
cargo_version = run_command(cargo, '--version', check: true).stdout().strip()
message(cargo_version)
rustc_version = run_command('rustc', '--version', check: true).stdout().strip()
message(rustc_version)

subdir('crates/tsukimi/resources')
subdir('crates/tsukimi/po')

gnome.post_install(
    gtk_update_icon_cache: true,
    update_desktop_database: true,
)
