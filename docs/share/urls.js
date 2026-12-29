// URL builders/validators for the static highlights share page (docs/share/index.html).
// Loaded as a classic script in the page (exposes globalThis.ShareUrls) and requireable from tests.
// Shared data only names files; every URL is built with WHATWG URL against an explicit origin and
// then checked again (protocol, exact host, port, credentials, path) before it reaches the DOM.
(function (root, factory) {
  if (typeof module === 'object' && module.exports) module.exports = factory();
  else root.ShareUrls = factory();
})(typeof globalThis !== 'undefined' ? globalThis : this, () => {
  'use strict';

  const CATBOX_ORIGIN = 'https://files.catbox.moe';
  const CATBOX_BASE = `${CATBOX_ORIGIN}/`;
  const QUAX_ORIGIN = 'https://qu.ax';
  const QUAX_BASE = `${QUAX_ORIGIN}/`;
  const SHARE_HOSTS = new Set(['k0valik.github.io']);
  const SHARE_ORIGIN = 'https://k0valik.github.io';
  const SHARE_REPO_PATH = '/Gegenschlag/';
  const LOCAL_HOSTS = new Set(['localhost', '127.0.0.1']);
  const MEDIA_EXT = 'jpg|png|gif|webp|svg|mp4';
  const QUAX_FILE = new RegExp(`^q/([A-Za-z0-9]{3,16})\\.(${MEDIA_EXT})$`);
  const CATBOX_FILE = new RegExp(`^([a-z0-9]{6})\\.(${MEDIA_EXT})$`);

  const isLocalHost = hostname => LOCAL_HOSTS.has(String(hostname || '').toLowerCase());
  const isShareHost = hostname => SHARE_HOSTS.has(String(hostname || '').toLowerCase());

  function normalizeLocalBase(raw) {
    if (typeof raw !== 'string' || !raw) return null;
    let url;
    try {
      url = new URL(raw);
    } catch {
      return null;
    }
    if (!['http:', 'https:'].includes(url.protocol)) return null;
    if (!isLocalHost(url.hostname)) return null;
    if (url.username || url.password) return null;
    if (!url.pathname.endsWith('/')) url.pathname += '/';
    return url;
  }

  // The base for non-qu.ax files: production is always https://files.catbox.moe/. The only override
  // is the local testing aid (?files=<folder URL>) on a localhost/127.0.0.1 page, and even then the
  // target must be a credential-free local http/https URL.
  function filesBaseFromLocation(locationLike) {
    if (!locationLike || !isLocalHost(locationLike.hostname)) return CATBOX_BASE;
    let requested = null;
    try {
      requested = new URLSearchParams(String(locationLike.search || '')).get('files');
    } catch {
      requested = null;
    }
    const local = requested ? normalizeLocalBase(requested) : null;
    return local ? local.href : CATBOX_BASE;
  }

  function isExactOrigin(url, origin) {
    return (
      url.protocol === 'https:' &&
      url.origin === origin &&
      url.hostname === new URL(origin).hostname &&
      (url.port === '' || url.port === '443') &&
      url.username === '' &&
      url.password === ''
    );
  }

  function parseFileRef(f) {
    if (typeof f !== 'string') return null;
    let m = QUAX_FILE.exec(f);
    if (m) return { kind: 'quax', name: `${m[1]}.${m[2]}` };
    m = CATBOX_FILE.exec(f);
    if (m) return { kind: 'catbox', name: `${m[1]}.${m[2]}` };
    return null;
  }

  // f is a share-data file reference: "q/<id>.<ext>" on qu.ax, or "<six>.<ext>" on catbox (or the
  // validated local dev server). Returns the validated URL string, or null when anything is off.
  // discord selects qu.ax's referer-free /dc/ path for big clips.
  function fileUrl(f, { base = CATBOX_BASE, discord = false } = {}) {
    const ref = parseFileRef(f);
    if (!ref) return null;
    if (ref.kind === 'quax') {
      const url = new URL(`${discord ? '/dc/' : '/x/'}${ref.name}`, QUAX_BASE);
      if (!isExactOrigin(url, QUAX_ORIGIN) || url.pathname !== `${discord ? '/dc/' : '/x/'}${ref.name}`) return null;
      return url.href;
    }
    if (base === CATBOX_BASE) {
      const url = new URL(ref.name, CATBOX_BASE);
      if (!isExactOrigin(url, CATBOX_ORIGIN) || url.pathname !== `/${ref.name}`) return null;
      return url.href;
    }
    const local = normalizeLocalBase(base);
    if (!local) return null;
    const url = new URL(ref.name, local);
    if (!['http:', 'https:'].includes(url.protocol)) return null;
    if (!isLocalHost(url.hostname) || url.username || url.password) return null;
    if (!url.pathname.endsWith(`/${ref.name}`)) return null;
    return url.href;
  }

  // The link copied by the page: the short form only on the exact deployed GitHub Pages origin and
  // repository path (…/Gegenschlag/#<id>). Anything else keeps the page's own URL.
  function sharePageLink(locationLike, code, pick = null) {
    const loc = locationLike || {};
    const suffix = `#${code}${pick != null ? `!${pick}` : ''}`;
    const path = String(loc.pathname || '');
    const deployedPath = path === `${SHARE_REPO_PATH}share/` || path === `${SHARE_REPO_PATH}share/index.html`;
    const pageBase =
      /^[a-z0-9]{6}$/.test(String(code || '')) &&
      isShareHost(loc.hostname) &&
      String(loc.origin || '') === SHARE_ORIGIN &&
      deployedPath;
    const base = pageBase ? `${SHARE_ORIGIN}${SHARE_REPO_PATH}` : String(loc.href || '').split('#')[0];
    return `${base}${suffix}`;
  }

  return {
    CATBOX_BASE,
    QUAX_BASE,
    isLocalHost,
    isShareHost,
    normalizeLocalBase,
    filesBaseFromLocation,
    fileUrl,
    sharePageLink
  };
});
