//! `view.*`: modo de vista, zoom, orden, ocultos, paneles laterales, filtro y scroll.

use crate::common::*;
use crate::{act, act_if};
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::ids::ColumnId;
use nido_core::sort::SortKey;
use nido_core::state::{GRID_ICON_MAX, GRID_ICON_MIN, ViewMode};

/// El zoom más grande de la cuadrícula (`ViewMode::Grid::zoom` va de 0 a 4).
const ZOOM_MAX: u8 = 4;

pub(crate) fn register(r: &mut Registry) {
    r.replace(act("view.grid", "Vista de iconos", "view-list-icons", grid));
    r.replace(act("view.list", "Vista de lista", "view-list-details", list));
    r.replace(act("view.toggle_mode", "Cambiar entre iconos y lista", "view-list-icons", toggle_mode));
    r.replace(act_if("view.zoom_in", "Acercar", "zoom-in", zoom_in, zoom_in_ok));
    r.replace(act_if("view.zoom_out", "Alejar", "zoom-out", zoom_out, zoom_out_ok));
    r.replace(act_if("view.zoom_reset", "Zoom normal", "zoom-original", zoom_reset, grid_ok));
    r.replace(act_if("view.set_icon_size", "Tamaño de los iconos", "", set_icon_size, grid_ok).hidden_from_palette());
    r.replace(act("view.toggle_hidden", "Mostrar archivos ocultos", "view-hidden", toggle_hidden));
    r.replace(act_if("view.sort", "Ordenar por…", "view-sort", sort, sort_ok).hidden_from_palette());
    r.replace(act("view.sort_desc", "Orden descendente", "view-sort-descending", sort_desc));
    r.replace(act("view.toggle_folders_first", "Carpetas primero", "folder", folders_first));
    r.replace(act("view.toggle_sidebar", "Barra lateral", "view-sidetree", toggle_sidebar));
    r.replace(act("view.toggle_preview", "Panel de vista previa", "view-preview", toggle_preview));
    r.replace(act("view.filter", "Filtrar por nombre", "view-filter", filter).hidden_from_palette());
    r.replace(act("view.folder_color", "Color de las carpetas", "", folder_color).hidden_from_palette());
    r.replace(act("view.scroll", "Desplazar", "", scroll).hidden_from_palette());
    r.replace(act("view.column_width", "Ancho de columna", "", column_width).hidden_from_palette());
    r.replace(
        act_if("view.toggle_column", "Mostrar u ocultar la columna", "", toggle_column, toggle_column_ok)
            .hidden_from_palette(),
    );
}

/// Más allá del nivel 4 (`theme.grid_icon(4)`), el teclado sigue por estos tamaños.
const BEYOND: [f32; 2] = [192.0, GRID_ICON_MAX];

fn grid_zoom(q: &Query) -> Option<(u8, Option<f32>)> {
    match q.target_pane()?.view {
        ViewMode::Grid { zoom, icon } => Some((zoom, icon)),
        _ => None,
    }
}

/// El siguiente tamaño más allá del nivel 4, si queda.
fn beyond(icon: Option<f32>) -> Option<f32> {
    let s = icon.unwrap_or(0.0);
    BEYOND.into_iter().find(|b| *b > s + 0.5)
}

fn grid_ok(q: &Query) -> bool {
    grid_zoom(q).is_some()
}

fn zoom_in_ok(q: &Query) -> bool {
    grid_zoom(q).is_some_and(|(z, icon)| z < ZOOM_MAX || beyond(icon).is_some())
}

fn zoom_out_ok(q: &Query) -> bool {
    grid_zoom(q).is_some_and(|(z, icon)| z > 0 || icon.is_some())
}

fn pane<'a>(
    ctx: &'a mut Ctx,
    args: &ActionArgs,
    id: &'static str,
) -> Result<&'a mut nido_core::state::Pane, nido_core::ActionError> {
    ctx.target_pane_mut(args).ok_or_else(|| no_pane(id))
}

