//! Desplazamiento suave con la rueda: la posición de verdad (la del estado) salta de una vez al
//! destino y lo que se dibuja la alcanza en unos 250 ms, frenando al final. Los clics, el
//! teclado y el hit-test usan siempre la posición de verdad menos [`Glide::lag`].

/// Cuánto tarda en recorrer ~63 % de lo que falta (ms). Tres veces esto y ya llegó.
const TAU_MS: f32 = 70.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Glide {
    /// Lo que le falta a lo dibujado para llegar a la posición de verdad (px).
    lag: f32,
    last_ms: u32,
}

impl Glide {
    /// La posición de verdad avanzó `step` de una vez: lo dibujado se queda donde estaba y
    /// empieza a seguirla.
    pub fn push(&mut self, step: f32, now: u32) {
        if self.lag == 0.0 {
            self.last_ms = now;
        }
        self.lag += step;
    }

    /// Cuánto restar a la posición de verdad para dibujar.
    pub fn lag(&self) -> f32 {
        self.lag
    }

    pub fn active(&self) -> bool {
        self.lag != 0.0
    }

    /// Cortar la animación (un salto que no es de la rueda: teclado, ir a otra carpeta).
    pub fn stop(&mut self) {
        self.lag = 0.0;
    }

    /// Avanza hasta `now`. Devuelve si sigue animando.
    pub fn tick(&mut self, now: u32) -> bool {
        if self.lag == 0.0 {
            return false;
        }
        let dt = now.wrapping_sub(self.last_ms).min(100) as f32;
        self.last_ms = now;
        self.lag *= (-dt / TAU_MS).exp();
        if self.lag.abs() < 0.5 {
            self.lag = 0.0;
        }
        self.lag != 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alcanza_el_destino_frenando_y_acumula_pasos() {
        let mut g = Glide::default();
        g.push(120.0, 1000);
        assert_eq!(g.lag(), 120.0);
        let mut prev = 120.0;
        let mut t = 1000;
        let mut pasos = vec![];
        while g.tick(t + 16) {
            t += 16;
            pasos.push(prev - g.lag());
            prev = g.lag();
        }
        assert!(t - 1000 < 600, "termina rápido: {} ms", t - 1000);
        assert!(pasos.windows(2).all(|w| w[1] <= w[0] + 1e-3), "frena: {pasos:?}");
        // Dos pasos seguidos: el segundo se suma a lo que faltaba.
        g.push(120.0, 2000);
        g.tick(2016);
        g.push(120.0, 2016);
        assert!(g.lag() > 120.0 && g.lag() < 240.0);
    }
}
