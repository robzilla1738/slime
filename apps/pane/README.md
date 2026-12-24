# Pane

A website for an invented company that makes a piece of glass for words you
cannot read. Liquid glass over liquid metal, all of it flat shader pictures.

- `kit`: the page as numbers. Elements, text, layout and drawing steps are lists that Slime writes and the host carries out.
- `type`: words printed by the browser and turned into a height field, so that they can be poured and melt into each other.
- `shade`: the glass, the metal, and the two drops.
- `site`: what is said, where it stands and how it moves.
- `web`: `host.js` and `page.html`, a thin layer that knows nothing about this site; `build.sh` puts everything into one file, `dist/index.html`; `test.mjs` runs that file in a stand-in for a browser (`stage.mjs`).

Build with `sh web/build.sh`. The findings about Slime met on the way are in `../niente/notes/FINDINGS.md`.