fn grid(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let zoom = ctx.state.config.general.zoom.min(ZOOM_MAX);
    let p = pane(ctx, args, "view.grid")?;
    if !matches!(p.view, ViewMode::Grid { .. }) {
        p.view = ViewMode::Grid { zoom, icon: None };
    }
    Ok(())
}

fn list(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let columns = ctx.state.layout.list_columns.clone();
    let p = pane(ctx, args, "view.list")?;
    if !matches!(p.view, ViewMode::List { .. }) {
        p.view = ViewMode::List { columns };
    }
    Ok(())
}

fn toggle_mode(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let is_grid = matches!(pane(ctx, args, "view.toggle_mode")?.view, ViewMode::Grid { .. });
    if is_grid { list(ctx, args) } else { grid(ctx, args) }
}

fn set_zoom(
    ctx: &mut Ctx,
    args: &ActionArgs,
    id: &'static str,
    f: impl FnOnce(u8, Option<f32>) -> (u8, Option<f32>),
) -> R {
    let p = pane(ctx, args, id)?;
    if let ViewMode::Grid { zoom, icon } = &mut p.view {
        let (z, i) = f(*zoom, *icon);
        *zoom = z.min(ZOOM_MAX);
        *icon = i.map(|s| s.clamp(GRID_ICON_MIN, GRID_ICON_MAX));
    }
    Ok(())
}

/// Un nivel más. Desde un tamaño continuo se vuelve al nivel siguiente; pasado el 4, a los
/// tamaños de [`BEYOND`].
fn zoom_in(ctx: &mut Ctx, args: &ActionArgs) -> R {
    set_zoom(ctx, args, "view.zoom_in", |z, icon| if z < ZOOM_MAX { (z + 1, None) } else { (z, beyond(icon).or(icon)) })
}

/// Un nivel menos. Un tamaño continuo vuelve a su nivel (el más grande que no lo pasa).
fn zoom_out(ctx: &mut Ctx, args: &ActionArgs) -> R {
    set_zoom(ctx, args, "view.zoom_out", |z, icon| match icon {
        Some(s) if z == ZOOM_MAX && s > BEYOND[0] + 0.5 => (z, Some(BEYOND[0])),
        Some(_) => (z, None),
        None => (z.saturating_sub(1), None),
    })
}

fn zoom_reset(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let default = ctx.state.config.general.zoom;
    set_zoom(ctx, args, "view.zoom_reset", |_, _| (default, None))
}

/// El lado del icono en px (`size`, de 24 a 256) y el nivel que le corresponde (`zoom`). Lo
/// manda la cuadrícula con ctrl+rueda.
fn set_icon_size(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let size = args
        .float("size")
        .or_else(|| args.int("size").map(|i| i as f64))
        .filter(|s| s.is_finite())
        .ok_or_else(|| bad("view.set_icon_size", "size", "falta el tamaño"))? as f32;
    let level = args.int("zoom").and_then(|z| u8::try_from(z).ok());
    set_zoom(ctx, args, "view.set_icon_size", |z, _| (level.unwrap_or(z), Some(size)))
}

/// `nido-fs` no manda los ocultos si `show_hidden` es falso: al mostrarlos hay que volver a
/// listar (conservando la selección). Al ocultarlos basta con el filtro.
fn toggle_hidden(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let p = pane(ctx, args, "view.toggle_hidden")?;
    p.filter.show_hidden = !p.filter.show_hidden;
    if p.filter.show_hidden && p.list_command().is_some() {
        p.relist_keep_selection();
        list_or_mount(p, cmd);
    }
    Ok(())
}

fn parse_key(s: &str) -> SortKey {
    match s {
        "name" => SortKey::Name,
        "size" => SortKey::Size,
        "mtime" => SortKey::Mtime,
        "kind" => SortKey::Kind,
        "extension" => SortKey::Extension,
        otro => SortKey::Column(ColumnId(otro.to_string())),
    }
}

