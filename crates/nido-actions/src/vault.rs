//! `vault.*`: bóvedas cifradas (carpetas con contraseña, con `gocryptfs`). Lo pesado lo hace
//! `nido-devices`; acá se abren los diálogos y se manda el comando.

use crate::act_if;
use crate::common::*;
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::{Command, Secret};
use nido_core::location::Location;
use nido_core::state::{Modal, State};
use std::path::{Path, PathBuf};

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("vault.new", "Bóveda cifrada nueva…", "folder-locked", new, new_ok));
    r.replace(act_if("vault.create", "Crear la bóveda", "", create, modal_new_ok).hidden_from_palette());
    r.replace(act_if("vault.unlock", "Abrir la bóveda", "", unlock, modal_pass_ok).hidden_from_palette());
    r.replace(act_if("vault.close", "Cerrar la bóveda", "changes-prevent", close, close_ok));
}

fn new_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| matches!(p.location, Location::Local(_)))
}

fn new(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (dir, pane) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("vault.new"))?;
        let Location::Local(d) = &p.location else { return Ok(()) };
        (d.clone(), p.id)
    };
    if let Some(w) = ctx.win_mut() {
        push_modal(w, Modal::VaultNew { dir, pane, cipher: None, error: None });
    }
    Ok(())
}

fn modal_new_ok(q: &Query) -> bool {
    matches!(q.win().and_then(|w| w.modals.last()), Some(Modal::VaultNew { cipher: None, .. }))
}

fn modal_pass_ok(q: &Query) -> bool {
    matches!(q.win().and_then(|w| w.modals.last()), Some(Modal::VaultPassword { .. }))
}

/// La contraseña: no vacía y de una sola línea (va por la entrada de `gocryptfs`).
fn passphrase(args: &ActionArgs, id: &'static str) -> Result<String, nido_core::ActionError> {
    let p = args.str("passphrase").unwrap_or_default();
    if p.is_empty() || p.contains('\n') || p.contains('\0') {
        return Err(bad(id, "passphrase", "la contraseña no puede estar vacía ni tener saltos de línea"));
    }
    Ok(p.to_string())
}

fn create(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let name = args.str("name").unwrap_or_default().trim().to_string();
    valid_name(&name).map_err(|e| bad("vault.create", "name", e))?;
    let pass = passphrase(args, "vault.create")?;
    let Some(w) = ctx.win_mut() else { return Ok(()) };
    let Some(Modal::VaultNew { dir, cipher, error, .. }) = w.modals.last_mut() else { return Ok(()) };
    let target = dir.join(&name);
    *cipher = Some(target.clone());
    *error = None;
    ctx.send(Command::VaultCreate { cipher: target, passphrase: Secret(pass) });
    Ok(())
}

fn unlock(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let pass = passphrase(args, "vault.unlock")?;
    let Some(w) = ctx.win_mut() else { return Ok(()) };
    let Some(Modal::VaultPassword { cipher, error, .. }) = w.modals.last_mut() else { return Ok(()) };
    *error = None;
    let cipher = cipher.clone();
    ctx.send(Command::VaultOpen { cipher, passphrase: Secret(pass) });
    Ok(())
}

/// La bóveda abierta donde está el panel, si está en una.
fn open_vault_of<'a>(st: &'a State, loc: &Location) -> Option<&'a Path> {
    let Location::Local(d) = loc else { return None };
    st.vaults.iter().find(|v| d.starts_with(&v.mount)).map(|v| v.mount.as_path())
}

fn close_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| open_vault_of(q.state, &p.location).is_some())
}

fn close(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let mount = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("vault.close"))?;
        open_vault_of(ctx.state, &p.location).map(Path::to_path_buf)
    };
    if let Some(mount) = mount {
        ctx.send(Command::VaultClose { mount });
    }
    Ok(())
}

/// Entrar a `dir` desde `nav.open`: si es una bóveda, a su versión abierta o pidiendo la
/// contraseña. `true` si se ocupó.
pub(crate) fn enter(ctx: &mut Ctx, args: &ActionArgs, dir: &Path) -> bool {
    if !nido_core::state::is_vault(dir) {
        return false;
    }
    let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let open: Option<PathBuf> =
        ctx.state.vaults.iter().find(|v| v.cipher == dir || v.cipher == canon).map(|v| v.mount.clone());
    let cmd = ctx.cmd;
    let Some(p) = ctx.target_pane_mut(args) else { return false };
    if let Some(m) = open {
        navigate(p, Location::Local(m), cmd);
        return true;
    }
    let pane = p.id;
    if let Some(w) = ctx.win_mut() {
        push_modal(w, Modal::VaultPassword { cipher: dir.to_path_buf(), pane, error: None });
    }
    true
}
