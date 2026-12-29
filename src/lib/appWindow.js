'use strict';

// Main application window + DEMOLAB_* dev aids (screenshot/shots/size/hidden/eval/perf).
// Electron primitives are injected by main; window behavior and env knobs are unchanged.

function createMainWindow(ctx) {
  const { app, BrowserWindow, Menu, screen, path, fs, perf, log, preloadPath, rendererPath, onClosed } = ctx;
  perf.mark('main:create-window');
  Menu.setApplicationMenu(null);
  // Most of the screen: the dashboard and the maps are made for 1080p and 1440p.
  const area = screen.getPrimaryDisplay().workAreaSize;
  const win = new BrowserWindow({
    width: Math.max(1100, Math.round(area.width * 0.88)),
    height: Math.max(700, Math.round(area.height * 0.9)),
    minWidth: 1100,
    minHeight: 680,
    backgroundColor: '#0a0e16',
    show: !process.env.DEMOLAB_HIDDEN, // dev aid: screenshots without a window popping up
    title: 'Gegenschlag',
    // The screenshot dev aid (below) needs painting to continue while the window is in the background.
    // DEMOLAB_HIDDEN renders offscreen: a hidden normal window repaints about once a second and misses late changes.
    webPreferences: {
      preload: preloadPath,
      contextIsolation: true,
      nodeIntegration: false,
      backgroundThrottling: !process.env.DEMOLAB_SCREENSHOT,
      offscreen: !!process.env.DEMOLAB_HIDDEN
    }
  });
  if (process.env.DEMOLAB_HIDDEN) win.webContents.setFrameRate(30);
  // Dev aid: DEMOLAB_SIZE=2560x1440 sets the window's content size (layout checks for other monitors).
  if (process.env.DEMOLAB_SIZE) win.setContentSize(...process.env.DEMOLAB_SIZE.split('x').map(Number));
  win.on('closed', () => {
    log('main window closed');
    onClosed?.();
  });
  win.webContents.once('did-finish-load', () => perf.mark('main:did-finish-load'));
  win.webContents.once('did-fail-load', (_e, code, desc) => perf.mark('main:did-fail-load', { code, desc }));
  win.on('focus', () => win.flashFrame(false));
  win.webContents.on('will-navigate', event => {
    const current = win.webContents.getURL();
    if (event.url !== current) {
      event.preventDefault();
      log(`main window: blocked navigation to ${event.url}`);
    }
  });
  win.webContents.setWindowOpenHandler(({ url }) => {
    log(`main window: blocked popup to ${url}`);
    return { action: 'deny' };
  });
  win.loadFile(rendererPath, process.env.DEMOLAB_PERF === '1' ? { query: { perf: '1' } } : undefined);

  // Dev aid: DEMOLAB_SCREENSHOT=<file.png> saves a capture of the window after load.
  if (process.env.DEMOLAB_SCREENSHOT) {
    win.webContents.on('console-message', (_e, level, message) => {
      if (level >= 2) console.log('[renderer]', message);
    });
    win.webContents.once('did-finish-load', () =>
      setTimeout(
        async () => {
          if (process.env.DEMOLAB_EVAL) {
            await win.webContents.executeJavaScript(process.env.DEMOLAB_EVAL).catch(e => console.log('[eval]', e.message));
            await new Promise(r => setTimeout(r, 2500));
          }
          fs.writeFileSync(process.env.DEMOLAB_SCREENSHOT, (await win.webContents.capturePage()).toPNG());
          if (!process.env.DEMOLAB_KEEP_OPEN) app.quit();
        },
        +(process.env.DEMOLAB_DELAY || 6000)
      )
    );
  }
  // Dev aid: DEMOLAB_SHOTS=<plan.json> captures several pages in one run. Legacy plan entries carry
  // { "eval": "...", "waitFor": "..." } strings; structured entries carry allowlisted
  // { "action": "seedQueue", "waitFor": "queueSeeded", "timeout": 30000 } names. Structured data
  // (plan.seed) is sent over IPC as inert data to the dev preload bridge and the renderer executes a
  // fixed runner only.
  if (process.env.DEMOLAB_SHOTS) {
    const plan = JSON.parse(fs.readFileSync(process.env.DEMOLAB_SHOTS, 'utf8'));
    fs.mkdirSync(plan.out, { recursive: true });
    win.webContents.on('console-message', (_e, level, message) => {
      if (level >= 2) console.log('[renderer]', message);
    });
    win.webContents.once('did-finish-load', () =>
      setTimeout(
        async () => {
          for (const shot of plan.shots) {
            if (shot.action) {
              win.webContents.send('devShots:shot', {
                action: String(shot.action),
                waitFor: String(shot.waitFor || ''),
                timeout: shot.timeout,
                data: { ...(shot.data && typeof shot.data === 'object' ? shot.data : {}), seed: plan.seed }
              });
              const ready = await win.webContents
                .executeJavaScript(
                  '(async () => { if (!window.__devShots || !window.RecordingShots) return false; const shot = await window.__devShots.takeShot(); return window.RecordingShots.runShot(shot); })()'
                )
                .catch(e => {
                  console.log(`[${shot.name}]`, e.message);
                  return false;
                });
              if (!ready) console.log(`[${shot.name}] waitFor timed out`);
            } else {
              if (shot.eval) await win.webContents.executeJavaScript(shot.eval).catch(e => console.log(`[${shot.name}]`, e.message));
              if (shot.waitFor) {
                const until = Date.now() + (shot.timeout ?? 30000);
                let ready = false;
                while (Date.now() < until) {
                  ready = await win.webContents.executeJavaScript(`Boolean(${shot.waitFor})`).catch(() => false);
                  if (ready) break;
                  await new Promise(r => setTimeout(r, 250));
                }
                if (!ready) console.log(`[${shot.name}] waitFor timed out`);
              }
            }
            await new Promise(r => setTimeout(r, shot.wait ?? 2500));
            fs.writeFileSync(path.join(plan.out, `${shot.name}.png`), (await win.webContents.capturePage()).toPNG());
            console.log('shot', shot.name);
          }
          app.quit();
        },
        +(process.env.DEMOLAB_DELAY || 8000)
      )
    );
  }
  return win;
}

module.exports = { createMainWindow };
