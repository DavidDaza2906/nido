//! # nido-thumbs
//!
//! Miniaturas con la caché compartida freedesktop.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - `~/.cache/thumbnails/{normal,large,x-large}/<md5 de la URI>.png` con `Thumb::URI` y
//!   `Thumb::MTime`: reutiliza las que ya generaron Dolphin o Nautilus, y las suyas les sirven.
//! - Imágenes con `image`; videos con `ffmpegthumbnailer` (proceso aparte, sin shell).
//! - Pool de 2 hilos; `ThumbsVisible` reordena la cola y descarta lo que salió de la vista.
//! - Fallos en `~/.cache/thumbnails/fail/nido/` para no reintentar.
//!
//! **Ola 0:** solo el esqueleto. W1-5 lo implementa sin tocar `nido-core`.

use nido_core::event::{Event, NoticeLevel};
use nido_core::{Command, EventSink, Service};

#[derive(Default)]
pub struct ThumbsService {
    _private: (),
}

impl ThumbsService {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Service for ThumbsService {
    fn name(&self) -> &'static str {
        "thumbs"
    }

    fn handles(&self, cmd: &Command) -> bool {
        matches!(cmd, Command::Thumb { .. } | Command::ThumbsVisible { .. })
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        // Esqueleto: avisa en vez de entrar en pánico, para que el binario se pueda probar
        // entero mientras las olas avanzan.
        out.send(Event::Notice {
            level: NoticeLevel::Warning,
            text: format!("thumbs: todavía no implementado (W1-5): {cmd:?}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esqueleto_no_entra_en_panico() {
        let mut s = ThumbsService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
