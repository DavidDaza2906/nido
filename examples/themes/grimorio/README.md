# grimorio: nido como el inventario de un juego de fantasía oscura

Un explorador de archivos que se siente como la interfaz de un MMO de fantasía: tomos con marco
de oro y rubíes flotando sobre un cuadro gótico, cada archivo en su ranura de inventario,
pergamino y sangre. Todo con un tema, un layout, unas líneas de configuración y un plugin; el
diseño es original.

- **El cuadro** (`background_image = "abadia.jpg"`): «Abadía en el robledal» de Caspar David
  Friedrich (1809–1810): ruinas góticas, robles muertos y una procesión de monjes en la niebla,
  oscurecido hacia los bordes. Los colores del tema son penumbra translúcida sobre él.
- **Marco de oro** (`frame`, `frame_corner`): las dos tarjetas llevan una moldura de oro
  biselada de nueve tonos y un filete fino por dentro; en cada esquina, un ornamento de
  filigrana en relieve con volutas, grabado de cuerda, remaches y un rubí facetado engastado con
  cuatro garras (`nido/esquina.png`, generado por `esquina.py` con Pillow y numpy). Un filete de
  oro separa la barra superior y la de estado.
- **Tomos y pergaminos** (`folder_image`, `page_image`): las carpetas son tomos de cuero rojo
  con esquinas y broche de oro y un rubí en la tapa; los archivos, pergaminos enrollados con
  bordes quemados y la etiqueta de la extensión encima.
- **Madera y cuero** (`toolbar_image`, `sidebar_image`): las barras son tablas de madera oscura
  y el panel lateral cuero con costura de oro.
- **Controles de la barra**: los botones son placas de metal oscuro con borde de oro biselado;
  la búsqueda y la ruta van hundidas en la madera y la vista elegida se enciende en rojo, como
  en la barra de acciones de un juego.
- **Inventario** (`slots = true`): en la cuadrícula cada archivo va en una ranura hundida con
  borde de latón; la elegida se enciende en oro.
- **Colores**: pergamino sobre negro, oro viejo, selección de sangre, carpetas de cuero curtido y
  hojas de pergamino (`page`); madera y cuero en degradado (`toolbar_gradient`,
  `sidebar_gradient`); esquinas casi rectas, de hierro y piedra.
- **Fuente**: Cinzel, capitales romanas grabadas. Viene en `nido/fonts/` y nido la carga sola
  aunque no esté instalada.
- **Plugin** (`nido/plugins/grimorio`):
  - una columna «Kind» con una runa del futhark antiguo y la clase, como la ficha de un objeto
    (ᛟ Hall, ᛋ Vision, ᛚ Song, ᚨ Lore, ᛒ Hoard, ᚲ Rune-craft, ᚱ Chronicle, ᛁ Relic);
  - la fecha contada como en las crónicas: «within the hour», «yestereve», «three sennights
    past», «five moons past», «in the year 2024»;
  - conjuros: `ctrl+shift+n` alza una carpeta, `ctrl+h` revela lo oculto, `shift+supr`
    destierra para siempre, `alt+←/→/↑` para moverse.

Probarlo sin tocar tu configuración:

```sh
XDG_CONFIG_HOME="$HOME/nido/examples/themes/grimorio" nido
```

Las runas necesitan una fuente que las tenga (por ejemplo Noto Sans Runic).

## Créditos

Los tomos, pergaminos, la madera, el cuero y las esquinas son procedurales: `recursos.py` y
`esquina.py` los generan (Pillow y numpy), sin fotos.

`nido/fonts/Cinzel.ttf`: Cinzel, de Natanael Gama, bajo SIL Open Font License 1.1
(`nido/fonts/OFL-Cinzel.txt`), desde [Google Fonts](https://github.com/google/fonts/tree/main/ofl/cinzel).

`nido/abadia.jpg`: Caspar David Friedrich, «Abtei im Eichwald» (1809–1810), Alte Nationalgalerie,
Berlín, desde [Wikimedia Commons](https://commons.wikimedia.org/wiki/File:Caspar_David_Friedrich_-_Abtei_im_Eichwald_-_Google_Art_Project.jpg)
(Google Art Project). Dominio público. Reducido a 2048 px y oscurecido hacia los bordes.
