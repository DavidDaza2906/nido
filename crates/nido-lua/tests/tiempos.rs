//! Tiempos de los patrones y de las llamadas con el sandbox puesto (W4-4). No falla por lento:
//! imprime los números (`cargo test -p nido-lua --release --test tiempos -- --nocapture`).

mod common;
use common::*;
use nido_core::event::PreviewContent;
use nido_core::ids::ReplyId;
use std::time::Instant;

#[test]
fn medir_preview_md_y_patrones() {
    let tmp = Tmp::new("md-bench");
    let md = tmp.path().join("grande.md");
    std::fs::write(&md, "línea de relleno\n".repeat(10_000)).unwrap();
    let mut h = load(&examples_dir(), 20000);
    for _ in 0..3 {
        let t0 = Instant::now();
        let c = h.host.preview(ReplyId(3), &md, "text/markdown", 400, 300);
        eprintln!("preview-md: {:?} {}", t0.elapsed(), matches!(c, Some(PreviewContent::Text { .. })));
    }
    let p = tmp.path().join("p");
    plugin(
        &p,
        "b",
        r#"nido.action.register { id = "x", run = function()
             local t0 = os.clock()
             local n = 0
             for i = 1, 200000 do n = n + #tostring(i) end
             nido.notify("llamadas " .. (os.clock() - t0))
             t0 = os.clock()
             local s = string.rep("palabra ", 10000)
             for i = 1, 20 do s:gsub("%w+", "%0") end
             nido.notify("gsub " .. (os.clock() - t0))
             t0 = os.clock()
             for i = 1, 100000 do ("key = value"):match("^(%w+)%s*=%s*(.-)$") end
             nido.notify("match " .. (os.clock() - t0))
           end }"#,
    );
    let h = load(&p, 20000);
    let mut st = state_with(tmp.path(), vec![], &[]);
    h.dispatch(&mut st, "plugin:b.x", nido_core::action::ActionArgs::new()).unwrap();
    for n in h.notices() {
        eprintln!("{}", n.1);
    }
}