/// La clave de `view.sort`: `key` o, sin ella, `column` (el menú del encabezado). `None` si
/// falta o es la de permisos, por la que no se ordena.
fn sort_arg(args: &ActionArgs) -> Option<&str> {
    args.str("key").or_else(|| args.str("column")).filter(|k| !k.is_empty() && *k != "perms")
}

/// Atenúa «Ordenar por esta columna» en el menú del encabezado cuando no hay columna (clic a la
/// derecha de la última) o es la de permisos, en vez de ofrecerla y fallar.
fn sort_ok(q: &Query) -> bool {
    sort_arg(q.args).is_some() && q.target_pane().is_some()
}

/// Ordena por `key` (o, sin ella, por la columna `column` que aporta el menú del encabezado).
/// Si ya se ordenaba por esa clave invierte el sentido (clic en el encabezado de la columna);
/// `desc` lo fija explícitamente.
fn sort(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let k = sort_arg(args).ok_or_else(|| bad("view.sort", "key", "falta la clave (o es la de permisos)"))?;
    let key = parse_key(k);
    let p = pane(ctx, args, "view.sort")?;
    p.sort.desc = match args.bool("desc") {
        Some(d) => d,
        None if p.sort.key == key => !p.sort.desc,
        None => false,
    };
    p.sort.key = key;
    Ok(())
}

fn sort_desc(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let p = pane(ctx, args, "view.sort_desc")?;
    p.sort.desc = args.bool("on").unwrap_or(!p.sort.desc);
    Ok(())
}

fn folders_first(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let p = pane(ctx, args, "view.toggle_folders_first")?;
    p.sort.folders_first = !p.sort.folders_first;
    Ok(())
}

fn toggle_sidebar(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("view.toggle_sidebar"))?;
    w.sidebar.visible = !w.sidebar.visible;
    Ok(())
}

fn toggle_preview(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    ctx.state.layout.preview_panel = !ctx.state.layout.preview_panel;
    Ok(())
}

/// `color`: `"#rrggbb"`, `"accent"` (el del tema) o vacío / sin dar (el del tema de iconos).
fn folder_color(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let c = args.str("color").map(str::trim).unwrap_or("");
    let ok = c.is_empty()
        || c == "accent"
        || (c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit()));
    if !ok {
        return Err(bad("view.folder_color", "color", "debe ser \"#rrggbb\", \"accent\" o vacío"));
    }
    ctx.state.folder_color = (!c.is_empty()).then(|| c.to_string());
    Ok(())
}

fn filter(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let text = args.str("text").ok_or_else(|| bad("view.filter", "text", "falta el texto"))?.to_string();
    pane(ctx, args, "view.filter")?.filter.pattern = text;
    Ok(())
}

fn scroll(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let dy = args.float("dy").filter(|d| d.is_finite()).ok_or_else(|| bad("view.scroll", "dy", "falta dy"))? as f32;
    let p = pane(ctx, args, "view.scroll")?;
    p.scroll = (p.scroll + dy).max(0.0);
    Ok(())
}

/// Cambia el ancho de una columna de la vista de lista del panel (RFC 0002). `width = 0`
/// la deja flexible. Persistirla en `layout.toml` es cosa del binario.
fn column_width(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let col = args.str("column").ok_or_else(|| bad("view.column_width", "column", "falta column"))?.to_string();
    let width = args
        .float("width")
        .filter(|w| w.is_finite() && *w >= 0.0)
        .ok_or_else(|| bad("view.column_width", "width", "falta width (≥ 0)"))? as f32;
    let p = pane(ctx, args, "view.column_width")?;
    let ViewMode::List { columns } = &mut p.view else {
        return Err(bad("view.column_width", "pane", "el panel no está en modo lista"));
    };
    let c = columns
        .iter_mut()
        .find(|c| c.id.0 == col)
        .ok_or_else(|| bad("view.column_width", "column", "esa columna no está en la vista"))?;
    c.width = width;
    Ok(())
}

