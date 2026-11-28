//! Tokens de `xdg-activation-v1`, de forma **síncrona** (la firma de
//! [`Platform::activation_token`](crate::Platform::activation_token) devuelve el token).
//!
//! Para no tocar la cola principal (que es de la fuente de calloop), el pedido va por una cola
//! propia con un par de idas y vueltas al compositor. Los eventos de la cola principal que
//! lleguen mientras tanto quedan encolados y se despachan en la siguiente vuelta del bucle.

use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, EventQueue, QueueHandle};
use smithay_client_toolkit::reexports::protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::XdgActivationV1,
};

pub(crate) struct Activator {
    queue: EventQueue<TokenState>,
    manager: XdgActivationV1,
}

#[derive(Default)]
pub(crate) struct TokenState {
    token: Option<String>,
}

impl Dispatch<XdgActivationV1, ()> for TokenState {
    fn event(
        _: &mut Self,
        _: &XdgActivationV1,
        _: <XdgActivationV1 as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgActivationTokenV1, ()> for TokenState {
    fn event(
        state: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.token = Some(token);
        }
    }
}

impl Activator {
    /// `None` si el compositor no tiene `xdg_activation_v1`.
    pub fn new(conn: &Connection, globals: &GlobalList) -> Option<Self> {
        let queue = conn.new_event_queue::<TokenState>();
        let qh = queue.handle();
        let manager = globals.bind::<XdgActivationV1, _, _>(&qh, 1..=1, ()).ok()?;
        Some(Activator { queue, manager })
    }

    /// Pide un token y espera la respuesta (como mucho unas pocas idas y vueltas).
    pub fn token(
        &mut self,
        serial: Option<(u32, &WlSeat)>,
        surface: Option<&WlSurface>,
        app_id: &str,
    ) -> Option<String> {
        let qh = self.queue.handle();
        let t = self.manager.get_activation_token(&qh, ());
        if let Some((serial, seat)) = serial {
            t.set_serial(serial, seat);
        }
        if let Some(s) = surface {
            t.set_surface(s);
        }
        if !app_id.is_empty() {
            t.set_app_id(app_id.to_string());
        }
        t.commit();
        let mut st = TokenState::default();
        for _ in 0..4 {
            if let Err(e) = self.queue.roundtrip(&mut st) {
                log::warn!("xdg-activation: {e}");
                break;
            }
            if st.token.is_some() {
                break;
            }
        }
        t.destroy();
        st.token
    }
}
