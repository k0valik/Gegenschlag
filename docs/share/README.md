# Static highlights share pages

Published with GitHub Pages at `https://k0valik.github.io/Gegenschlag/` (Pages source: `main`
branch, `/docs` folder).

- `index.html` (in this folder) is the highlights page opened by a share link (`share/` keeps the
  data after the `#`).
- `../index.html` is the short-link entry page: `…/Gegenschlag/#<id>` redirects to `share/#<id>`.
- `urls.js` builds and validates every media/profile/URL reference on the page. It only treats the
  exact `https://k0valik.github.io/Gegenschlag/share/` page as the deployed share page.
- `og.jpg` is the 1200×630 preview image used by chat apps.
- `radar/*.png` are local copies of the app's top-level radar overviews from
  `src/renderer/radar/` (the entries in `src/renderer/radar/maps.json`). Copy updated images here
  when that set changes so the page never fetches assets from a raw repo URL.

The page has no external CSS/JS/font dependencies: fonts are the OS system UI stack, the favicon is
an inline SVG, and all app-owned images are same-origin files under `docs/share/`. Published user
content (clips/thumbnails on `qu.ax` / `files.catbox.moe`, Steam avatar CDN and profile links)
stays on those explicit hosts and is validated by `urls.js`. App share-link constants live in
`src/lib/gallery.js` (`PAGE_URL`, `SHORT_URL`).
