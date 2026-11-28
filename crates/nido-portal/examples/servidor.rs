//! Servidor del portal mínimo, para medir el tamaño que aporta nido-portal al binario.
//! Uso: `servidor unix:path=/ruta/del/bus` (nunca se conecta al bus de sesión por sí solo).

fn main() {
    let Some(addr) = std::env::args().nth(1) else {
        eprintln!("uso: servidor <dirección D-Bus>");
        return;
    };
    match nido_portal::Server::start_on(&addr, |r| println!("{r:?}")) {
        Ok(s) => {
            println!("nombres: {:?}", s.names());
            std::thread::park();
        }
        Err(e) => eprintln!("{e}"),
    }
}
