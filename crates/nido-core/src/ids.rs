//! Identificadores. Todos son baratos de copiar y se comparan por valor.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

macro_rules! id_u64 {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub struct $name(pub u64);

        impl $name {
            /// Un id nuevo, único dentro del proceso.
            pub fn fresh() -> Self {
                $name(NEXT.fetch_add(1, Ordering::Relaxed))
            }
        }
    )*};
}

/// Los ids menores que esto quedan reservados para fixtures y tests (`EntryId(1)`, `PaneId(7)`):
/// `fresh()` nunca los produce, así que no chocan.
pub const FIXTURE_ID_LIMIT: u64 = 1 << 20;

/// Contador global compartido por todos los tipos de id.
static NEXT: AtomicU64 = AtomicU64::new(FIXTURE_ID_LIMIT);

id_u64! {
    /// Una entrada dentro de un listado. Es estable mientras el listado viva; un `Diff` del
    /// watcher conserva el id de las entradas que no cambiaron.
    EntryId,
    WindowId,
    TabId,
    PaneId,
    JobId,
    /// Un dispositivo (disco, partición, teléfono, recurso de red montado).
    DeviceId,
    /// Correlaciona una petición con su respuesta (por ejemplo `QueryApps` → `Apps`).
    ReplyId,
}

/// Una aplicación instalada: el id de su archivo `.desktop` sin la extensión
/// (`org.kde.dolphin`, `firefox`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AppId(pub String);

/// Un plugin: el nombre de su carpeta en `~/.config/nido/plugins/`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PluginId(pub String);

/// Una columna de la vista de lista. Las integradas son `name`, `size`, `mtime`, `kind`,
/// `perms`; las de plugins son `plugin:<plugin>.<columna>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ColumnId(pub String);

/// Una superficie dibujable: la ventana o uno de sus popups (menús, autocompletado). Lo usan
/// `nido-ui` y `nido-wl` para hablar de la misma superficie sin depender uno del otro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SurfaceId {
    Window(WindowId),
    /// `key` lo elige la UI al pedir el popup (`PlatformRequest::OpenPopup`).
    Popup {
        window: WindowId,
        key: u32,
    },
}

impl SurfaceId {
    pub fn window(self) -> WindowId {
        match self {
            SurfaceId::Window(w) | SurfaceId::Popup { window: w, .. } => w,
        }
    }
}
