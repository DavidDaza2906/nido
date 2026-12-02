//! `ops.*`: copiar, mover, borrar, renombrar, crear, deshacer, papelera, arrastrar y soltar y
//! las respuestas a los diálogos de trabajos.

use crate::act_if;
use crate::common::*;
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::{Command, ConflictAnswer, JobSpec};
use nido_core::config::DragDefault;
use nido_core::event::NoticeLevel;
use nido_core::ids::JobId;
use nido_core::location::Location;
use nido_core::state::{ClipMode, Modal, Pane};
use std::path::{Path, PathBuf};

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("ops.copy", "Copy", "edit-copy", copy, has_items_ok));
    r.replace(act_if("ops.cut", "Cut", "edit-cut", cut, cut_ok));
    r.replace(act_if("ops.paste", "Paste", "edit-paste", paste, paste_ok));
    r.replace(act_if("ops.paste_link", "Paste as link", "insert-link", paste_link, paste_link_ok));
    r.replace(act_if("ops.copy_path", "Copy path", "edit-copy", copy_path, copy_path_ok));
    r.replace(act_if("ops.trash", "Move to Trash", "user-trash", trash, trash_ok));
    r.replace(act_if("ops.delete", "Delete permanently", "edit-delete", delete, trash_ok));
    r.replace(act_if("ops.rename", "Rename", "edit-rename", rename, write_items_ok));
    r.replace(act_if("ops.rename_many", "Rename multiple", "edit-rename", rename_many, write_items_ok));
    r.replace(act_if("ops.mkdir", "New folder", "folder-new", mkdir, writable_ok));
    r.replace(act_if("ops.touch", "New file", "document-new", touch, writable_ok));
    r.replace(act_if("ops.hide", "Hide", "view-hidden", hide, hide_ok));
    r.replace(act_if("ops.unhide", "Unhide", "view-visible", unhide, unhide_ok));
    r.replace(act_if("ops.duplicate", "Duplicate", "edit-copy", duplicate, duplicate_ok));
    r.replace(act_if("ops.undo", "Undo", "edit-undo", undo, undo_ok));
    r.replace(act_if("ops.extract", "Extract here", "archive-extract", extract, extract_ok));
    r.replace(act_if("ops.compress", "Compress", "archive-insert", compress, compress_ok));
    r.replace(act_if("ops.restore", "Restore", "document-revert", restore, restore_ok));
    r.replace(act_if("ops.empty_trash", "Empty Trash", "trash-empty", empty_trash, empty_trash_ok));
    r.replace(act_if("ops.folder_color", "Folder color", "color-management", folder_color, folder_color_ok));
    r.replace(act_if("ops.drop", "Drop here", "", drop_items, drop_ok).hidden_from_palette());
    r.replace(act_if("ops.answer_conflict", "Answer conflict", "", answer_conflict, job_arg_ok).hidden_from_palette());
    r.replace(act_if("ops.cancel_job", "Cancel job", "process-stop", cancel_job, job_arg_ok).hidden_from_palette());
}

// ---------------------------------------------------------------- condiciones

fn folder_color_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| !dir_targets(p, q.args).is_empty())
}

/// `color = "#rrggbb"` pinta las carpetas de destino de ese color; vacío (o sin dar) les quita
/// el suyo. Se guarda aparte (`colores.toml`) con el `Command::Plugin` `nido` / `save_folder_colors`.
fn folder_color(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let c = args.str("color").map(str::trim).unwrap_or("").to_ascii_lowercase();
    let ok = c.is_empty() || (c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit()));
    if !ok {
        return Err(bad("ops.folder_color", "color", "must be \"#rrggbb\" or empty"));
    }
    let dirs = ctx.target_pane(args).map(|p| dir_targets(p, args)).unwrap_or_default();
    let mut cambio = false;
    for d in dirs {
        let Some(k) = d.to_str().filter(|_| d.is_absolute()) else { continue };
        let k = k.trim_end_matches('/').to_string();
        let antes = if c.is_empty() {
            ctx.state.folder_colors.remove(&k)
        } else {
            ctx.state.folder_colors.insert(k, c.clone())
        };
        cambio |= antes.as_deref() != (!c.is_empty()).then_some(c.as_str());
    }
    if cambio {
        ctx.send(Command::Plugin {
            plugin: nido_core::ids::PluginId("nido".into()),
            name: "save_folder_colors".into(),
            payload: toml::Value::Table(toml::Table::new()),
        });
    }
    Ok(())
}

fn items(q: &Query) -> Vec<PathBuf> {
    q.target_pane().map(|p| item_paths(p, q.args)).unwrap_or_default()
}

fn has_items_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| has_files(p) && !item_paths(p, q.args).is_empty())
}

/// Se puede cortar de carpetas reales (no de la papelera: ahí se restaura).
fn cut_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| !on_trash(p)) && has_items_ok(q)
}

/// Dónde pegaría: `path`, la carpeta bajo `entry`, o la carpeta del panel.
fn paste_dest(p: &Pane, args: &ActionArgs) -> Option<PathBuf> {
    if let Some(d) = args.path("path") {
        return Some(d);
    }
    if let Some(id) = args.entry("entry")
        && let Some(e) = p.entry(id)
        && e.is_dir_like()
        && !on_trash(p)
    {
        return Some(e.path.clone());
    }
    match &p.location {
        Location::Local(d) => Some(d.clone()),
        _ => None,
    }
}

fn paste_ok(q: &Query) -> bool {
    // Mientras el `Move` de un corte sigue en marcha no se vuelve a pegar lo mismo.
    (!q.state.clipboard.paths.is_empty() || q.state.clipboard.image.is_some())
        && q.state.clipboard.moving.is_none()
        && q.target_pane().is_some_and(|p| paste_dest(p, q.args).is_some())
}

/// Un enlace necesita archivos (una imagen copiada no es uno).
fn paste_link_ok(q: &Query) -> bool {
    paste_ok(q) && !q.state.clipboard.paths.is_empty()
}

fn copy_path_ok(q: &Query) -> bool {
    has_items_ok(q) || q.target_pane().is_some_and(|p| p.location.path().is_some())
}

/// Pueden tocarse sin ser de la papelera (renombrar, comprimir…): hay entradas y la carpeta es
/// real (local o resultados de búsqueda).
fn write_items_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| matches!(p.location, Location::Local(_) | Location::Search { .. }))
        && !items(q).is_empty()
}

/// Lo que se puede anotar en `.hidden`: nombres que no empiezan con punto.
fn hideable(q: &Query) -> Vec<(bool, bool)> {
    let Some(p) = q.target_pane() else { return vec![] };
    if !matches!(p.location, Location::Local(_) | Location::Search { .. }) {
        return vec![];
    }
    item_entries(p, q.args).iter().map(|e| (e.hidden, e.name.as_encoded_bytes().first() == Some(&b'.'))).collect()
}

fn hide_ok(q: &Query) -> bool {
    hideable(q).iter().any(|&(hidden, dot)| !hidden && !dot)
}

fn unhide_ok(q: &Query) -> bool {
    hideable(q).iter().any(|&(hidden, dot)| hidden && !dot)
}

fn writable_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| p.location.is_writable_kind())
}

fn trash_ok(q: &Query) -> bool {
    has_items_ok(q)
}

fn duplicate_ok(q: &Query) -> bool {
    write_items_ok(q)
}

fn undo_ok(q: &Query) -> bool {
    match q.args.int("job").and_then(|j| u64::try_from(j).ok()) {
        Some(j) => q.state.undo.iter().any(|u| u.job == JobId(j)),
        None => !q.state.undo.is_empty(),
    }
}

fn extract_ok(q: &Query) -> bool {
    let Some(p) = q.target_pane() else { return false };
    matches!(p.location, Location::Local(_) | Location::Search { .. }) && {
        let es = item_entries(p, q.args);
        !es.is_empty() && es.iter().all(|e| !e.is_dir_like())
    }
}

fn compress_ok(q: &Query) -> bool {
    write_items_ok(q)
}

fn restore_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(on_trash) && !items(q).is_empty()
}

fn empty_trash_ok(q: &Query) -> bool {
    match q.target_pane() {
        Some(p) if on_trash(p) => !p.listing.entries.is_empty(),
        _ => true,
    }
}

