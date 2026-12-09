# M2 AT-SPI bridge on KWin

2026-11-22. GPUI 0.3.5 on Plasma Wayland registered xxplorer on an isolated AT-SPI bus.
The exported tree included the Files window, breadcrumb links, view switcher, search entry,
and the Details table with four column headers, named rows, and cells. D-Bus
`dev.xxplorer.Xxplorer1.Locations` confirmed that real Down and Shift+Down input selected
the folder and file shown by the first two rows.

The probe launched xxplorer under `dbus-run-session --config-file=scripts/e2e/session.conf`.
It started an AT-SPI launcher with a temporary runtime directory and an in-memory
GSettings backend, started the registry on the returned bus, then enabled
`org.a11y.Status.IsEnabled` on the private session bus. It used `gdbus` to walk
`org.a11y.atspi.Accessible.GetChildren` from
`/org/a11y/atspi/accessible/root`, checking names and roles through the Accessible interface.

Orca and Accerciser were unavailable on the test host. Screen reader announcements and
interactive focus traversal still need a manual check.
