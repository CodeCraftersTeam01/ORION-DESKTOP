// Tauri v2 IPC transport shim for Orion Desktop.
// Routes `/api/*` fetch() calls and `/api/chat/events` EventSource subscriptions
// through Tauri invoke() and event.listen() with zero local HTTP server.

const STREAM_ENDPOINTS = new Set([
  '/api/agent/run',
  '/api/agent/btw',
  '/api/workspace/terminal/stream',
  '/api/chat/stream',
]);

let cachedTauriApis = null;

async function getTauriApis() {
  if (cachedTauriApis) return cachedTauriApis;

  const globalTauri = typeof window !== 'undefined' ? window.__TAURI__ : null;
  if (globalTauri?.core?.invoke && globalTauri?.event?.listen) {
    cachedTauriApis = {
      invoke: globalTauri.core.invoke,
      listen: globalTauri.event.listen,
    };
    return cachedTauriApis;
  }

  const [coreMod, eventMod] = await Promise.all([
    import('@tauri-apps/api/core'),
    import('@tauri-apps/api/event'),
  ]);
  cachedTauriApis = {
    invoke: coreMod.invoke,
    listen: eventMod.listen,
  };
  return cachedTauriApis;
}

function createStreamId() {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `stream_${Date.now()}_${Math.random().toString(36).slice(2, 10)}`;
}

function parseRequestUrl(input) {
  try {
    const raw =
      typeof input === 'string'
        ? input
        : input instanceof URL
          ? input.toString()
          : input && typeof input.url === 'string'
            ? input.url
            : '';
    if (!raw) return null;
    const origin =
      typeof window !== 'undefined' && window.location?.origin
        ? window.location.origin
        : 'http://localhost';
    const url = new URL(raw, origin);
    if (url.origin !== origin) return null;
    return url;
  } catch {
    return null;
  }
}

async function parseRequestBody(input, init) {
  let rawBody = init?.body;
  if (rawBody === undefined && typeof Request !== 'undefined' && input instanceof Request) {
    try {
      const cloned = input.clone();
      const text = await cloned.text();
      rawBody = text || undefined;
    } catch {
      rawBody = undefined;
    }
  }
  if (rawBody === undefined || rawBody === null || rawBody === '') {
    return null;
  }
  if (typeof rawBody === 'string') {
    try {
      return JSON.parse(rawBody);
    } catch {
      return { raw: rawBody };
    }
  }
  if (rawBody instanceof URLSearchParams) {
    return Object.fromEntries(rawBody.entries());
  }
  if (typeof rawBody === 'object') {
    return rawBody;
  }
  return null;
}

function extractQueryParams(url) {
  const query = {};
  for (const [k, v] of url.searchParams.entries()) {
    query[k] = v;
  }
  return query;
}

function createSseResponse(path, body, signal) {
  const streamId = createStreamId();
  const encoder = new TextEncoder();
  let unlisten = null;
  let closed = false;
  let abortHandler = null;

  const cleanup = () => {
    if (abortHandler && signal) {
      signal.removeEventListener('abort', abortHandler);
      abortHandler = null;
    }
    if (unlisten) {
      try {
        unlisten();
      } catch {
        // ignore unlisten errors
      }
      unlisten = null;
    }
  };

  const safeClose = (controller) => {
    if (closed) return;
    closed = true;
    cleanup();
    try {
      controller.close();
    } catch {
      // stream already closed
    }
  };

  const cancelBackendStream = async () => {
    try {
      const { invoke } = await getTauriApis();
      await invoke('api_stream_cancel', {
        streamId,
        path,
        sessionId: body?.sessionId ?? body?.session_id ?? null,
        workspaceRoot: body?.workspaceRoot ?? body?.workspace_root ?? null,
      });
    } catch {
      // best-effort cancellation
    }
  };

  const stream = new ReadableStream({
    async start(controller) {
      try {
        const { invoke, listen } = await getTauriApis();

        if (signal?.aborted) {
          safeClose(controller);
          return;
        }

        const eventName = `orion:stream:${streamId}`;
        unlisten = await listen(eventName, (event) => {
          if (closed) return;
          const payload = event?.payload;
          if (
            payload &&
            typeof payload === 'object' &&
            (payload.__sse_close__ === true || payload.type === '__sse_close__')
          ) {
            safeClose(controller);
            return;
          }
          try {
            const line = `data: ${JSON.stringify(payload ?? {})}\n\n`;
            controller.enqueue(encoder.encode(line));
          } catch {
            safeClose(controller);
          }
        });

        if (signal) {
          abortHandler = () => {
            cancelBackendStream();
            safeClose(controller);
          };
          signal.addEventListener('abort', abortHandler, { once: true });
        }

        await invoke('api_stream_start', {
          streamId,
          path,
          body: body ?? {},
        });
      } catch (err) {
        if (!closed) {
          try {
            const errPayload = {
              type: 'error',
              error: err instanceof Error ? err.message : String(err),
            };
            controller.enqueue(encoder.encode(`data: ${JSON.stringify(errPayload)}\n\n`));
          } catch {
            // ignore enqueue failure
          }
          safeClose(controller);
        }
      }
    },
    cancel() {
      if (!closed) {
        closed = true;
        cleanup();
        cancelBackendStream();
      }
    },
  });

  return new Response(stream, {
    status: 200,
    headers: {
      'Content-Type': 'text/event-stream; charset=utf-8',
      'Cache-Control': 'no-cache',
    },
  });
}