fn drop_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| paste_dest(p, q.args).is_some())
}

fn job_arg_ok(q: &Query) -> bool {
    match q.args.int("job").and_then(|j| u64::try_from(j).ok()) {
        Some(j) => q.state.jobs.iter().any(|v| v.id == JobId(j)),
        None => false,
    }
}

// ---------------------------------------------------------------- portapapeles

fn copy(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let paths = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.copy"))?;
        item_paths(p, args)
    };
    if paths.is_empty() {
        return Ok(());
    }
    ctx.state.clipboard.set_files(paths, ClipMode::Copy);
    Ok(())
}

fn cut(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let paths = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.cut"))?;
        item_paths(p, args)
    };
    if paths.is_empty() {
        return Ok(());
    }
    ctx.state.clipboard.set_files(paths, ClipMode::Cut);
    Ok(())
}

/// Pega lo del portapapeles. Cortar y pegar mueve y vacía el portapapeles; copiar y pegar
/// puede repetirse. Los conflictos los pregunta `nido-ops` con `JobConflict`.
fn paste(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let dest = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.paste"))?;
        paste_dest(p, args).ok_or_else(|| bad("ops.paste", "path", "cannot paste here"))?
    };
    let sources = ctx.state.clipboard.paths.clone();
    if sources.is_empty() {
        // Una imagen copiada en otra app: se guarda como archivo (si el nombre está tomado,
        // el trabajo elige otro).
        if let Some((bytes, ext)) = ctx.state.clipboard.image.clone() {
            send_job(
                ctx,
                JobSpec::WriteData {
                    bytes,
                    name: nido_core::i18n::fill(nido_core::i18n::tr("Pasted image.{ext}"), &[("ext", &ext)]),
                    dest,
                },
            );
        }
        return Ok(());
    }
    match ctx.state.clipboard.mode {
        ClipMode::Copy => {
            send_job(ctx, JobSpec::Copy { sources, dest });
        }
        ClipMode::Cut => {
            // Lo cortado se conserva hasta que el `Move` termine bien (`State::apply` lo vacía
            // en `JobDone { Done }`): si falla, `ctrl+v` puede reintentar.
            let job = send_job(ctx, JobSpec::Move { sources, dest });
            ctx.state.clipboard.moving = Some(job);
        }
    }
    Ok(())
}

fn paste_link(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let dest = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.paste_link"))?;
        paste_dest(p, args).ok_or_else(|| bad("ops.paste_link", "path", "cannot paste here"))?
    };
    let sources = ctx.state.clipboard.paths.clone();
    if sources.is_empty() {
        return Ok(());
    }
    send_job(ctx, JobSpec::Link { sources, dest });
    Ok(())
}

fn copy_path(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let paths = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.copy_path"))?;
        let v = item_paths(p, args);
        if v.is_empty() { p.location.path().map(Path::to_path_buf).into_iter().collect() } else { v }
    };
    if paths.is_empty() {
        return Ok(());
    }
    let text = paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
    ctx.state.clipboard.set_text(text);
    Ok(())
}

// ---------------------------------------------------------------- borrar

/// A la papelera. Pide confirmación si `confirm_trash` está activo (el diálogo vuelve a
/// llamar con `confirmed = true` y las mismas `paths`). Dentro de la papelera, borra para
/// siempre.
fn set_hidden(ctx: &mut Ctx, args: &ActionArgs, hide: bool) -> R {
    let paths = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.hide"))?;
        item_paths(p, args)
    };
    if !paths.is_empty() {
        send_job(ctx, JobSpec::SetHidden { paths, hide });
    }
    Ok(())
}

fn hide(ctx: &mut Ctx, args: &ActionArgs) -> R {
    set_hidden(ctx, args, true)
}

fn unhide(ctx: &mut Ctx, args: &ActionArgs) -> R {
    set_hidden(ctx, args, false)
}

fn trash(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (paths, in_trash) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.trash"))?;
        (item_paths(p, args), on_trash(p))
    };
    if in_trash {
        return delete(ctx, args);
    }
    if paths.is_empty() {
        return Ok(());
    }
    if ctx.state.config.general.confirm_trash && !args.bool("confirmed").unwrap_or(false) {
        let wid = ctx.window;
        if let Some(w) = ctx.state.window_mut(wid) {
            push_modal(w, Modal::ConfirmTrash { paths });
        }
        return Ok(());
    }
    close_confirms(ctx);
    send_job(ctx, JobSpec::Trash { paths });
    Ok(())
}

/// Borra para siempre (con `DeleteFromTrash` si el panel es la papelera). Pide confirmación si
/// `confirm_delete` está activo.
fn delete(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (paths, in_trash) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.delete"))?;
        (item_paths(p, args), on_trash(p))
    };
    if paths.is_empty() {
        return Ok(());
    }
    if ctx.state.config.general.confirm_delete && !args.bool("confirmed").unwrap_or(false) {
        let wid = ctx.window;
        if let Some(w) = ctx.state.window_mut(wid) {
            push_modal(w, Modal::ConfirmDelete { paths });
        }
        return Ok(());
    }
    close_confirms(ctx);
    let spec = if in_trash { JobSpec::DeleteFromTrash { items: paths } } else { JobSpec::Delete { paths } };
    send_job(ctx, spec);
    Ok(())
}

/// Quita los diálogos de confirmación abiertos en la ventana (ya se confirmó).
fn close_confirms(ctx: &mut Ctx) {
    if let Some(w) = ctx.win_mut() {
        w.modals.retain(|m| {
            !matches!(m, Modal::ConfirmTrash { .. } | Modal::ConfirmDelete { .. } | Modal::ConfirmEmptyTrash)
        });
    }
}

fn restore(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let paths = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.restore"))?;
        if !on_trash(p) {
            return Err(bad("ops.restore", "pane", "restore only works from the Trash"));
        }
        item_paths(p, args)
    };
    if paths.is_empty() {
        return Ok(());
    }
    send_job(ctx, JobSpec::Restore { items: paths });
    Ok(())
}

fn empty_trash(ctx: &mut Ctx, args: &ActionArgs) -> R {
    if ctx.state.config.general.confirm_delete && !args.bool("confirmed").unwrap_or(false) {
        let wid = ctx.window;
        if let Some(w) = ctx.state.window_mut(wid) {
            push_modal(w, Modal::ConfirmEmptyTrash);
        }
        return Ok(());
    }
    close_confirms(ctx);
    send_job(ctx, JobSpec::EmptyTrash);
    Ok(())
}

// ---------------------------------------------------------------- renombrar y crear

/// La carpeta donde se crea algo: la del panel.
fn here(
    ctx: &Ctx,
    args: &ActionArgs,
    id: &'static str,
) -> Result<(nido_core::PaneId, PathBuf), nido_core::ActionError> {
    let p = ctx.target_pane(args).ok_or_else(|| no_pane(id))?;
    match &p.location {
        Location::Local(d) => Ok((p.id, d.clone())),
        _ => Err(bad(id, "pane", "nothing can be created here")),
    }
}

fn name_arg(args: &ActionArgs, key: &str, id: &'static str) -> Result<Option<String>, nido_core::ActionError> {
    match args.str(key) {
        None => Ok(None),
        Some(n) => valid_name(n).map(|_| Some(n.to_string())).map_err(|why| bad(id, key, why)),
    }
}

/// Sin `name`: abre el diálogo de renombrar (o el de renombrar varios si hay más de uno). Con
/// `name` (lo que devuelve el diálogo): renombra la entrada.
fn rename(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let name = name_arg(args, "name", "ops.rename")?;
    let (pane, ents) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.rename"))?;
        (
            p.id,
            item_entries(p, args)
                .into_iter()
                .map(|e| (e.id, e.path.clone(), e.name_lossy().into_owned()))
                .collect::<Vec<_>>(),
        )
    };
    let wid = ctx.window;
    match (name, ents.as_slice()) {
        (_, []) => Ok(()),
        (None, [(id, _, _)]) => {
            if let Some(w) = ctx.state.window_mut(wid) {
                push_modal(w, Modal::Rename { pane, entry: *id });
            }
            Ok(())
        }
        (None, many) => {
            let entries = many.iter().map(|(id, _, _)| *id).collect();
            if let Some(w) = ctx.state.window_mut(wid) {
                push_modal(w, Modal::RenameMany { pane, entries });
            }
            Ok(())
        }
        (Some(new), [(id, from, old)]) => {
            if let Some(w) = ctx.state.window_mut(wid) {
                w.modals.retain(|m| !matches!(m, Modal::Rename { entry, .. } if entry == id));
            }
            if *old != new {
                let to = from.with_file_name(&new);
                send_job(ctx, JobSpec::Rename { from: from.clone(), to });
            }
            Ok(())
        }
        (Some(_), _) => Err(bad("ops.rename", "name", "with `name`, exactly one entry must be given")),
    }
}

