// Fetch-compatible transport over Electron's net.request for runtime-dependency downloads.
//
// Electron/Chromium's net.fetch cancels `redirect: 'manual'` requests with "Redirect was cancelled",
// so it cannot be used with the verified downloader's per-hop allowlist validation. net.request emits
// a synchronous `redirect` event with the status/Location before cancelling manual redirects; this
// adapter resolves that event as a normal 3xx response without following it, and the downloader
// validates the target host before issuing the next request. Final responses expose fetch-like
// status/headers and stream the body to the downloader without buffering the whole archive.
const { Buffer } = require('buffer');

function normalizeRequestHeaders(headers) {
  const out = {};
  if (!headers) return out;
  if (typeof headers.entries === 'function') {
    for (const [key, value] of headers.entries()) out[String(key)] = String(value);
    return out;
  }
  if (typeof headers === 'object') {
    for (const [key, value] of Object.entries(headers)) {
      if (value === undefined || value === null) continue;
      out[String(key)] = Array.isArray(value) ? value.map(String).join(', ') : String(value);
    }
  }
  return out;
}

function responseHeadersFrom(raw) {
  const map = new Map();
  const add = (key, value) => {
    if (!key) return;
    const name = String(key).toLowerCase();
    const text = Array.isArray(value)
      ? value.map(item => String(item)).join(', ')
      : value === undefined || value === null
        ? ''
        : String(value);
    if (map.has(name) && map.get(name)) map.set(name, `${map.get(name)}, ${text}`);
    else map.set(name, text);
  };
  if (raw && typeof raw === 'object') {
    if (typeof raw.forEach === 'function' && typeof raw.get === 'function') {
      raw.forEach((value, key) => add(key, value));
    } else {
      for (const [key, value] of Object.entries(raw)) add(key, value);
    }
  }
  return {
    get(name) {
      const key = String(name).toLowerCase();
      return map.has(key) ? map.get(key) : null;
    },
    has(name) {
      return map.has(String(name).toLowerCase());
    },
    entries() {
      return map.entries();
    }
  };
}

function incomingMessageBody(res) {
  const queue = [];
  let ended = false;
  let failure = null;
  let waiters = [];
  const wake = () => {
    if (!waiters.length) return;
    const pending = waiters;
    waiters = [];
    for (const resolve of pending) resolve();
  };
  res.on('data', chunk => {
    queue.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
    wake();
  });
  res.on('end', () => {
    ended = true;
    wake();
  });
  res.on('aborted', () => {
    failure = failure || new Error('Download response was aborted.');
    wake();
  });
  res.on('error', error => {
    failure = failure || (error instanceof Error ? error : new Error(String(error)));
    wake();
  });
  return {
    async *[Symbol.asyncIterator]() {
      while (true) {
        if (queue.length) {
          yield queue.shift();
          continue;
        }
        if (failure) throw failure;
        if (ended) break;
        await new Promise(resolve => waiters.push(resolve));
      }
      if (failure) throw failure;
    }
  };
}

async function collectBody(body) {
  const chunks = [];
  if (!body) return Buffer.concat([]);
  for await (const chunk of body) chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  return Buffer.concat(chunks);
}

function createFetchLikeResponse({ status, headers, url, body }) {
  const statusCode = Number(status) || 0;
  return {
    ok: statusCode >= 200 && statusCode < 300,
    status: statusCode,
    url,
    headers,
    body,
    async arrayBuffer() {
      const buffer = await collectBody(body);
      return buffer.buffer.slice(buffer.byteOffset, buffer.byteOffset + buffer.byteLength);
    },
    async text() {
      return (await collectBody(body)).toString('utf8');
    }
  };
}

function redirectHeaders(responseHeaders, redirectUrl) {
  const out = {};
  if (responseHeaders && typeof responseHeaders === 'object') {
    for (const [key, value] of Object.entries(responseHeaders)) out[key] = value;
  }
  const hasLocation = Object.keys(out).some(key => key.toLowerCase() === 'location' && out[key] !== undefined && out[key] !== null);
  if (!hasLocation && redirectUrl) out.location = [String(redirectUrl)];
  return responseHeadersFrom(out);
}

function createElectronFetch({ net } = {}) {
  if (!net || typeof net.request !== 'function') throw new Error('createElectronFetch requires Electron net.');
  return function electronFetch(input, init = {}) {
    const url = typeof input === 'string' ? input : String(input?.url || '');
    const method = String(init.method || 'GET').toUpperCase();
    const requestHeaders = normalizeRequestHeaders(init.headers);
    return new Promise((resolve, reject) => {
      if (!url) {
        reject(new Error('Request URL is required.'));
        return;
      }
      let settled = false;
      let request;
      const cleanupSignal = () => {
        try {
          init.signal?.removeEventListener?.('abort', onAbort);
        } catch {}
      };
      const settle = (fn, value) => {
        if (settled) return;
        settled = true;
        cleanupSignal();
        fn(value);
      };
      const resolveResponse = response => settle(resolve, response);
      const rejectError = error => settle(reject, error instanceof Error ? error : new Error(String(error)));
      const onAbort = () => {
        try {
          request?.abort?.();
        } catch {}
        rejectError(new Error('The operation was aborted.'));
      };
      if (init.signal?.aborted) {
        onAbort();
        return;
      }
      if (init.signal?.addEventListener) {
        init.signal.addEventListener('abort', onAbort, { once: true });
      }
      try {
        request = net.request({
          url,
          method,
          redirect: 'manual',
          headers: requestHeaders,
          credentials: 'omit',
          useSessionCookies: false
        });
      } catch (error) {
        rejectError(error);
        return;
      }
      request.on('redirect', (statusCode, _method, redirectUrl, responseHeaders) => {
        const headers = redirectHeaders(responseHeaders, redirectUrl);
        resolveResponse(createFetchLikeResponse({ status: statusCode, headers, url, body: null }));
        // Do not call followRedirect(): the downloader validates the allowlisted host and opens the
        // next hop itself. Manual mode cancels this request; its later error/close events are ignored.
        try {
          request.abort?.();
        } catch {}
      });
      request.on('response', res => {
        const headers = responseHeadersFrom(res?.headers || {});
        const status = Number(res?.statusCode) || 0;
        resolveResponse(
          createFetchLikeResponse({
            status,
            headers,
            url,
            body: incomingMessageBody(res)
          })
        );
      });
      request.on('error', error => {
        rejectError(error);
      });
      try {
        request.end();
      } catch (error) {
        rejectError(error);
      }
    });
  };
}

module.exports = {
  createElectronFetch,
  normalizeRequestHeaders,
  responseHeadersFrom
};
