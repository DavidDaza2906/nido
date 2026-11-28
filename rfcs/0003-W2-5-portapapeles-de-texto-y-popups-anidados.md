# 0003: portapapeles de texto y popups anidados en `PlatformRequest`

- Ola y tarea: W2-5
- Qué contrato: `nido_ui::PlatformRequest` (y `nido_core::input::UiEvent` para pegar)

## Problema

1. **Copiar texto de un campo.** El campo de texto (barra de ruta en modo edición, renombrar,
   filtro) tiene que poder poner texto en el portapapeles del sistema. Hoy no hay forma:
   - ninguna acción de `BUILTIN` pone texto arbitrario (`ops.copy_path` copia las rutas de la
     selección, no lo que el usuario seleccionó en el campo);
   - `PlatformRequest` no tiene un pedido de portapapeles.
2. **Pegar texto de otra app.** `Event::ClipboardExternal` solo trae rutas (`paths`). Si el
   usuario copió `~/Documentos/x` en el navegador, el campo no lo puede pegar: `Clip::text`
   nunca se llena desde afuera.
3. **Submenús.** `PlatformRequest::OpenPopup { key, anchor, size }` no dice quién es el padre
   ni cómo colocarlo. Un submenú es un `xdg_popup` hijo del popup del menú (si no, el
   compositor cierra el primero al abrir el segundo con grab), y se coloca a la derecha de la
   fila (con `flip_x` si no cabe), mientras que un menú contextual va abajo a la derecha de un
   punto. Hoy `anchor` está en coordenadas de la ventana, así que para el submenú la UI tiene
   que suponer dónde quedó el padre (si el compositor lo movió para que quepa, el submenú
   sale corrido).

## Cambio propuesto

```rust
pub enum PlatformRequest {
    // …lo que ya hay…
    /// Poner texto en el portapapeles (`primary = true`: la selección primaria, clic medio).
    SetClipboardText { text: String, primary: bool },
    /// Pedir el texto del portapapeles; vuelve como `UiEvent::Paste`.
    RequestPaste { primary: bool },
    OpenPopup {
        key: u32,
        /// Popup padre (`None` = la ventana). Con padre, `anchor` es relativo al padre.
        parent: Option<u32>,
        anchor: Rect,
        size: Size,
        /// Hacia dónde abre: `Below` (menú contextual, autocompletado) o `Right` (submenú).
        placement: PopupPlacement,
    },
}

pub enum UiEvent {
    // …
    /// Texto que llegó del portapapeles tras `RequestPaste`.
    Paste(String),
}
```

## Mientras tanto (lo que hace W2-5)

- `TextField` guarda lo copiado en un portapapeles local y emite `FieldSignal::Copy(texto)`
  (`TextField::take_signals`, `PathBar::take_signals`) para que el binario lo publique.
- Pegar usa lo más nuevo entre lo copiado en el campo y `State::clipboard` (`text`, o las
  rutas copiadas separadas por espacios).
- Submenús: `anchor` en coordenadas de la ventana suponiendo que el padre quedó donde se
  pidió; convención: `anchor.h == 0` = punto (abre abajo a la derecha), `anchor.h > 0` = fila
  de un submenú (abre a la derecha). La clave del submenú es `base_key + nivel`, así el
  binario puede deducir el padre (`key - 1`) si las claves del menú son contiguas.

## A quién afecta

`nido-ui` (W2-1 enruta los pedidos; W2-5 los emite), `nido-wl` (implementa el portapapeles de
texto y los popups hijos), el binario (W3-1, W3-5 portapapeles, W3-7 menú contextual).

## Estado

Aplicado antes de la ola 3 (coordinador). Ver el commit "aplicar RFCs 0002, 0003 y 0006".