/// Sin `names`: abre el diálogo. Con `names` (un nombre nuevo por cada entrada, en el orden de
/// `entries` o de la selección): renombra en lote.
fn rename_many(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let names: Vec<String> = match args.0.get("names").and_then(|v| v.as_array()) {
        Some(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        None => vec![],
    };
    let (pane, ents) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.rename_many"))?;
        (
            p.id,
            item_entries(p, args)
                .into_iter()
                .map(|e| (e.id, e.path.clone(), e.name_lossy().into_owned()))
                .collect::<Vec<_>>(),
        )
    };
    if ents.is_empty() {
        return Ok(());
    }
    let wid = ctx.window;
    if names.is_empty() {
        let entries = ents.iter().map(|(id, _, _)| *id).collect();
        if let Some(w) = ctx.state.window_mut(wid) {
            push_modal(w, Modal::RenameMany { pane, entries });
        }
        return Ok(());
    }
    if names.len() != ents.len() {
        return Err(bad("ops.rename_many", "names", "there must be one name per entry"));
    }
    for n in &names {
        valid_name(n).map_err(|why| bad("ops.rename_many", "names", why))?;
    }
    let pairs: Vec<(PathBuf, PathBuf)> = ents
        .iter()
        .zip(&names)
        .filter(|((_, _, old), new)| old != *new)
        .map(|((_, from, _), new)| (from.clone(), from.with_file_name(new)))
        .collect();
    if let Some(w) = ctx.state.window_mut(wid) {
        w.modals.retain(|m| !matches!(m, Modal::RenameMany { .. }));
    }
    if !pairs.is_empty() {
        send_job(ctx, JobSpec::RenameMany { pairs });
    }
    Ok(())
}

fn mkdir(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (pane, dir) = here(ctx, args, "ops.mkdir")?;
    let wid = ctx.window;
    match name_arg(args, "name", "ops.mkdir")? {
        None => {
            if let Some(w) = ctx.state.window_mut(wid) {
                push_modal(w, Modal::NewFolder { pane });
            }
        }
        Some(n) => {
            if let Some(w) = ctx.state.window_mut(wid) {
                w.modals.retain(|m| !matches!(m, Modal::NewFolder { .. }));
            }
            send_job(ctx, JobSpec::Mkdir { path: dir.join(n) });
        }
    }
    Ok(())
}

/// Sin `name` ni `template`: abre el diálogo. Con `template` y sin `name` crea ya el archivo
/// con el nombre de la plantilla (el diálogo de nombre no sabe de plantillas).
fn touch(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (pane, dir) = here(ctx, args, "ops.touch")?;
    let template = args.path("template");
    let name = match name_arg(args, "name", "ops.touch")? {
        Some(n) => Some(n),
        None => template.as_ref().and_then(|t| t.file_name()).map(|n| n.to_string_lossy().into_owned()),
    };
    let wid = ctx.window;
    match name {
        None => {
            if let Some(w) = ctx.state.window_mut(wid) {
                push_modal(w, Modal::NewFile { pane });
            }
        }
        Some(n) => {
            if let Some(w) = ctx.state.window_mut(wid) {
                w.modals.retain(|m| !matches!(m, Modal::NewFile { .. }));
            }
            send_job(ctx, JobSpec::Touch { path: dir.join(n), template });
        }
    }
    Ok(())
}

/// Copia cada elemento en su propia carpeta: `nido-ops` ve que el destino es el origen y le
/// busca un nombre libre (`foto (2).jpg`). Un trabajo por carpeta de origen.
fn duplicate(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let paths = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.duplicate"))?;
        item_paths(p, args)
    };
    let mut by_dir: Vec<(PathBuf, Vec<PathBuf>)> = vec![];
    for p in paths {
        let Some(dir) = p.parent().map(Path::to_path_buf) else { continue };
        match by_dir.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, v)) => v.push(p),
            None => by_dir.push((dir, vec![p])),
        }
    }
    for (dest, sources) in by_dir {
        send_job(ctx, JobSpec::Copy { sources, dest });
    }
    Ok(())
}

// ---------------------------------------------------------------- deshacer, archivos comprimidos

fn undo(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let job =
        match args.int("job") {
            Some(j) => JobId(u64::try_from(j).map_err(|_| bad("ops.undo", "job", "invalid id"))?),
            None => ctx.state.undo.last().map(|u| u.job).ok_or_else(|| {
                nido_core::ActionError::Failed(nido_core::i18n::tr("there is nothing to undo").into())
            })?,
        };
    if !ctx.state.undo.iter().any(|u| u.job == job) {
        return Err(bad("ops.undo", "job", "that job can no longer be undone"));
    }
    // Sale de la lista ya: dos ctrl+z seguidos no deshacen dos veces lo mismo. El servicio
    // confirma con `UndoDropped` (que aquí ya no encuentra nada).
    ctx.state.undo.retain(|u| u.job != job);
    ctx.send(Command::Undo(job));
    Ok(())
}

/// Extrae cada archivo seleccionado en su carpeta (o en `dest`).
fn extract(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let archives: Vec<PathBuf> = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.extract"))?;
        item_entries(p, args).into_iter().filter(|e| !e.is_dir_like()).map(|e| e.path.clone()).collect()
    };
    let dest_arg = args.path("dest");
    for archive in archives {
        let Some(dest) = dest_arg.clone().or_else(|| archive.parent().map(Path::to_path_buf)) else { continue };
        send_job(ctx, JobSpec::Extract { archive, dest });
    }
    Ok(())
}

/// Comprime lo seleccionado. `dest` es la ruta del archivo; si falta se arma con `format`
/// (`zip` por defecto; también `7z`, `tar`, `tar.gz`, `tar.xz`, `tar.bz2`, `tar.zst`) y el
/// nombre del elemento (o el de la carpeta si son varios).
///
/// Sin `dest` **ni** `format` abre el diálogo `Modal::Compress` (RFC 0006): la UI elige nombre
/// y formato y vuelve a llamar con `dest`. Con `format` solo, arma el nombre sin preguntar
/// (menús con un formato fijo).
fn compress(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (pane, sources, dir, one_name) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.compress"))?;
        let sources = item_paths(p, args);
        let dir = p.location.path().map(Path::to_path_buf);
        let one =
            (sources.len() == 1).then(|| sources[0].file_name().map(|n| n.to_string_lossy().into_owned())).flatten();
        (p.id, sources, dir, one)
    };
    if sources.is_empty() {
        return Ok(());
    }
    let wid = ctx.window;
    if args.path("dest").is_none() && args.str("format").is_none() {
        if let Some(w) = ctx.state.window_mut(wid) {
            push_modal(w, Modal::Compress { pane, paths: sources });
        }
        return Ok(());
    }
    if let Some(w) = ctx.state.window_mut(wid) {
        w.modals.retain(|m| !matches!(m, Modal::Compress { .. }));
    }
    let dest = match args.path("dest") {
        Some(d) => d,
        None => {
            let dir = dir
                .or_else(|| sources[0].parent().map(Path::to_path_buf))
                .ok_or_else(|| bad("ops.compress", "dest", "unknown where to create the archive"))?;
            let fmt = args.str("format").unwrap_or("zip").trim_start_matches('.');
            if !matches!(fmt, "zip" | "7z" | "tar" | "tar.gz" | "tar.xz" | "tar.bz2" | "tar.zst") {
                return Err(bad("ops.compress", "format", "unknown format"));
            }
            let stem = one_name
                .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| nido_core::i18n::tr("archive").into());
            dir.join(format!("{stem}.{fmt}"))
        }
    };
    send_job(ctx, JobSpec::Compress { sources, dest });
    Ok(())
}

