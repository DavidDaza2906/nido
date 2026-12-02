# aero: nido como Frutiger Aero

Cielo, agua, burbujas y vidrio brillante: la estética de Windows Vista/7 y de 2005–2012. Este
tema usa `[effects]`, lo que el motor de temas de nido sabe hacer más allá de colores planos:

- **Una foto detrás de todo** (`background_image = "aero.jpg"`): un prado verde bajo un cielo
  azul con nubes. Los colores del tema llevan alpha, así que la barra lateral y la ventana son
  vidrio sobre la foto. No depende del compositor: se ve igual sin blur.
- **Brillo de vidrio** (`gloss = true`): la mitad de arriba de los botones, la búsqueda, la barra
  superior y la selección lleva el reflejo blanco y el borde de luz de los botones de Vista. Los
  iconos siguen el mismo lenguaje: carpetas y hojas con degradado y reflejo, y cada lugar de la
  barra lateral es una burbuja de su color con el dibujo en blanco.
- **Degradados** (`toolbar_gradient`, `sidebar_gradient`): la franja de vidrio celeste arriba y el
  panel lateral de blanco a celeste.
- **Forma** (`nido/layout.toml`): todo redondeado, en dos tarjetas de vidrio que flotan sobre la
  foto con el mismo margen alrededor y entre ellas (`sidebar_style = "floating"`): el panel
  lateral, y la ventana con su barra superior, los archivos y la barra de detalles; migas de pan arriba como la barra de direcciones y vista de iconos grandes.
- **Plugin** (`nido/plugins/aero`): los atajos del Explorador (`alt+←/→/↑`, `backspace`, `F2`,
  `F5`, `ctrl+shift+n`, `alt+enter`, `shift+supr`), la fecha como Windows («12/2/2026 11:38 AM»)
  y «abrir en una ventana nueva» en el menú de las carpetas.
- **Fuente**: Segoe UI si la tienes; si no, Open Sans.

Probarlo sin tocar tu configuración:

```sh
XDG_CONFIG_HOME="$HOME/nido/examples/themes/aero" nido
```

Para usar otra imagen, cambia `background_image` en `nido/theme.toml` por cualquier png, jpeg o
webp (relativa a la carpeta de la configuración, o con `~/`).

## Créditos

`nido/aero.jpg`: «Green Field Blue Sky Clouds», de Sjgdzn, en
[Wikimedia Commons](https://commons.wikimedia.org/wiki/File:Green_Field_Blue_Sky_Clouds.jpg),
con licencia [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). Reducida a 2048 px
de ancho y sin metadatos; se distribuye con la misma licencia.