/// Ancho con el que entra una columna que se vuelve a mostrar: el de `layout.list_columns` si
/// está ahí, si no uno razonable.
fn default_width(layout: &[nido_core::config::ColumnSpec], id: &str) -> f32 {
    layout.iter().find(|c| c.id.0 == id).map(|c| c.width).unwrap_or(match id {
        "size" | "perms" => 90.0,
        "mtime" => 150.0,
        "kind" => 140.0,
        _ => 120.0,
    })
}

/// ¿Es un id de columna que la lista sabe mostrar?
fn known_column(id: &str) -> bool {
    matches!(id, "name" | "size" | "mtime" | "kind" | "perms") || id.starts_with("plugin:")
}

fn toggle_column_ok(q: &Query) -> bool {
    let Some(c) = q.args.str("column") else { return false };
    c != "name" && known_column(c) && q.target_pane().is_some_and(|p| matches!(p.view, ViewMode::List { .. }))
}

/// Agrega o quita una columna de la vista de lista del panel (RFC 0010). «Nombre» no se quita.
/// Al agregarla queda en el orden de `layout.list_columns` (las desconocidas, al final).
fn toggle_column(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let col = args.str("column").ok_or_else(|| bad("view.toggle_column", "column", "falta column"))?.to_string();
    if col == "name" {
        return Err(bad("view.toggle_column", "column", "la columna de nombre no se quita"));
    }
    if !known_column(&col) {
        return Err(bad("view.toggle_column", "column", "columna desconocida"));
    }
    let layout = ctx.state.layout.list_columns.clone();
    let p = pane(ctx, args, "view.toggle_column")?;
    let ViewMode::List { columns } = &mut p.view else {
        return Err(bad("view.toggle_column", "pane", "el panel no está en modo lista"));
    };
    if let Some(i) = columns.iter().position(|c| c.id.0 == col) {
        columns.remove(i);
        // Ordenar por una columna que ya no se ve confunde: se vuelve al nombre.
        if p.sort.key == SortKey::Column(ColumnId(col.clone())) || sort_key_name(&p.sort.key) == col {
            p.sort.key = SortKey::Name;
        }
        return Ok(());
    }
    let rank = |id: &str| layout.iter().position(|c| c.id.0 == id).unwrap_or(usize::MAX);
    let at = columns.iter().position(|c| rank(&c.id.0) > rank(&col)).unwrap_or(columns.len());
    let width = default_width(&layout, &col);
    columns.insert(at, nido_core::config::ColumnSpec { id: ColumnId(col), width });
    Ok(())
}