// ---------------------------------------------------------------- arrastrar y soltar

fn uri_to_path(u: &str) -> Option<PathBuf> {
    let rest = u.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    rest.starts_with('/').then(|| bytes_to_path(percent_decode(rest)))
}

/// El punto de montaje conocido (de `State::devices`) más largo que contiene `p`.
fn mount_of<'a>(st: &'a nido_core::State, p: &Path) -> Option<&'a Path> {
    st.devices
        .iter()
        .filter_map(|d| d.mount.as_deref())
        .filter(|m| p.starts_with(m))
        .max_by_key(|m| m.as_os_str().len())
}

/// Si `a` y `b` están en el mismo disco, según los puntos de montaje que conoce el estado.
/// **Sin E/S**: un `stat` en el hilo de la UI sobre un montaje de red colgado (sshfs, gvfs-fuse,
/// NFS) lo congelaría. Lo que no está bajo ningún dispositivo conocido cuenta como el sistema.
fn same_fs(st: &nido_core::State, a: &Path, b: &Path) -> bool {
    mount_of(st, a) == mount_of(st, b)
}

/// Lo que llega por arrastrar y soltar: `paths` y `uris` (los `file://` se vuelven rutas y los
/// `http(s)://` se descargan), a `dest`/`entry`/el panel. `action`: `copy`, `move`, `link` o
/// `ask`; sin ella decide `drag_same_fs` / `drag_other_fs` de la configuración. Los bytes
/// sueltos (una imagen) no caben en los argumentos: el binario manda `JobSpec::WriteData`.
///
/// `ask` abre `Modal::DropAsk` (RFC 0006): la UI responde con `ops.drop { action, dest, paths }`.
fn drop_items(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (pane_id, dest) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("ops.drop"))?;
        (p.id, paste_dest(p, args).ok_or_else(|| bad("ops.drop", "dest", "cannot drop here"))?)
    };
    let dest = args.path("dest").unwrap_or(dest);
    let mut files = args.paths("paths");
    let mut urls = vec![];
    if let Some(a) = args.0.get("uris").and_then(|v| v.as_array()) {
        for u in a.iter().filter_map(|v| v.as_str()) {
            match uri_to_path(u) {
                Some(p) => files.push(p),
                None if u.starts_with("http://") || u.starts_with("https://") || u.starts_with("ftp://") => {
                    urls.push(u.to_string())
                }
                None => {}
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    files.retain(|p| seen.insert(p.clone()));
    // Nunca soltar algo sobre sí mismo ni dentro de sí mismo (una carpeta en su propia
    // subcarpeta): se descarta y se avisa. Es una guarda léxica, sin E/S.
    let before = files.len();
    files.retain(|p| !dest.starts_with(p));
    if files.len() != before {
        ctx.state.notice(NoticeLevel::Warning, nido_core::i18n::tr("Cannot drop an item onto or into itself"));
    }
    for url in urls {
        send_job(ctx, JobSpec::Download { url, dest: dest.clone() });
    }
    if files.is_empty() {
        return Ok(());
    }
    let mut mode = args.str("action").map(str::to_string);
    if mode.is_none() {
        let g = &ctx.state.config.general;
        let same = files.iter().all(|f| same_fs(ctx.state, f, &dest));
        let pref = if same { g.drag_same_fs } else { g.drag_other_fs };
        mode = Some(
            match pref {
                DragDefault::Move => "move",
                DragDefault::Copy => "copy",
                DragDefault::Ask => "ask",
            }
            .to_string(),
        );
    }
    // Una respuesta concreta cierra la pregunta que la originó.
    if mode.as_deref() != Some("ask")
        && let Some(w) = ctx.win_mut()
    {
        w.modals.retain(|m| !matches!(m, Modal::DropAsk { .. }));
    }
    match mode.as_deref() {
        Some("copy") => {
            send_job(ctx, JobSpec::Copy { sources: files, dest });
        }
        Some("move") => {
            // Soltar en la carpeta de la que salen no hace nada.
            files.retain(|p| p.parent() != Some(dest.as_path()));
            if !files.is_empty() {
                send_job(ctx, JobSpec::Move { sources: files, dest });
            }
        }
        Some("link") => {
            send_job(ctx, JobSpec::Link { sources: files, dest });
        }
        Some("ask") => {
            let wid = ctx.window;
            if let Some(w) = ctx.state.window_mut(wid) {
                push_modal(w, Modal::DropAsk { pane: pane_id, dest, paths: files });
            }
        }
        _ => return Err(bad("ops.drop", "action", "must be copy, move, link or ask")),
    }
    Ok(())
}

// ---------------------------------------------------------------- trabajos

fn job_arg(args: &ActionArgs, id: &'static str) -> Result<JobId, nido_core::ActionError> {
    args.int("job").and_then(|j| u64::try_from(j).ok()).map(JobId).ok_or_else(|| bad(id, "job", "missing job id"))
}

/// `answer`: `replace`, `skip`, `rename` (con `name`), `keep_both`, `merge` o `cancel`. `all`:
/// aplicar a los demás conflictos del trabajo.
fn answer_conflict(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let job = job_arg(args, "ops.answer_conflict")?;
    let answer = match args.str("answer") {
        Some("replace") => ConflictAnswer::Replace,
        Some("skip") => ConflictAnswer::Skip,
        Some("keep_both") => ConflictAnswer::KeepBoth,
        Some("merge") => ConflictAnswer::Merge,
        Some("cancel") => ConflictAnswer::Cancel,
        Some("rename") => {
            let n = name_arg(args, "name", "ops.answer_conflict")?
                .ok_or_else(|| bad("ops.answer_conflict", "name", "missing new name"))?;
            ConflictAnswer::RenameTo(n)
        }
        _ => return Err(bad("ops.answer_conflict", "answer", "unknown answer")),
    };
    for w in &mut ctx.state.windows {
        w.modals.retain(|m| !matches!(m, Modal::Conflict { job: j, .. } if *j == job));
    }
    if let Some(v) = ctx.state.jobs.iter_mut().find(|v| v.id == job) {
        v.waiting = false;
    }
    ctx.send(Command::JobAnswer { job, answer, apply_to_all: args.bool("all").unwrap_or(false) });
    Ok(())
}

fn cancel_job(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let job = job_arg(args, "ops.cancel_job")?;
    ctx.send(Command::CancelJob(job));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::event::Event;
    use nido_core::ids::WindowId;
    use nido_core::state::{JobKind, JobView, UndoEntry};

    fn job_spec(c: &Command) -> &JobSpec {
        match c {
            Command::Job { spec, .. } => spec,
            c => panic!("no es un Job: {c:?}"),
        }
    }

    fn modals(f: &Fx) -> Vec<Modal> {
        f.s.window(f.win).unwrap().modals.clone()
    }

    fn fx() -> Fx {
        Fx::new("/p", &["a.txt", "b.txt", "d/"])
    }

    #[test]
    fn folder_color_pinta_solo_carpetas_y_se_quita() {
        let mut f = Fx::new("/home/usuario", &["Fotos/", "Música/", "nota.txt"]);
        f.select(&["Fotos", "Música", "nota.txt"]);
        f.take();
        let color = |c: &str| ActionArgs::new().with("color", c);
        assert!(f.enabled("ops.folder_color", &color("#E5484D")));
        f.ok("ops.folder_color", color("#E5484D"));
        let c = |f: &Fx, p: &str| f.s.folder_color_of(Path::new(p)).map(str::to_string);
        assert_eq!(c(&f, "/home/usuario/Fotos").as_deref(), Some("#e5484d"));
        assert_eq!(c(&f, "/home/usuario/Música").as_deref(), Some("#e5484d"));
        assert_eq!(f.s.folder_colors.len(), 2, "el archivo no lleva color");
        let saves = |f: &Fx| {
            f.take()
                .iter()
                .filter(|c| matches!(c, Command::Plugin { name, .. } if name == "save_folder_colors"))
                .count()
        };
        assert_eq!(saves(&f), 1);
        // El mismo color otra vez: nada que guardar. Un color mal escrito es un error.
        f.ok("ops.folder_color", color("#e5484d"));
        assert_eq!(saves(&f), 0);
        assert!(f.run("ops.folder_color", color("rojo")).is_err());
        // Persiste con el estado; «Sin color» lo quita.
        let back: nido_core::State = toml::from_str(&toml::to_string(&f.s).unwrap()).unwrap();
        assert_eq!(back.folder_colors, f.s.folder_colors);
        f.ok("ops.folder_color", color("").with("path", "/home/usuario/Fotos"));
        assert_eq!(c(&f, "/home/usuario/Fotos"), None);
        assert_eq!(c(&f, "/home/usuario/Música").as_deref(), Some("#e5484d"));
        assert_eq!(saves(&f), 1);
        // Solo con un archivo elegido no aparece.
        f.select(&["nota.txt"]);
        assert!(!f.enabled("ops.folder_color", &color("#e5484d")));
    }

    #[test]
    fn copy_y_cut_llenan_el_portapapeles() {
        let mut f = fx();
        f.select(&["a.txt", "b.txt"]);
        let serial = f.s.clipboard.serial;
        f.ok("ops.copy", none());
        let c = &f.s.clipboard;
        assert_eq!(c.paths, vec![PathBuf::from("/p/a.txt"), PathBuf::from("/p/b.txt")]);
        assert_eq!(c.mode, ClipMode::Copy);
        assert_eq!(c.serial, serial + 1);
        assert!(!c.external);
        f.select(&["d"]);
        f.ok("ops.cut", none());
        assert_eq!(f.s.clipboard.paths, vec![PathBuf::from("/p/d")]);
        assert_eq!(f.s.clipboard.mode, ClipMode::Cut);
        assert!(f.take().is_empty());
    }

    #[test]
    fn copy_sin_nada_esta_desactivado() {
        let f = fx();
        assert!(!f.enabled("ops.copy", &none()));
        assert!(!f.enabled("ops.cut", &none()));
    }

    #[test]
    fn copy_usa_el_cursor_si_no_hay_seleccion() {
        let mut f = fx();
        let id = f.id("a.txt");
        f.pane_mut().cursor = Some(id);
        f.ok("ops.copy", none());
        assert_eq!(f.s.clipboard.paths, vec![PathBuf::from("/p/a.txt")]);
    }

    #[test]
    fn cut_en_la_papelera_esta_desactivado() {
        let mut f = fx();
        f.pane_mut().location = Location::Trash;
        f.select(&["a.txt"]);
        assert!(f.enabled("ops.copy", &none()));
        assert!(!f.enabled("ops.cut", &none()));
    }

    #[test]
    fn paste_copy_manda_job_y_conserva_el_portapapeles() {
        let mut f = fx();
        assert!(!f.enabled("ops.paste", &none()), "portapapeles vacío");
        f.s.clipboard.set_files(vec!["/x/y".into()], ClipMode::Copy);
        assert!(f.enabled("ops.paste", &none()));
        f.ok("ops.paste", none());
        let cmds = f.take();
        assert_eq!(cmds.len(), 1);
        assert_eq!(job_spec(&cmds[0]), &JobSpec::Copy { sources: vec!["/x/y".into()], dest: "/p".into() });
        assert!(matches!(&cmds[0], Command::Job { origin: Some(w), .. } if *w == f.win));
        assert_eq!(f.s.clipboard.paths.len(), 1);
    }

    #[test]
    fn pegar_una_imagen_copiada_en_otra_app_la_guarda() {
        let mut f = fx();
        let bytes: std::sync::Arc<[u8]> = vec![1u8, 2, 3].into();
        f.s.apply(&nido_core::event::Event::ClipboardImage { bytes: bytes.clone(), ext: "png".into() });
        assert!(f.enabled("ops.paste", &none()));
        assert!(!f.enabled("ops.paste_link", &none()));
        f.ok("ops.paste", none());
        let cmds = f.take();
        assert_eq!(
            job_spec(&cmds[0]),
            &JobSpec::WriteData { bytes, name: "Pasted image.png".into(), dest: "/p".into() }
        );
        // Copiar otra cosa sin archivos la quita.
        f.s.apply(&nido_core::event::Event::ClipboardExternal { paths: vec![], cut: false });
        assert!(!f.enabled("ops.paste", &none()));
    }

    #[test]
    fn paste_cut_mueve_y_conserva_lo_cortado_hasta_que_termina() {
        let mut f = fx();
        f.s.clipboard.set_files(vec!["/x/y".into()], ClipMode::Cut);
        f.ok("ops.paste", none());
        let cmds = f.take();
        assert_eq!(job_spec(&cmds[0]), &JobSpec::Move { sources: vec!["/x/y".into()], dest: "/p".into() });
        let Command::Job { id, .. } = &cmds[0] else { panic!("{:?}", cmds[0]) };
        // Al lanzar el Move todavía no se vacía: si falla hay que poder reintentar.
        assert_eq!(f.s.clipboard.paths.len(), 1);
        assert_eq!(f.s.clipboard.moving, Some(*id));
        assert!(!f.enabled("ops.paste", &none()), "no se pega dos veces mientras el Move sigue");
        // Un estado guardado y leído de nuevo no arrastra el Move (su `JobDone` no llegaría).
        let back: nido_core::State = toml::from_str(&toml::to_string(&f.s).expect("serializa")).expect("lee");
        assert_eq!((back.clipboard.moving, back.clipboard.paths.len()), (None, 1));
    }

    #[test]
    fn un_move_que_falla_deja_lo_cortado_y_uno_que_termina_bien_lo_vacia() {
        use nido_core::error::FsError;
        use nido_core::event::{Event, JobResult};
        use nido_core::state::JobKind;
        let done = |job, result| Event::JobDone { job, kind: JobKind::Move, result };
        let lanzar = |f: &mut Fx| {
            f.s.clipboard.set_files(vec!["/x/y".into()], ClipMode::Cut);
            f.ok("ops.paste", none());
            match &f.take()[0] {
                Command::Job { id, .. } => *id,
                otro => panic!("{otro:?}"),
            }
        };
        // Falla: sigue ahí y se puede volver a pegar.
        let mut f = fx();
        let job = lanzar(&mut f);
        let serial = f.s.clipboard.serial;
        f.s.apply(&done(job, JobResult::Failed(FsError::NoSpace)));
        assert_eq!(f.s.clipboard.paths, vec![PathBuf::from("/x/y")]);
        assert_eq!((f.s.clipboard.moving, f.s.clipboard.serial), (None, serial), "no se republica");
        assert!(f.enabled("ops.paste", &none()));
        f.ok("ops.paste", none());
        assert!(matches!(&f.take()[..], [Command::Job { .. }]), "el reintento lanza otro Move");
        // Cancelado y parcial tampoco lo vacían.
        let mut g = fx();
        let job = lanzar(&mut g);
        g.s.apply(&done(job, JobResult::Cancelled));
        assert_eq!(g.s.clipboard.paths.len(), 1);
        let job = {
            g.ok("ops.paste", none());
            match &g.take()[0] {
                Command::Job { id, .. } => *id,
                otro => panic!("{otro:?}"),
            }
        };
        g.s.apply(&done(job, JobResult::Partial { created: vec![], failed: vec![] }));
        assert_eq!(g.s.clipboard.paths.len(), 1);
        // Termina bien: se vacía (y el serial sube para que el binario publique el vaciado).
        let mut h = fx();
        let job = lanzar(&mut h);
        let serial = h.s.clipboard.serial;
        h.s.apply(&done(job, JobResult::Done { created: vec![] }));
        assert!(h.s.clipboard.paths.is_empty());
        assert!(h.s.clipboard.serial > serial);
        assert!(!h.enabled("ops.paste", &none()));
        // Parcial de verdad: de tres cortados, uno se movió, uno falló entero y uno falló por
        // un archivo dentro. Quedan solo los dos que fallaron (se republica).
        let mut k = fx();
        k.s.clipboard.set_files(vec!["/x/a".into(), "/x/b".into(), "/x/c".into()], ClipMode::Cut);
        k.ok("ops.paste", none());
        let job = match &k.take()[0] {
            Command::Job { id, .. } => *id,
            otro => panic!("{otro:?}"),
        };
        let serial = k.s.clipboard.serial;
        let failed = vec![("/x/b".into(), FsError::NoSpace), ("/x/c/dentro.txt".into(), FsError::NoSpace)];
        k.s.apply(&done(job, JobResult::Partial { created: vec!["/d/a".into()], failed }));
        assert_eq!(k.s.clipboard.paths, vec![PathBuf::from("/x/b"), PathBuf::from("/x/c")]);
        assert_eq!(k.s.clipboard.mode, ClipMode::Cut);
        assert!(k.s.clipboard.serial > serial, "se publica lo que queda");
        assert!(k.enabled("ops.paste", &none()));
        // El fin de otro trabajo no toca lo cortado.
        let mut i = fx();
        lanzar(&mut i);
        i.s.apply(&done(nido_core::ids::JobId::fresh(), JobResult::Done { created: vec![] }));
        assert_eq!(i.s.clipboard.paths.len(), 1);
    }

    #[test]
    fn copiar_otra_cosa_mientras_se_mueve_olvida_el_move() {
        let mut f = fx();
        f.s.clipboard.set_files(vec!["/x/y".into()], ClipMode::Cut);
        f.ok("ops.paste", none());
        f.take();
        f.s.clipboard.set_files(vec!["/z".into()], ClipMode::Copy);
        assert_eq!(f.s.clipboard.moving, None);
        assert!(f.enabled("ops.paste", &none()));
    }

    #[test]
    fn paste_dentro_de_una_carpeta_y_con_path() {
        let mut f = fx();
        f.s.clipboard.set_files(vec!["/x/y".into()], ClipMode::Copy);
        let d = f.id("d");
        f.ok("ops.paste", ActionArgs::new().with("entry", eid(d)));
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Copy { dest, .. } if dest == &PathBuf::from("/p/d")));
        // Un archivo bajo el puntero no cambia el destino.
        let a = f.id("a.txt");
        f.ok("ops.paste", ActionArgs::new().with("entry", eid(a)));
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Copy { dest, .. } if dest == &PathBuf::from("/p")));
        f.ok("ops.paste", ActionArgs::new().with("path", "/otro"));
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Copy { dest, .. } if dest == &PathBuf::from("/otro")));
    }

    #[test]
    fn paste_no_se_puede_en_la_papelera_ni_en_busquedas() {
        let mut f = fx();
        f.s.clipboard.set_files(vec!["/x/y".into()], ClipMode::Copy);
        f.pane_mut().location = Location::Trash;
        assert!(!f.enabled("ops.paste", &none()));
        assert!(!f.enabled("ops.paste_link", &none()));
        assert!(matches!(f.run("ops.paste", none()), Err(ActionError::Disabled(_))));
        f.pane_mut().location = Location::Search { root: "/p".into(), query: "x".into() };
        assert!(!f.enabled("ops.paste", &none()));
        assert!(f.take().is_empty());
    }

    #[test]
    fn paste_link_manda_link() {
        let mut f = fx();
        f.s.clipboard.set_files(vec!["/x/y".into()], ClipMode::Cut);
        f.ok("ops.paste_link", none());
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Link { sources: vec!["/x/y".into()], dest: "/p".into() });
        assert_eq!(f.s.clipboard.paths.len(), 1, "enlazar no gasta el portapapeles");
    }

    #[test]
    fn copy_path_pone_texto() {
        let mut f = fx();
        f.select(&["a.txt", "b.txt"]);
        f.ok("ops.copy_path", none());
        assert_eq!(f.s.clipboard.text.as_deref(), Some("/p/a.txt\n/p/b.txt"));
        assert!(f.s.clipboard.paths.is_empty());
        // Sin selección: la carpeta actual.
        f.pane_mut().selection.ids.clear();
        f.pane_mut().cursor = None;
        f.ok("ops.copy_path", none());
        assert_eq!(f.s.clipboard.text.as_deref(), Some("/p"));
    }

    #[test]
    fn trash_manda_job_sin_confirmar() {
        let mut f = fx();
        f.select(&["a.txt"]);
        f.ok("ops.trash", none());
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Trash { paths: vec!["/p/a.txt".into()] });
        assert!(modals(&f).is_empty());
    }

    #[test]
    fn trash_con_confirmacion_pregunta_y_luego_hace() {
        let mut f = fx();
        f.s.config.general.confirm_trash = true;
        f.select(&["a.txt"]);
        f.ok("ops.trash", none());
        assert!(f.take().is_empty());
        assert_eq!(modals(&f), vec![Modal::ConfirmTrash { paths: vec!["/p/a.txt".into()] }]);
        // El diálogo confirma repitiendo las rutas.
        let args = ActionArgs::new().with("confirmed", true).set_paths("paths", &["/p/a.txt".into()]);
        f.ok("ops.trash", args);
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Trash { paths: vec!["/p/a.txt".into()] });
        assert!(modals(&f).is_empty());
    }

    #[test]
    fn delete_pide_confirmacion_por_defecto() {
        let mut f = fx();
        f.select(&["a.txt", "b.txt"]);
        f.ok("ops.delete", none());
        assert!(f.take().is_empty());
        assert!(matches!(&modals(&f)[..], [Modal::ConfirmDelete { paths }] if paths.len() == 2));
        f.ok("ops.delete", ActionArgs::new().with("confirmed", true));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Delete { paths: vec!["/p/a.txt".into(), "/p/b.txt".into()] });
        assert!(modals(&f).is_empty());
        f.s.config.general.confirm_delete = false;
        f.ok("ops.delete", none());
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Delete { .. }));
    }

    #[test]
    fn en_la_papelera_borrar_es_delete_from_trash() {
        let mut f = Fx::new("/t/files", &["a", "b"]);
        f.pane_mut().location = Location::Trash;
        f.s.config.general.confirm_delete = false;
        f.select(&["a"]);
        f.ok("ops.delete", none());
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::DeleteFromTrash { items: vec!["/t/files/a".into()] });
        // `ops.trash` (la tecla Supr) allí también borra para siempre.
        f.ok("ops.trash", none());
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::DeleteFromTrash { .. }));
    }

    #[test]
    fn restore_solo_en_la_papelera() {
        let mut f = Fx::new("/t/files", &["a"]);
        f.select(&["a"]);
        assert!(!f.enabled("ops.restore", &none()));
        assert!(matches!(f.run("ops.restore", none()), Err(ActionError::Disabled(_))));
        f.pane_mut().location = Location::Trash;
        assert!(f.enabled("ops.restore", &none()));
        f.ok("ops.restore", none());
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Restore { items: vec!["/t/files/a".into()] });
    }

    #[test]
    fn empty_trash_confirma_y_despues_vacia() {
        let mut f = fx();
        assert!(f.enabled("ops.empty_trash", &none()), "desde otra carpeta (menú de la barra lateral)");
        f.ok("ops.empty_trash", none());
        assert_eq!(modals(&f), vec![Modal::ConfirmEmptyTrash]);
        assert!(f.take().is_empty());
        f.ok("ops.empty_trash", ActionArgs::new().with("confirmed", true));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::EmptyTrash);
        assert!(modals(&f).is_empty());
        // Papelera ya vacía: nada que hacer.
        f.pane_mut().location = Location::Trash;
        f.pane_mut().listing = nido_core::state::Listing::loading(0);
        assert!(!f.enabled("ops.empty_trash", &none()));
    }

    #[test]
    fn rename_abre_el_dialogo_y_con_name_renombra() {
        let mut f = fx();
        f.select(&["a.txt"]);
        let a = f.id("a.txt");
        f.ok("ops.rename", none());
        assert_eq!(modals(&f), vec![Modal::Rename { pane: f.pane().id, entry: a }]);
        assert!(f.take().is_empty());
        f.ok("ops.rename", ActionArgs::new().with("name", "z.txt"));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Rename { from: "/p/a.txt".into(), to: "/p/z.txt".into() });
        assert!(modals(&f).is_empty());
    }

    #[test]
    fn rename_con_el_mismo_nombre_no_hace_nada_y_valida() {
        let mut f = fx();
        f.select(&["a.txt"]);
        f.ok("ops.rename", ActionArgs::new().with("name", "a.txt"));
        assert!(f.take().is_empty());
        for malo in ["", "a/b", "..", "."] {
            let r = f.run("ops.rename", ActionArgs::new().with("name", malo));
            assert!(matches!(r, Err(ActionError::BadArgs { .. })), "{malo:?}");
        }
        assert!(f.take().is_empty());
    }

    #[test]
    fn rename_con_varias_abre_rename_many() {
        let mut f = fx();
        f.select(&["a.txt", "b.txt"]);
        f.ok("ops.rename", none());
        assert!(matches!(&modals(&f)[..], [Modal::RenameMany { entries, .. }] if entries.len() == 2));
    }

    #[test]
    fn rename_many_con_names() {
        let mut f = fx();
        f.select(&["a.txt", "b.txt"]);
        f.ok("ops.rename_many", none());
        assert!(matches!(&modals(&f)[..], [Modal::RenameMany { .. }]));
        let names: toml::Value = vec!["x1.txt", "b.txt"].into();
        f.ok("ops.rename_many", ActionArgs::new().with("names", names));
        // b.txt no cambia: no entra en el trabajo.
        assert_eq!(
            job_spec(&f.take()[0]),
            &JobSpec::RenameMany { pairs: vec![("/p/a.txt".into(), "/p/x1.txt".into())] }
        );
        assert!(modals(&f).is_empty());
        let mal: toml::Value = vec!["solo-uno"].into();
        assert!(matches!(
            f.run("ops.rename_many", ActionArgs::new().with("names", mal)),
            Err(ActionError::BadArgs { .. })
        ));
    }

    #[test]
    fn rename_en_la_papelera_esta_desactivado() {
        let mut f = fx();
        f.pane_mut().location = Location::Trash;
        f.select(&["a.txt"]);
        assert!(!f.enabled("ops.rename", &none()));
    }

    #[test]
    fn mkdir_y_touch_abren_dialogo_o_crean() {
        let mut f = fx();
        f.ok("ops.mkdir", none());
        assert_eq!(modals(&f), vec![Modal::NewFolder { pane: f.pane().id }]);
        f.ok("ops.mkdir", ActionArgs::new().with("name", "nueva"));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Mkdir { path: "/p/nueva".into() });
        assert!(modals(&f).is_empty());

        f.ok("ops.touch", none());
        assert_eq!(modals(&f), vec![Modal::NewFile { pane: f.pane().id }]);
        f.ok("ops.touch", ActionArgs::new().with("name", "n.txt"));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Touch { path: "/p/n.txt".into(), template: None });
        assert!(modals(&f).is_empty());
    }

    #[test]
    fn touch_con_plantilla_usa_su_nombre() {
        let mut f = fx();
        f.ok("ops.touch", ActionArgs::new().with("template", "/plantillas/Documento.odt"));
        assert_eq!(
            job_spec(&f.take()[0]),
            &JobSpec::Touch { path: "/p/Documento.odt".into(), template: Some("/plantillas/Documento.odt".into()) }
        );
        f.ok("ops.touch", ActionArgs::new().with("template", "/plantillas/Documento.odt").with("name", "Informe.odt"));
        assert!(
            matches!(job_spec(&f.take()[0]), JobSpec::Touch { path, .. } if path == &PathBuf::from("/p/Informe.odt"))
        );
    }

    #[test]
    fn mkdir_no_se_puede_en_la_papelera_ni_con_nombre_malo() {
        let mut f = fx();
        assert!(matches!(f.run("ops.mkdir", ActionArgs::new().with("name", "a/b")), Err(ActionError::BadArgs { .. })));
        f.pane_mut().location = Location::Trash;
        assert!(!f.enabled("ops.mkdir", &none()) && !f.enabled("ops.touch", &none()));
        assert!(f.take().is_empty());
    }

    #[test]
    fn duplicate_copia_en_la_misma_carpeta() {
        let mut f = fx();
        f.select(&["a.txt", "d"]);
        f.ok("ops.duplicate", none());
        let cmds = f.take();
        assert_eq!(cmds.len(), 1);
        assert_eq!(
            job_spec(&cmds[0]),
            &JobSpec::Copy { sources: vec!["/p/a.txt".into(), "/p/d".into()], dest: "/p".into() }
        );
    }

    #[test]
    fn undo_manda_el_ultimo_y_lo_quita() {
        let mut f = fx();
        assert!(!f.enabled("ops.undo", &none()));
        f.s.undo =
            vec![UndoEntry { job: JobId(11), label: "uno".into() }, UndoEntry { job: JobId(12), label: "dos".into() }];
        assert!(f.enabled("ops.undo", &none()));
        f.ok("ops.undo", none());
        assert_eq!(f.take(), vec![Command::Undo(JobId(12))]);
        assert_eq!(f.s.undo.len(), 1);
        // Uno concreto.
        f.s.undo.push(UndoEntry { job: JobId(13), label: "tres".into() });
        f.ok("ops.undo", ActionArgs::new().with("job", 11));
        assert_eq!(f.take(), vec![Command::Undo(JobId(11))]);
        assert_eq!(f.s.undo, vec![UndoEntry { job: JobId(13), label: "tres".into() }]);
        // Uno que no está.
        assert!(!f.enabled("ops.undo", &ActionArgs::new().with("job", 99)));
    }

    #[test]
    fn extract_un_trabajo_por_archivo() {
        let mut f = fx();
        f.select(&["a.txt", "b.txt"]);
        f.ok("ops.extract", none());
        let cmds = f.take();
        assert_eq!(cmds.len(), 2);
        assert_eq!(job_spec(&cmds[0]), &JobSpec::Extract { archive: "/p/a.txt".into(), dest: "/p".into() });
        f.select(&["a.txt"]);
        f.ok("ops.extract", ActionArgs::new().with("dest", "/otro"));
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Extract { dest, .. } if dest == &PathBuf::from("/otro")));
        // Las carpetas no se extraen.
        f.select(&["d"]);
        assert!(!f.enabled("ops.extract", &none()));
    }

    #[test]
    fn compress_arma_el_nombre() {
        let mut f = fx();
        f.select(&["a.txt"]);
        // Sin `dest` ni `format`: pregunta nombre y formato (RFC 0006).
        f.ok("ops.compress", none());
        assert!(f.take().is_empty());
        assert_eq!(modals(&f), vec![Modal::Compress { pane: f.pane().id, paths: vec!["/p/a.txt".into()] }]);
        // La UI vuelve con `dest` y el diálogo se cierra.
        f.ok("ops.compress", ActionArgs::new().with("dest", "/p/mio.tar.gz"));
        assert_eq!(
            job_spec(&f.take()[0]),
            &JobSpec::Compress { sources: vec!["/p/a.txt".into()], dest: "/p/mio.tar.gz".into() }
        );
        assert!(modals(&f).is_empty());
        // Con `format` y sin `dest` arma el nombre sin preguntar.
        f.ok("ops.compress", ActionArgs::new().with("format", "zip"));
        assert_eq!(
            job_spec(&f.take()[0]),
            &JobSpec::Compress { sources: vec!["/p/a.txt".into()], dest: "/p/a.txt.zip".into() }
        );
        f.select(&["a.txt", "b.txt"]);
        f.ok("ops.compress", ActionArgs::new().with("format", "tar.zst"));
        assert!(
            matches!(job_spec(&f.take()[0]), JobSpec::Compress { dest, .. } if dest == &PathBuf::from("/p/p.tar.zst"))
        );
        f.ok("ops.compress", ActionArgs::new().with("dest", "/x/todo.7z"));
        assert!(
            matches!(job_spec(&f.take()[0]), JobSpec::Compress { dest, .. } if dest == &PathBuf::from("/x/todo.7z"))
        );
        assert!(matches!(
            f.run("ops.compress", ActionArgs::new().with("format", "rar")),
            Err(ActionError::BadArgs { .. })
        ));
    }

    #[test]
    fn drop_copia_mueve_enlaza_y_descarga() {
        let mut f = fx();
        let paths = ["/x/a", "/x/b"].map(PathBuf::from);
        let base = || ActionArgs::new().set_paths("paths", &paths);
        f.ok("ops.drop", base().with("action", "copy"));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Copy { sources: paths.to_vec(), dest: "/p".into() });
        f.ok("ops.drop", base().with("action", "move"));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Move { sources: paths.to_vec(), dest: "/p".into() });
        f.ok("ops.drop", base().with("action", "link"));
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Link { .. }));
        // Mover a la carpeta donde ya están no hace nada.
        f.ok("ops.drop", ActionArgs::new().set_paths("paths", &["/p/a.txt".into()]).with("action", "move"));
        assert!(f.take().is_empty());
        // Sobre una carpeta del listado.
        let d = f.id("d");
        f.ok("ops.drop", base().with("action", "copy").with("entry", eid(d)));
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Copy { dest, .. } if dest == &PathBuf::from("/p/d")));
        // URIs: file:// se vuelve ruta (sin duplicar) y http se descarga.
        let uris: toml::Value = vec!["file:///x/a", "file:///y/c%20d", "https://ej.com/f.png"].into();
        f.ok("ops.drop", base().with("uris", uris).with("action", "copy"));
        let cmds = f.take();
        assert_eq!(cmds.len(), 2);
        assert_eq!(job_spec(&cmds[0]), &JobSpec::Download { url: "https://ej.com/f.png".into(), dest: "/p".into() });
        assert_eq!(
            job_spec(&cmds[1]),
            &JobSpec::Copy { sources: vec!["/x/a".into(), "/x/b".into(), "/y/c d".into()], dest: "/p".into() }
        );
    }

    #[test]
    fn drop_sin_action_decide_la_config() {
        use nido_core::ids::DeviceId;
        use nido_core::state::{Device, DeviceKind};
        // Sin E/S: el disco sale de los puntos de montaje de `State::devices`.
        let mut f = fx();
        f.s.devices.push(Device {
            id: DeviceId(1),
            label: "usb".into(),
            kind: DeviceKind::Usb,
            mount: Some("/run/media/usb".into()),
            encrypted: false,
            locked: false,
            can_unmount: true,
            can_eject: true,
            size: None,
            free: None,
            icon: None,
            url: None,
        });
        let mismo = ActionArgs::new().set_paths("paths", &["/x/f".into()]);
        let otro = ActionArgs::new().set_paths("paths", &["/run/media/usb/f".into()]);
        // Mismo disco → `drag_same_fs` (mover); otro disco → `drag_other_fs` (copiar).
        f.ok("ops.drop", mismo.clone());
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Move { .. }));
        f.ok("ops.drop", otro.clone());
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Copy { .. }));
        // Mezclados: basta uno de otro disco para tratarlo como otro disco.
        let mezcla = ActionArgs::new().set_paths("paths", &["/x/f".into(), "/run/media/usb/g".into()]);
        f.ok("ops.drop", mezcla);
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Copy { .. }));
        f.s.config.general.drag_same_fs = DragDefault::Copy;
        f.ok("ops.drop", mismo.clone());
        assert!(matches!(job_spec(&f.take()[0]), JobSpec::Copy { .. }));
        f.s.config.general.drag_same_fs = DragDefault::Ask;
        f.ok("ops.drop", mismo);
        assert!(f.take().is_empty(), "preguntar no manda nada todavía");
        assert_eq!(
            modals(&f),
            vec![Modal::DropAsk { pane: f.pane().id, dest: "/p".into(), paths: vec!["/x/f".into()] }]
        );
    }

    #[test]
    fn drop_sobre_si_mismo_se_descarta() {
        let mut f = fx();
        let a = ActionArgs::new().set_paths("paths", &["/p/d".into()]).with("action", "copy");
        f.ok("ops.drop", a.clone().set_path("dest", Path::new("/p/d")));
        assert!(f.take().is_empty());
        f.ok("ops.drop", a.set_path("dest", Path::new("/p/d/hijo")));
        assert!(f.take().is_empty());
        f.ok(
            "ops.drop",
            ActionArgs::new()
                .set_paths("paths", &["/p/dd".into()])
                .with("action", "copy")
                .set_path("dest", Path::new("/p/d")),
        );
        assert_eq!(f.take().len(), 1, "/p/dd no es ancestro de /p/d");
    }

    #[test]
    fn drop_ask_se_responde_con_la_accion_y_se_cierra() {
        let mut f = fx();
        let paths = ["/x/a", "/x/b"].map(PathBuf::from);
        let base = || ActionArgs::new().set_paths("paths", &paths);
        f.ok("ops.drop", base().with("action", "ask"));
        assert!(f.take().is_empty());
        assert!(
            matches!(&modals(&f)[..], [Modal::DropAsk { paths, dest, .. }] if paths.len() == 2 && dest == Path::new("/p"))
        );
        // Cancelar es `win.escape` (cierra sin hacer nada); elegir cierra y trabaja.
        f.ok("ops.drop", base().with("action", "move").with("dest", "/p"));
        assert_eq!(job_spec(&f.take()[0]), &JobSpec::Move { sources: paths.to_vec(), dest: "/p".into() });
        assert!(modals(&f).is_empty());
        // Preguntar dos veces lo mismo no apila dos diálogos.
        f.ok("ops.drop", base().with("action", "ask"));
        f.ok("ops.drop", base().with("action", "ask"));
        assert_eq!(modals(&f).len(), 1);
    }

    #[test]
    fn drop_en_la_papelera_no_se_puede() {
        let mut f = fx();
        f.pane_mut().location = Location::Trash;
        assert!(!f.enabled("ops.drop", &none()));
    }

    fn view(id: u64) -> JobView {
        JobView {
            id: JobId(id),
            kind: JobKind::Copy,
            origin: Some(WindowId(1)),
            done_bytes: 0,
            total_bytes: None,
            done_items: 0,
            total_items: None,
            current: None,
            speed: None,
            waiting: true,
        }
    }

    #[test]
    fn answer_conflict_responde_y_cierra_el_dialogo() {
        let mut f = fx();
        f.s.jobs.push(view(5));
        let w = f.s.window_mut(f.win).unwrap();
        w.modals.push(Modal::ConfirmDelete { paths: vec![] });
        w.modals.push(Modal::Conflict { job: JobId(5), src: "/a".into(), dst: "/b".into(), both_dirs: false });
        let args = ActionArgs::new().with("job", 5).with("answer", "keep_both").with("all", true);
        f.ok("ops.answer_conflict", args);
        assert_eq!(
            f.take(),
            vec![Command::JobAnswer { job: JobId(5), answer: ConflictAnswer::KeepBoth, apply_to_all: true }]
        );
        assert_eq!(modals(&f), vec![Modal::ConfirmDelete { paths: vec![] }]);
        assert!(!f.s.jobs[0].waiting);
        let rn = ActionArgs::new().with("job", 5).with("answer", "rename").with("name", "otro");
        f.ok("ops.answer_conflict", rn);
        assert!(matches!(
            &f.take()[..],
            [Command::JobAnswer { answer: ConflictAnswer::RenameTo(n), apply_to_all: false, .. }] if n == "otro"
        ));
        for a in ["replace", "skip", "merge", "cancel"] {
            f.ok("ops.answer_conflict", ActionArgs::new().with("job", 5).with("answer", a));
        }
        assert_eq!(f.take().len(), 4);
        assert!(matches!(
            f.run("ops.answer_conflict", ActionArgs::new().with("job", 5).with("answer", "quizás")),
            Err(ActionError::BadArgs { .. })
        ));
        assert!(matches!(
            f.run("ops.answer_conflict", ActionArgs::new().with("job", 6).with("answer", "skip")),
            Err(ActionError::Disabled(_))
        ));
    }

    #[test]
    fn cancel_job_manda_cancel() {
        let mut f = fx();
        f.s.jobs.push(view(8));
        f.ok("ops.cancel_job", ActionArgs::new().with("job", 8));
        assert_eq!(f.take(), vec![Command::CancelJob(JobId(8))]);
        assert!(!f.enabled("ops.cancel_job", &none()));
        // El resultado vuelve como evento y quita el trabajo.
        let ev = Event::JobDone { job: JobId(8), kind: JobKind::Copy, result: nido_core::event::JobResult::Cancelled };
        f.s.apply(&ev);
        assert!(f.s.jobs.is_empty());
    }
}
