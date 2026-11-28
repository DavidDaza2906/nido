# `crates/nido`: el binario y su contrato con la ola 3

W3-1 dejó el cableado completo. **W3-2…W3-8 no tocan `main.rs`, `app.rs`, `run.rs` ni
`shot.rs`**: cada una trabaja en su módulo y en sus carpetas de `nido-ui`.

## Archivos

| Archivo | Qué hace | Dueño |
|---|---|---|
| `main.rs` | CLI: `nido [ruta…]`, `--pick`, `--portal`, `shot`, `actions`, `defaults`, `config init`, `--version`, `--salir-tras <ms>` (oculta) | W3-1 |
| `run.rs` | bucle real: calloop + `nido-wl` + canal de mensajes + watcher de config + portal | W3-1 |
| `app.rs` | la app sin Wayland: estado, `Registry`, `Router`, `Ui` por ventana, módulos, pintado | W3-1 |
| `shot.rs` | `nido shot` y la app *headless* de los tests | W3-1 |
| `plat.rs` | trait `Plat` (lo que la app pide a la plataforma), `WlPlat` (real), `NullPlat` (tests) | W3-1 |
| `res.rs` | `Res`: tema, menús, keymap, texto, iconos, fuentes; `res::cx` arma el `Cx` | W3-1 |
| `sources.rs` | `Thumbs` (`ThumbSource`) y `Plugins` (`PluginSource` sobre `nido-lua`) | W3-1 |
| `views.rs` | vista de cada panel: lista/cuadrícula + selección con mouse (`set_pane_factory`) | W3-1 |
| `chrome.rs` | barra de ruta en `Slot::PathBar`, reconciliada con `Window::editing_path` | W3-1 |
| `watch.rs` | `Watch`/`Unwatch` por diferencia con `State::watched()` | W3-1 |
| `widgets.rs` | `Shared<W>`: un widget que la `Ui` tiene y el binario también toca | W3-1 |
| `hooks.rs` | trait `Module` y contexto `Hx` (**el contrato**) | W3-1 |
| `places.rs` | barra lateral | **W3-2** |
| `tabs.rs` | pestañas y vista dividida | **W3-3** |
| `dnd.rs` | arrastrar y soltar | **W3-4** |
| `clip.rs` | portapapeles del sistema | **W3-5** |
| `dialogs.rs` | `Window::modals` y panel de trabajos | **W3-6** |
| `menus.rs` | menú contextual y submenús | **W3-7** |
| `preview.rs` | panel de vista previa y `PreviewSource` | **W3-8** |

## El contrato: `hooks::Module`

Cada módulo es un struct con `impl Module`. Todos los métodos tienen implementación por
defecto; se implementa solo lo que se usa. `App` los llama siempre en este orden:
`views, chrome, places, tabs, dnd, clip, dialogs, menus, preview`.

| Momento | Método | Para qué |
|---|---|---|
| se crea la `Ui` de una ventana (también al recargar `layout.toml`/`theme.toml`) | `setup(ui, hx)` | `ui.plug(Slot::…, widget)`, `set_pane_factory`, `set_menu_factory` |
| después de `Ui::sync` (cambió el estado) | `sync(ui, hx) -> Response` | abrir/cerrar popups según el estado, publicar algo |
| entrada, **antes** de la `Ui` | `input(surface, ev, ui, hx) -> Option<Response>` | `Some` = consumida (la `Ui` no la ve) |
| entrada, **después** de la `Ui` | `after_input(surface, ev, &r, ui, hx) -> Response` | reconciliar tras lo que hizo un widget |
| evento de un servicio (todos, también miniaturas, previews y `ConfigReloaded`), antes de `State::apply` | `event(&ev, hx)` | cachés propias (se aplica igual) |
| comando, antes del `Router` | `command(cmd, hx) -> Option<Command>` | `None` = lo atendió el módulo |
| pedido a la plataforma | `request(req, ui, hx) -> Option<PlatformRequest>` | `None` = lo atendió (o lo reemplazó con llamadas a `hx.plat`) |
| popup propio (la `Ui` no lo conoce) | `owns_popup`, `popup_event`, `popup_paint`, `popup_closed` | menús en cascada, sugerencias, diálogos propios |
| venció un `WakeIn` | `wake(ui, hx) -> Response` | animaciones, autoscroll |
| se cerró una ventana | `window_closed(window)` | soltar lo guardado por ventana |

