//! Conexiones D-Bus. zbus 6 es asíncrono; aquí se usa solo desde hilos propios con
//! `zbus::block_on` (sin tokio y sin tocar el hilo de la interfaz).

use nido_core::i18n::{fill, tr};
use std::pin::Pin;
use std::sync::Mutex;
use zbus::connection::Builder;
use zbus::export::futures_core::Stream;
use zbus::message::Type as MsgType;
use zbus::{Connection, MatchRule, Message, MessageStream};

/// A qué bus conectar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BusSpec {
    /// El bus que corresponde: el del sistema para udisks2, el de sesión para gvfs.
    #[default]
    Default,
    /// Una dirección concreta (`unix:path=…`). Los tests usan un bus privado.
    Address(String),
    /// No usar este bus.
    Disabled,
}

/// Una conexión perezosa y compartida entre los hilos del servicio.
pub(crate) struct Bus {
    spec: BusSpec,
    system: bool,
    conn: Mutex<Option<Connection>>,
}

impl Bus {
    pub fn new(spec: BusSpec, system: bool) -> Self {
        Self { spec, system, conn: Mutex::new(None) }
    }

    pub fn enabled(&self) -> bool {
        self.spec != BusSpec::Disabled
    }

    /// La conexión (la abre la primera vez, o si se cayó). Bloquea: solo desde hilos propios.
    pub fn get(&self) -> Result<Connection, String> {
        let mut g = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = g.as_ref()
            && !c.is_closed()
        {
            return Ok(c.clone());
        }
        let c = match &self.spec {
            BusSpec::Disabled => return Err(tr("bus disabled").into()),
            BusSpec::Default if self.system => zbus::block_on(Connection::system()),
            BusSpec::Default => zbus::block_on(Connection::session()),
            BusSpec::Address(a) => zbus::block_on(async { Builder::address(a.as_str()).build().await }),
        }
        .map_err(|e| fill(tr("could not connect to D-Bus: {e}"), &[("e", &e.to_string())]))?;
        *g = Some(c.clone());
        Ok(c)
    }

    /// Cierra la conexión: los flujos de señales terminan y los hilos que los leen salen.
    pub fn close(&self) {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(c) = c {
            let _ = zbus::block_on(c.close());
        }
    }
}

/// Una llamada a un método.
pub(crate) async fn call<B>(
    conn: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    member: &str,
    body: &B,
) -> zbus::Result<Message>
where
    B: serde::Serialize + zbus::DynamicType,
{
    conn.call_method(Some(dest), path, Some(iface), member, body).await
}

/// Código corto (`NotAuthorized`, `DeviceBusy`…) y texto de un error de D-Bus.
pub(crate) fn describe(e: &zbus::Error) -> (String, String) {
    match e {
        zbus::Error::MethodError(name, desc, _) => {
            let code = name.as_str().rsplit('.').next().unwrap_or("").to_owned();
            (code, desc.clone().unwrap_or_else(|| name.to_string()))
        }
        zbus::Error::FDO(f) => ("fdo".to_owned(), f.to_string()),
        other => ("zbus".to_owned(), other.to_string()),
    }
}

/// Un flujo de señales que cumplen la regla.
pub(crate) async fn signals(conn: &Connection, rule: MatchRule<'static>) -> zbus::Result<MessageStream> {
    MessageStream::for_match_rule(rule, conn, None).await
}

pub(crate) fn signal_rule() -> zbus::match_rule::Builder<'static> {
    MatchRule::builder().msg_type(MsgType::Signal)
}

/// El siguiente mensaje del flujo (`None` si se cerró).
pub(crate) async fn next(s: &mut MessageStream) -> Option<zbus::Result<Message>> {
    std::future::poll_fn(|cx| Pin::new(&mut *s).poll_next(cx)).await
}
