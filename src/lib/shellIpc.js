// OS shell, dialog and window-chrome IPC: taskbar icon updates, native folder/file pickers, reveal/open
// in the file manager, and the fixed external links (GitHub, Steam Market, Steam profiles).
// The module has no Electron imports: main passes the Electron primitives in, which keeps every
// handler directly testable in Node without spawning the app.
const GITHUB_URL = 'https://github.com/k0valik/Gegenschlag';
const STEAM_ORIGIN = 'https://steamcommunity.com';
const externalUrl = (pathname, origin = STEAM_ORIGIN) => {
  try {
    const url = new URL(pathname, origin);
    if (url.origin !== origin) return null;
    return url.href;
  } catch {
    return null;
  }
};

function registerShellIpc({
  handle,
  dialog,
  shell,
  nativeImage,
  getWindow = () => null,
  trMain = text => text,
  setAppIcon = () => {}
} = {}) {
  if (typeof handle !== 'function') throw new Error('registerShellIpc needs an IPC handle function.');
  if (!dialog || !shell || !nativeImage) throw new Error('registerShellIpc needs dialog, shell and nativeImage.');

  // The taskbar icon: the logo in the theme's colors, drawn by the renderer (windowIcon in app.js).
  handle('window:icon', async png => {
    const img = nativeImage.createFromDataURL(png);
    if (img.isEmpty()) return;
    setAppIcon(img);
    const win = getWindow();
    if (win && !win.isDestroyed()) win.setIcon(img);
  });

  handle('dialog:folder', async title => {
    const r = await dialog.showOpenDialog(getWindow(), { title: trMain(title), properties: ['openDirectory', 'createDirectory'] });
    return r.canceled ? null : r.filePaths[0];
  });
  handle('dialog:file', async (title, filters) => {
    const r = await dialog.showOpenDialog(getWindow(), { title: trMain(title), properties: ['openFile'], filters });
    return r.canceled ? null : r.filePaths[0];
  });

  handle('shell:reveal', file => {
    shell.showItemInFolder(file);
    return true;
  });
  handle('shell:open', file => shell.openPath(file));
  handle('shell:github', () => {
    shell.openExternal(new URL(GITHUB_URL).href);
    return true;
  });
  handle('shell:market', name => {
    if (typeof name !== 'string' || !name || name.length > 200) return false;
    const url = externalUrl(`/market/listings/730/${encodeURIComponent(name)}`);
    if (!url || !url.startsWith(`${STEAM_ORIGIN}/market/listings/730/`)) return false;
    shell.openExternal(url);
    return true;
  });
  handle('shell:steamProfile', steamid => {
    if (!/^7656\d{13}$/.test(String(steamid))) return false; // bots and unknown players have no profile
    const url = externalUrl(`/profiles/${steamid}`);
    if (!url || !url.startsWith(`${STEAM_ORIGIN}/profiles/`)) return false;
    shell.openExternal(url);
    return true;
  });
}

module.exports = { registerShellIpc, GITHUB_URL };