/// El id de columna que corresponde a una clave de orden integrada.
fn sort_key_name(k: &SortKey) -> &'static str {
    match k {
        SortKey::Size => "size",
        SortKey::Mtime => "mtime",
        SortKey::Kind => "kind",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::command::Command;
    use std::path::PathBuf;

    fn fx() -> Fx {
        Fx::new("/p", &["a", "b", ".h"])
    }

    fn zoom(f: &Fx) -> Option<u8> {
        match f.pane().view {
            ViewMode::Grid { zoom, .. } => Some(zoom),
            _ => None,
        }
    }

    fn icon(f: &Fx) -> Option<f32> {
        match f.pane().view {
            ViewMode::Grid { icon, .. } => icon,
            _ => None,
        }
    }

    #[test]
    fn zoom_continuo_y_mas_alla_del_nivel_4() {
        let mut f = fx();
        // ctrl+rueda: un tamaño cualquiera, recortado a 24…256.
        f.ok("view.set_icon_size", ActionArgs::new().with("size", 150.0).with("zoom", 4));
        assert_eq!((zoom(&f), icon(&f)), (Some(4), Some(150.0)));
        f.ok("view.set_icon_size", ActionArgs::new().with("size", 900).with("zoom", 4));
        assert_eq!(icon(&f), Some(256.0));
        assert!(!f.enabled("view.zoom_in", &none()), "ya está en el más grande");
        // El teclado baja por los escalones: 256 → 192 → nivel 4 → nivel 3.
        f.ok("view.zoom_out", none());
        assert_eq!(icon(&f), Some(192.0));
        f.ok("view.zoom_out", none());
        assert_eq!((zoom(&f), icon(&f)), (Some(4), None));
        f.ok("view.zoom_out", none());
        assert_eq!((zoom(&f), icon(&f)), (Some(3), None));
        // Y sube: nivel 4 → 192 → 256.
        f.ok("view.zoom_in", none());
        f.ok("view.zoom_in", none());
        assert_eq!(icon(&f), Some(192.0));
        f.ok("view.zoom_in", none());
        assert_eq!(icon(&f), Some(256.0));
        // Desde un tamaño intermedio, zoom_in va al nivel siguiente.
        f.ok("view.set_icon_size", ActionArgs::new().with("size", 70.0).with("zoom", 2));
        f.ok("view.zoom_in", none());
        assert_eq!((zoom(&f), icon(&f)), (Some(3), None));
        // reset vuelve al de la configuración, sin tamaño continuo.
        f.ok("view.set_icon_size", ActionArgs::new().with("size", 30.0).with("zoom", 0));
        f.ok("view.zoom_reset", none());
        assert_eq!((zoom(&f), icon(&f)), (Some(f.s.config.general.zoom), None));
    }

    #[test]
    fn grid_list_y_toggle_mode() {
        let mut f = fx();
        assert!(matches!(f.pane().view, ViewMode::Grid { .. }));
        f.ok("view.list", none());
        assert!(matches!(&f.pane().view, ViewMode::List { columns } if *columns == f.s.layout.list_columns));
        f.ok("view.grid", none());
        assert_eq!(zoom(&f), Some(f.s.config.general.zoom));
        f.ok("view.toggle_mode", none());
        assert!(matches!(f.pane().view, ViewMode::List { .. }));
        f.ok("view.toggle_mode", none());
        assert!(matches!(f.pane().view, ViewMode::Grid { .. }));
        assert!(f.take().is_empty());
    }

    #[test]
    fn grid_no_pierde_el_zoom_si_ya_es_grid() {
        let mut f = fx();
        f.ok("view.zoom_in", none());
        let z = zoom(&f);
        f.ok("view.grid", none());
        assert_eq!(zoom(&f), z);
    }

    #[test]
    fn zoom_con_topes_y_reset() {
        let mut f = fx();
        assert_eq!(zoom(&f), Some(2));
        f.ok("view.zoom_in", none());
        f.ok("view.zoom_in", none());
        assert_eq!(zoom(&f), Some(4));
        // Pasado el nivel 4 sigue por 192 y 256 px; ahí se acaba.
        f.ok("view.zoom_in", none());
        f.ok("view.zoom_in", none());
        assert_eq!(icon(&f), Some(256.0));
        assert!(!f.enabled("view.zoom_in", &none()));
        f.ok("view.zoom_reset", none());
        assert_eq!(zoom(&f), Some(2));
        f.ok("view.zoom_out", none());
        f.ok("view.zoom_out", none());
        assert_eq!(zoom(&f), Some(0));
        assert!(!f.enabled("view.zoom_out", &none()));
        // En la vista de lista el zoom no aplica.
        f.ok("view.list", none());
        assert!(!f.enabled("view.zoom_in", &none()) && !f.enabled("view.zoom_reset", &none()));
    }

    #[test]
    fn toggle_hidden_relista_solo_al_mostrar() {
        let mut f = fx();
        f.select(&["a"]);
        f.ok("view.toggle_hidden", none());
        assert!(f.pane().filter.show_hidden);
        let cmds = f.take();
        assert!(matches!(&cmds[..], [Command::List { show_hidden: true, generation: 1, .. }]));
        assert_eq!(f.pane().pending_select, vec![PathBuf::from("/p/a")]);
        f.ok("view.toggle_hidden", none());
        assert!(!f.pane().filter.show_hidden);
        assert!(f.take().is_empty(), "ocultar no necesita volver a listar");
    }

    #[test]
    fn sort_por_clave_y_clic_repetido_invierte() {
        let mut f = fx();
        f.ok("view.sort", ActionArgs::new().with("key", "size"));
        assert_eq!((f.pane().sort.key.clone(), f.pane().sort.desc), (SortKey::Size, false));
        f.ok("view.sort", ActionArgs::new().with("key", "size"));
        assert!(f.pane().sort.desc);
        f.ok("view.sort", ActionArgs::new().with("key", "size"));
        assert!(!f.pane().sort.desc);
        f.ok("view.sort", ActionArgs::new().with("key", "mtime").with("desc", true));
        assert_eq!((f.pane().sort.key.clone(), f.pane().sort.desc), (SortKey::Mtime, true));
        f.ok("view.sort", ActionArgs::new().with("key", "plugin:x.autor"));
        assert_eq!(f.pane().sort.key, SortKey::Column(ColumnId("plugin:x.autor".into())));
        for (k, want) in [("name", SortKey::Name), ("kind", SortKey::Kind), ("extension", SortKey::Extension)] {
            f.ok("view.sort", ActionArgs::new().with("key", k));
            assert_eq!(f.pane().sort.key, want);
        }
        assert!(!f.enabled("view.sort", &none()));
        assert!(matches!(f.run("view.sort", none()), Err(ActionError::Disabled(_))));
    }

    #[test]
    fn sort_desc_y_carpetas_primero() {
        let mut f = fx();
        assert!(!f.pane().sort.desc);
        f.ok("view.sort_desc", none());
        assert!(f.pane().sort.desc);
        f.ok("view.sort_desc", ActionArgs::new().with("on", true));
        assert!(f.pane().sort.desc);
        f.ok("view.sort_desc", ActionArgs::new().with("on", false));
        assert!(!f.pane().sort.desc);
        assert!(f.pane().sort.folders_first);
        f.ok("view.toggle_folders_first", none());
        assert!(!f.pane().sort.folders_first);
    }

    #[test]
    fn color_de_las_carpetas() {
        let mut f = fx();
        f.ok("view.folder_color", ActionArgs::new().with("color", "accent"));
        assert_eq!(f.s.folder_color.as_deref(), Some("accent"));
        f.ok("view.folder_color", ActionArgs::new().with("color", "#a1b2c3"));
        assert_eq!(f.s.folder_color.as_deref(), Some("#a1b2c3"));
        assert!(f.run("view.folder_color", ActionArgs::new().with("color", "rojo")).is_err());
        f.ok("view.folder_color", none());
        assert_eq!(f.s.folder_color, None);
    }

    #[test]
    fn paneles_laterales() {
        let mut f = fx();
        let (sb, pv) = (f.s.window(f.win).unwrap().sidebar.visible, f.s.layout.preview_panel);
        f.ok("view.toggle_sidebar", none());
        f.ok("view.toggle_preview", none());
        assert_eq!(f.s.window(f.win).unwrap().sidebar.visible, !sb);
        assert_eq!(f.s.layout.preview_panel, !pv);
        f.ok("view.toggle_sidebar", none());
        assert_eq!(f.s.window(f.win).unwrap().sidebar.visible, sb);
    }

    #[test]
    fn filter_y_scroll() {
        let mut f = fx();
        f.ok("view.filter", ActionArgs::new().with("text", "ab"));
        assert_eq!(f.pane().filter.pattern, "ab");
        f.ok("view.filter", ActionArgs::new().with("text", ""));
        assert_eq!(f.pane().filter.pattern, "");
        assert!(matches!(f.run("view.filter", none()), Err(ActionError::BadArgs { .. })));
        f.ok("view.list", none());
        f.ok("view.column_width", ActionArgs::new().with("column", "size").with("width", 120.0));
        let nido_core::state::ViewMode::List { columns } = &f.pane().view else { panic!() };
        assert_eq!(columns.iter().find(|c| c.id.0 == "size").unwrap().width, 120.0);
        f.ok("view.scroll", ActionArgs::new().with("dy", 120.5));
        assert_eq!(f.pane().scroll, 120.5);
        f.ok("view.scroll", ActionArgs::new().with("dy", -500));
        assert_eq!(f.pane().scroll, 0.0, "no baja de cero");
        assert!(matches!(f.run("view.scroll", none()), Err(ActionError::BadArgs { .. })));
    }

    fn columnas(f: &Fx) -> Vec<String> {
        match &f.pane().view {
            ViewMode::List { columns } => columns.iter().map(|c| c.id.0.clone()).collect(),
            otro => panic!("no es lista: {otro:?}"),
        }
    }

    fn col(c: &str) -> ActionArgs {
        ActionArgs::new().with("column", c)
    }

    #[test]
    fn toggle_column_quita_y_vuelve_a_poner_en_su_lugar() {
        let mut f = fx();
        assert!(!f.enabled("view.toggle_column", &col("size")), "solo en la vista de lista");
        f.ok("view.list", none());
        assert_eq!(columnas(&f), ["name", "size", "mtime", "kind"]);
        f.ok("view.toggle_column", col("size"));
        assert_eq!(columnas(&f), ["name", "mtime", "kind"]);
        f.ok("view.toggle_column", col("perms"));
        assert_eq!(columnas(&f), ["name", "mtime", "kind", "perms"], "las que no están en el layout, al final");
        f.ok("view.toggle_column", col("size"));
        assert_eq!(columnas(&f), ["name", "size", "mtime", "kind", "perms"], "vuelve a su lugar");
        let ancho = match &f.pane().view {
            ViewMode::List { columns } => columns[1].width,
            _ => 0.0,
        };
        assert_eq!(ancho, 90.0);
    }

    #[test]
    fn toggle_column_no_quita_el_nombre_ni_acepta_desconocidas() {
        let mut f = fx();
        f.ok("view.list", none());
        assert!(!f.enabled("view.toggle_column", &col("name")));
        assert!(!f.enabled("view.toggle_column", &col("inventada")));
        assert!(!f.enabled("view.toggle_column", &none()));
        assert!(matches!(f.run("view.toggle_column", col("name")), Err(ActionError::Disabled(_))));
        f.ok("view.toggle_column", col("plugin:x.autor"));
        assert_eq!(columnas(&f).last().unwrap(), "plugin:x.autor");
    }

    #[test]
    fn quitar_la_columna_por_la_que_se_ordena_vuelve_al_nombre() {
        let mut f = fx();
        f.ok("view.list", none());
        f.ok("view.sort", ActionArgs::new().with("key", "size"));
        f.ok("view.toggle_column", col("size"));
        assert_eq!(f.pane().sort.key, SortKey::Name);
    }

    #[test]
    fn sort_acepta_column_del_menu_del_encabezado() {
        let mut f = fx();
        f.ok("view.sort", col("mtime"));
        assert_eq!(f.pane().sort.key, SortKey::Mtime);
        assert!(f.run("view.sort", col("perms")).is_err());
        assert!(!f.enabled("view.sort", &col("perms")), "el menú la atenúa");
        assert!(!f.enabled("view.sort", &col("")));
        // `key` gana sobre `column`.
        f.ok("view.sort", col("mtime").with("key", "size"));
        assert_eq!(f.pane().sort.key, SortKey::Size);
    }
}
