//! Aceptación de W1-1: 100 000 archivos sintéticos se listan sin bloquear al que llama.
//!
//! Imprime las medidas (correr con `--nocapture` para verlas). Los límites que se verifican son
//! holgados a propósito (CI lenta, perfil debug); los números reales van en el informe.

mod comun;

use comun::*;
use nido_core::state::ListStatus;
use nido_core::{Command, Event, Location, Service};
use nido_fs::{CHUNK, FsService};
use std::time::{Duration, Instant};

const N: usize = 100_000;

#[test]
fn cien_mil_archivos_sin_bloquear() {
    let d = TempDir::new("100k");
    let t0 = Instant::now();
    for i in 0..N {
        // Vacíos: solo importa la cantidad de entradas.
        std::fs::File::create(d.path().join(format!("archivo-{i:06}.dat"))).expect("crear");
    }
    let crear = t0.elapsed();

    let (mut st, pane, g) = estado(d.path());
    let mut s = FsService::new();
    let (sink, rx) = canal();

    // `handle` vuelve enseguida: el trabajo va en otro hilo.
    let antes = Instant::now();
    s.handle(Command::List { pane, loc: Location::local(d.path()), show_hidden: false, generation: g }, &sink);
    let handle = antes.elapsed();

    let evs = recoger(&rx, Duration::from_secs(60), es_fin(pane, g));
    let total = evs.last().map(|(t, _)| t.duration_since(antes)).unwrap_or_default();
    let primero = evs.first().map(|(t, _)| t.duration_since(antes)).unwrap_or_default();

    let mut tamanos = Vec::new();
    let mut entre = Vec::new();
    let mut prev = antes;
    for (t, e) in &evs {
        let Event::ListChunk { entries, generation, .. } = e else { panic!("{e:?}") };
        assert_eq!(*generation, g);
        tamanos.push(entries.len());
        entre.push(t.duration_since(prev));
        prev = *t;
    }
    let completos = tamanos.iter().filter(|&&n| n == CHUNK).count();
    assert_eq!(tamanos.iter().sum::<usize>(), N);
    assert_eq!(completos, N / CHUNK, "todas las tandas llenas salvo la última");

    // Aplicar al estado (lo que haría el hilo de la UI), midiendo el peor `apply` de una tanda.
    let mut peor_apply = Duration::ZERO;
    let ta = Instant::now();
    for (_, e) in &evs {
        let t = Instant::now();
        st.apply(e);
        peor_apply = peor_apply.max(t.elapsed());
    }
    let aplicar = ta.elapsed();
    let p = st.windows[0].pane();
    assert_eq!(p.listing.entries.len(), N);
    assert_eq!(p.listing.status, ListStatus::Ready);

    entre.sort();
    let mediana = entre[entre.len() / 2];
    let peor = *entre.last().unwrap_or(&Duration::ZERO);
    println!("== nido-fs, {N} archivos ({} tandas de hasta {CHUNK})", tamanos.len());
    println!("   crear los archivos:        {crear:?}");
    println!("   handle(List) volvió en:    {handle:?}");
    println!("   primera tanda a los:       {primero:?}");
    println!("   listado completo a los:    {total:?}");
    println!("   entre tandas: mediana {mediana:?}, peor {peor:?}");
    println!("   State::apply de todo:      {aplicar:?} (peor tanda {peor_apply:?})");

    // Holgados: en debug, en una máquina cargada. Los números reales salen arriba.
    assert!(handle < Duration::from_millis(5), "handle bloqueó: {handle:?}");
    assert!(primero < Duration::from_millis(100), "primera tanda tarde: {primero:?}");
    s.shutdown();
}
