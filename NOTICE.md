# Third-party notices

nido is released under the MIT license (see [`LICENSE`](LICENSE)). It bundles the following
third-party material, which keeps its own license.

## Lucide icons

The interface icons in [`crates/nido-px/icons/`](crates/nido-px/icons/) come from
[Lucide](https://lucide.dev) (version 0.454.0) and are embedded in the nido binary.

Licensed under the ISC License. The full text is in
[`crates/nido-px/icons/LICENSE-lucide`](crates/nido-px/icons/LICENSE-lucide):

```text
ISC License

Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2022 as part of Feather (MIT). All other copyright (c) for Lucide are held by Lucide Contributors 2022.

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

## Rust dependencies

nido is built from many Rust crates (listed in [`Cargo.lock`](Cargo.lock)), all under permissive
licenses (MIT, Apache-2.0, ISC, BSD, Zlib or similar). Their license texts are available in each
crate's source, for example with `cargo license` or on [crates.io](https://crates.io).

## Example themes

The themes in [`examples/themes/`](examples/themes/) are not built into the binary. Some follow
third-party color palettes or designs (Catppuccin, Gruvbox, macOS Finder, Windows Aero…); each
theme's `README.md` credits its source and license.