Reglas:

- **Un módulo nunca muta el `State`.** Devuelve `Response::actions` y el binario las despacha
  por el `Registry`. `hx.state` es de solo lectura.
- Las `Response::platform` que devuelve un módulo pasan otra vez por `request` de **todos** los
  módulos (así un submenú que pide `OpenPopup` lo reescribe `menus`).
- Estado por ventana: lo guarda el módulo, con clave `hx.window`.
- Claves de popup: la `Ui` usa claves chicas (desde 1). Cada módulo usa un rango alto propio:
  `menus::MENU_POPUP_BASE` (`0x4D45_0000`), `dialogs::DIALOG_POPUP_BASE` (`0x4449_0000`), la barra
  de ruta `pathbar::DEFAULT_POPUP_KEY` (`0x5041_5448`).
- Un popup abierto con `ui.open_popup(…)` lo pinta y lo maneja la `Ui`; uno pedido con
  `PlatformRequest::OpenPopup` con una clave propia lo pinta el módulo (`popup_paint` recibe el
  lienzo ya con el fondo `surface` del tema).
- Nada bloquea: lo lento va como `Command` (`hx.cmd.send`, solo desde el hilo de la UI) o en un
  hilo propio que devuelve su resultado como `Event` por `hx.events` (despierta al bucle y llega a
  `Module::event`).
- Para que un widget pueda seguir tocándose desde el módulo, enchufarlo como `Shared<W>`
  (`widgets.rs`): la `Ui` y el módulo comparten el `Rc<RefCell<W>>`; el módulo solo lo toma
  prestado fuera de las llamadas a la `Ui`.

## Lo que ya funciona (y quién lo afina)

- **Vistas** (`views.rs`): lista/cuadrícula según `Pane::view`; clic, ctrl/shift+clic,
  rectángulo elástico con autoscroll y arrastre (`MouseSelect`); `hit_args` aporta `entry`;
  `step`/`page` de las flechas y re-pág según la geometría; `ThumbsVisible` en la cuadrícula.
- **Barra de ruta** (`chrome.rs`): migas, modo texto con autocompletado, sigue a
  `nav.edit_path` en las dos direcciones; copiar texto va al portapapeles.
- **Portapapeles** (`clip.rs`, W3-5): publica `State::clipboard` cuando cambia `serial` y no es
  externo; `ClipboardFiles` → `Event::ClipboardExternal`; texto de campos y pegar (RFC 0003).
- **Menú contextual** (`menus.rs`, W3-7): `controls::menu` desde `menus.toml`; los submenús son
  popups hijos con `xdg_positioner` relativo al padre (`nido_wl::Platform::open_popup_in`).
- **Arrastrar** (`dnd.rs`, W3-4): `StartDrag` y `DndFeedback` van a `nido-wl`.
- **Previews** (`preview.rs`, W3-8): `Command::Preview` → plugin (`Host::preview`) o lo
  integrado (imagen por ruta, texto leído en un hilo); falta el widget del panel.
- **Barra lateral, pestañas, diálogos**: placeholders de `nido-ui` (W3-2, W3-3, W3-6).

## Probar sin compositor

```rust
let (mut app, rx) = nido::shot::headless(Services::ListOnly, None, 1.0);
let w = app.open(vec![Location::Local(dir)], None);
nido::shot::settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
app.input(SurfaceId::Window(w), UiEvent::Key { .. });   // o app.dispatch(w, id, args)
app.flush();
assert!(app.plat.calls().contains(&Call::OpenPopup { .. }));   // NullPlat anota todo
```

Ver `tests/integracion.rs`. Para mirar el resultado:

```text
nido shot --dir CARPETA -o x.png [--size 1000x680] [--scale 2]
          [--accion "view.list"] [--accion "win.context_menu x=400 y=200"]
          [--save-state fixture.toml]       # y después: nido shot --state fixture.toml -o y.png
```

## Medir

```text
NIDO_TIEMPOS=1 nido --salir-tras 3000 ~      # tiempos de arranque y primer cuadro en stderr
cargo test --release -p nido --test medidas -- --ignored --nocapture   # 10 000 entradas
RUST_LOG=nido=trace nido …                   # cada mensaje y cada despertar del bucle
```
