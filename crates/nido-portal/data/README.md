# Archivos de instalación de nido-portal (plantillas)

Ninguno se instala solo; la integración con los dotfiles (W4-5) los copia.

| Archivo | Destino |
|---|---|
| `nido.portal` | `~/.local/share/xdg-desktop-portal/portals/` (o `/usr/share/xdg-desktop-portal/portals/`) |
| `org.freedesktop.impl.portal.desktop.nido.service` | `~/.local/share/dbus-1/services/` (reemplazar `@BINDIR@`) |
| `org.freedesktop.FileManager1.service` | `~/.local/share/dbus-1/services/` (reemplazar `@BINDIR@`) |
| `portals.conf` | `~/.config/xdg-desktop-portal/hyprland-portals.conf` |

Los dos `.service` arrancan el mismo proceso (`nido --portal`), que toma los dos nombres.
El test `tests/plantillas.rs` verifica que los nombres de bus coincidan con
`PORTAL_BUS_NAME` y `FILE_MANAGER_BUS_NAME`.