function createTauriEventSourceClass(OriginalEventSource) {
  return class TauriEventSource {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSED = 2;

    constructor(url, eventSourceInitDict) {
      const parsed = parseRequestUrl(url);
      if (!parsed || parsed.pathname !== '/api/chat/events') {
        if (typeof OriginalEventSource === 'function') {
          return new OriginalEventSource(url, eventSourceInitDict);
        }
      }

      this.CONNECTING = 0;
      this.OPEN = 1;
      this.CLOSED = 2;
      this.url = parsed ? parsed.toString() : String(url);
      this.withCredentials = Boolean(eventSourceInitDict?.withCredentials);
      this.readyState = 0;
      this.onopen = null;
      this.onmessage = null;
      this.onerror = null;
      this._listeners = new Map();
      this._unlisten = null;
      this._closed = false;

      this._init();
    }

    async _init() {
      try {
        const { listen } = await getTauriApis();
        if (this._closed) return;

        this._unlisten = await listen('orion:sessions_updated', (event) => {
          if (this._closed) return;
          const payload = event?.payload ?? { type: 'sessions_updated' };
          const serialized = typeof payload === 'string' ? payload : JSON.stringify(payload);
          const msgEvent = new MessageEvent('sessions_updated', { data: serialized });

          const namedListeners = this._listeners.get('sessions_updated');
          if (namedListeners && namedListeners.size > 0) {
            for (const fn of namedListeners) {
              try {
                fn.call(this, msgEvent);
              } catch {
                // ignore listener error
              }
            }
          } else {
            const genericEvent = new MessageEvent('message', { data: serialized });
            if (typeof this.onmessage === 'function') {
              try {
                this.onmessage(genericEvent);
              } catch {
                // ignore listener error
              }
            }
            const msgListeners = this._listeners.get('message');
            if (msgListeners) {
              for (const fn of msgListeners) {
                try {
                  fn.call(this, genericEvent);
                } catch {
                  // ignore listener error
                }
              }
            }
          }
        });

        if (this._closed) {
          this._teardown();
          return;
        }

        this.readyState = 1;
        const openEvent = new Event('open');
        if (typeof this.onopen === 'function') {
          this.onopen(openEvent);
        }
        const openListeners = this._listeners.get('open');
        if (openListeners) {
          for (const fn of openListeners) {
            try {
              fn.call(this, openEvent);
            } catch {
              // ignore
            }
          }
        }
      } catch (err) {
        this.readyState = 2;
        if (typeof this.onerror === 'function') {
          this.onerror(err);
        }
      }
    }

    addEventListener(type, listener) {
      if (typeof listener !== 'function') return;
      if (!this._listeners.has(type)) {
        this._listeners.set(type, new Set());
      }
      this._listeners.get(type).add(listener);
    }

    removeEventListener(type, listener) {
      const set = this._listeners.get(type);
      if (set) set.delete(listener);
    }

    dispatchEvent() {
      return true;
    }

    _teardown() {
      if (this._unlisten) {
        try {
          this._unlisten();
        } catch {
          // ignore
        }
        this._unlisten = null;
      }
    }

    close() {
      this._closed = true;
      this.readyState = 2;
      this._teardown();
    }
  };
}

function installTauriApiShim() {
  if (typeof window === 'undefined') return;
  if (!window.__TAURI_INTERNALS__ && !window.__TAURI__) return;
  if (window.__ORION_TAURI_SHIM_INSTALLED__) return;
  window.__ORION_TAURI_SHIM_INSTALLED__ = true;

  const originalFetch = window.fetch.bind(window);
  window.fetch = async function tauriFetch(input, init = {}) {
    const url = parseRequestUrl(input);
    if (!url || !url.pathname.startsWith('/api/')) {
      return originalFetch(input, init);
    }

    const path = url.pathname;
    const method = (
      init?.method ||
      (typeof Request !== 'undefined' && input instanceof Request ? input.method : 'GET')
    ).toUpperCase();
    const query = extractQueryParams(url);
    const body = await parseRequestBody(input, init);

    if (STREAM_ENDPOINTS.has(path)) {
      return createSseResponse(path, body, init?.signal);
    }

    try {
      const { invoke } = await getTauriApis();
      const data = await invoke('api_dispatch', {
        method,
        path,
        query,
        body,
      });

      if (data && typeof data === 'object' && typeof data.__raw_base64__ === 'string') {
        const binStr = atob(data.__raw_base64__);
        const bytes = new Uint8Array(binStr.length);
        for (let i = 0; i < binStr.length; i++) {
          bytes[i] = binStr.charCodeAt(i);
        }
        return new Response(bytes, {
          status: 200,
          headers: { 'Content-Type': data.__content_type__ || 'audio/mpeg' },
        });
      }

      const status =
        data && typeof data === 'object' && typeof data.__http_status__ === 'number'
          ? data.__http_status__
          : 200;

      return new Response(JSON.stringify(data ?? { success: true }), {
        status,
        headers: { 'Content-Type': 'application/json; charset=utf-8' },
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return new Response(JSON.stringify({ success: false, error: message }), {
        status: 500,
        headers: { 'Content-Type': 'application/json; charset=utf-8' },
      });
    }
  };

  const OriginalEventSource = window.EventSource;
  window.EventSource = createTauriEventSourceClass(OriginalEventSource);
}

installTauriApiShim();
