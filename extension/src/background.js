import {
  DEFAULT_MAX_DYNAMIC_RULES,
  buildBlockPageUrl,
  buildDynamicRules,
  evaluateNavigation,
  resolveBlockContext,
} from "./rules.js";

const api = globalThis.browser ?? globalThis.chrome;
const NATIVE_HOST = "io.github.ichbinstudent.deepwork";
const HEARTBEAT_ALARM = "deepwork-heartbeat";
// Daemon heartbeat TTL is 20s; poll every 10s (and via alarm every 1 min as a
// service-worker wake safety net; Chrome 120+ allows periodInMinutes >= 0.5).
const POLL_INTERVAL_MS = 10_000;
// The service is back within seconds when it restarts. After this long without
// it, forget the blocks: nothing would tell when they end.
const STATE_TTL_MS = 60_000;

let nativePort = null;
let connected = false;
let lastError = null;
let lastSyncAt = 0;
let currentState = null;
// Pages opened before the app has said what is blocked, by tab.
const early = new Map();
// Latest blocked navigation (`{ host, url, timestamp }`), keyed by `tabId`.
const blockedTabs = new Map();
let appliedGeneration = null;
let needsWebNavigationFallback = false;
let dnrRuleCount = 0;
let dnrOverflow = false;
let pollTimer = null;
let reconnectTimer = null;
let reconnectDelayMs = 2_000;

// DeepWork's setup guide waits for the browser it is about, so tell them apart.
function detectBrowser() {
  try {
    const base = api.runtime.getURL("");
    if (base.startsWith("moz-extension://")) {
      return "firefox";
    }
  } catch {
    // Ignore and fall back to userAgent check.
  }
  if (typeof navigator !== "undefined" && /firefox/i.test(navigator.userAgent || "")) {
    return "firefox";
  }
  const brands = (globalThis.navigator?.userAgentData?.brands ?? []).map((b) => b.brand);
  if (brands.includes("Microsoft Edge")) {
    return "edge";
  }
  if (brands.includes("Brave")) {
    return "brave";
  }
  return brands.includes("Google Chrome") ? "chrome" : "chromium";
}

function extensionVersion() {
  try {
    return api.runtime.getManifest()?.version || "0.1.0";
  } catch {
    return "0.1.0";
  }
}

const BROWSER = detectBrowser();
const EXTENSION_VERSION = extensionVersion();

function blockPageBaseUrl() {
  return api.runtime.getURL("block.html");
}

function isBlockPageUrl(url) {
  return typeof url === "string" && url.startsWith(blockPageBaseUrl());
}

function notifyBlockTabs() {
  const payload = {
    type: "block_state_changed",
    active: Boolean(currentState?.active),
    plan_generation: currentState?.plan_generation ?? null,
    connected,
    now: currentState?.now || Date.now() / 1000,
  };

  if (typeof api.tabs?.query === "function" && typeof api.tabs?.sendMessage === "function") {
    try {
      Promise.resolve(api.tabs.query({ url: `${blockPageBaseUrl()}*` }))
        .then((tabs) => {
          if (!Array.isArray(tabs)) {
            return;
          }
          for (const tab of tabs) {
            if (typeof tab?.id === "number") {
              try {
                Promise.resolve(api.tabs.sendMessage(tab.id, payload)).catch(() => {});
              } catch {
                // Ignore tabs that closed or navigated away.
              }
            }
          }
        })
        .catch(() => {});
    } catch {
      // Ignore if tabs query is unavailable in the current context.
    }
    return;
  }

  if (typeof api.runtime?.sendMessage === "function") {
    try {
      Promise.resolve(api.runtime.sendMessage(payload)).catch(() => {});
    } catch {
      // Ignore if no extension views are listening.
    }
  }
}

function getDynamicRuleQuota() {
  const max = api.declarativeNetRequest?.MAX_NUMBER_OF_DYNAMIC_AND_SESSION_RULES;
  if (typeof max === "number" && max > 0) {
    // Leave headroom for browser-internal overhead.
    return Math.max(100, Math.min(max - 50, DEFAULT_MAX_DYNAMIC_RULES));
  }
  return DEFAULT_MAX_DYNAMIC_RULES;
}

async function clearDynamicRules() {
  if (!api.declarativeNetRequest?.getDynamicRules) {
    return;
  }
  const existing = await api.declarativeNetRequest.getDynamicRules();
  const removeRuleIds = existing.map((r) => r.id);
  if (removeRuleIds.length > 0) {
    await api.declarativeNetRequest.updateDynamicRules({ removeRuleIds });
  }
  dnrRuleCount = 0;
  dnrOverflow = false;
  needsWebNavigationFallback = false;
  appliedGeneration = null;
}

async function syncDynamicRules(state) {
  // Only Firefox has the rules. They need access to all websites; in Chromium,
  // the policy already blocks the site and replacePage() is enough.
  if (!api.declarativeNetRequest?.updateDynamicRules) {
    return;
  }

  if (!state || !state.active) {
    if (appliedGeneration !== null || dnrRuleCount > 0) {
      await clearDynamicRules();
    }
    appliedGeneration = state ? state.plan_generation : null;
    return;
  }

  if (appliedGeneration === state.plan_generation && dnrRuleCount > 0) {
    return;
  }

  const quota = getDynamicRuleQuota();
  const built = buildDynamicRules(state, blockPageBaseUrl(), quota);
  const existing = await api.declarativeNetRequest.getDynamicRules();
  const removeRuleIds = existing.map((r) => r.id);

  await api.declarativeNetRequest.updateDynamicRules({
    removeRuleIds,
    addRules: built.rules,
  });

  dnrRuleCount = built.rules.length;
  dnrOverflow = built.overflow;
  needsWebNavigationFallback = built.needsWebNavigationFallback;
  appliedGeneration = state.plan_generation;
}

function sendNative(msg) {
  if (!nativePort) {
    connectNative();
  }
  if (!nativePort) {
    return false;
  }
  try {
    nativePort.postMessage(msg);
    return true;
  } catch (err) {
    lastError = String(err?.message || err);
    handleDisconnect();
    return false;
  }
}

function requestState() {
  sendNative({
    cmd: "get_state",
    browser: BROWSER,
    version: EXTENSION_VERSION,
  });
}

function reportBlockRendered(host) {
  if (!host) {
    return;
  }
  sendNative({
    cmd: "block_rendered",
    host,
    browser: BROWSER,
    version: EXTENSION_VERSION,
  });
}

function scheduleReconnect() {
  if (reconnectTimer !== null) {
    return;
  }
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connectNative();
    requestState();
  }, reconnectDelayMs);
  reconnectDelayMs = Math.min(reconnectDelayMs * 2, 30_000);
}

function forgetState() {
  currentState = null;
  early.clear();
  clearDynamicRules().catch(() => {});
}

function handleDisconnect() {
  nativePort = null;
  connected = false;
  forgetState();
  scheduleReconnect();
}

function connectNative() {
  if (nativePort) {
    return;
  }
  try {
    const port = api.runtime.connectNative(NATIVE_HOST);
    nativePort = port;
    port.onMessage.addListener((msg) => {
      if (!msg || typeof msg !== "object") {
        return;
      }
      if (msg.ok === false) {
        // The native host runs, but the service doesn't answer it.
        lastError = msg.error || "The DeepWork service returned an error";
        connected = false;
        if (Date.now() - lastSyncAt > STATE_TTL_MS) {
          forgetState();
        }
        return;
      }
      connected = true;
      lastError = null;
      reconnectDelayMs = 2_000;
      lastSyncAt = Date.now();

      // `get_state` replies carry `data` with `plan_generation` and `active`.
      if (msg.data && typeof msg.data === "object" && "plan_generation" in msg.data) {
        const prevGeneration = currentState?.plan_generation;
        const prevActive = currentState ? Boolean(currentState.active) : null;
        currentState = msg.data;
        const stateChanged =
          prevGeneration !== currentState.plan_generation ||
          prevActive !== Boolean(currentState.active);
        early.forEach(replacePage);
        early.clear();
        syncDynamicRules(currentState).catch((err) => {
          lastError = String(err?.message || err);
          needsWebNavigationFallback = Boolean(currentState?.active);
        });
        if (stateChanged) {
          notifyBlockTabs();
        }
      }
    });
    port.onDisconnect.addListener(() => {
      const err = api.runtime.lastError?.message;
      if (err) {
        lastError = err;
      }
      handleDisconnect();
    });
  } catch (err) {
    lastError = String(err?.message || err);
    handleDisconnect();
  }
}

function startPolling() {
  if (pollTimer === null) {
    pollTimer = setInterval(() => {
      requestState();
    }, POLL_INTERVAL_MS);
  }
  try {
    api.alarms?.create(HEARTBEAT_ALARM, { periodInMinutes: 0.5 });
  } catch {
    // Older browsers reject < 1 minute alarms; fall back to 1 minute.
    try {
      api.alarms?.create(HEARTBEAT_ALARM, { periodInMinutes: 1 });
    } catch {
      // Ignore if alarms API is unavailable.
    }
  }
}

api.alarms?.onAlarm.addListener((alarm) => {
  if (alarm?.name === HEARTBEAT_ALARM) {
    requestState();
  }
});

// Replace every blocked top-level page. The browser's own policy stays on, and
// its error page would win over the redirect rules. This also covers what the
// rules can't (quota overflow, several allowlists, wildcard hosts).
api.webNavigation?.onBeforeNavigate.addListener((details) => {
  if (!details || details.frameId !== 0 || !details.url) {
    return;
  }
  // A page preloaded while typing isn't in the tab yet.
  if (details.documentLifecycle === "prerender") {
    return;
  }
  if (currentState) {
    replacePage(details);
  } else if (nativePort) {
    early.set(details.tabId, details);
  }
});

api.webNavigation?.onCompleted?.addListener((details) => {
  if (!details || details.frameId !== 0 || typeof details.tabId !== "number") {
    return;
  }
  if (!isBlockPageUrl(details.url)) {
    blockedTabs.delete(details.tabId);
  }
});

api.tabs?.onRemoved?.addListener((tabId) => {
  blockedTabs.delete(tabId);
  early.delete(tabId);
});

function replacePage(details) {
  if (!currentState.active) {
    return;
  }
  const decision = evaluateNavigation(details.url, currentState);
  if (!decision.blocked) {
    return;
  }

  if (typeof details.tabId === "number" && details.tabId >= 0) {
    blockedTabs.set(details.tabId, {
      host: decision.host,
      url: details.url,
      timestamp: Date.now(),
    });
  }

  // Always notify the daemon so duplicate desktop notifications are suppressed.
  reportBlockRendered(decision.host);

  if (typeof details.tabId === "number" && details.tabId >= 0) {
    const targetUrl =
      decision.redirectUrl || buildBlockPageUrl(blockPageBaseUrl(), decision.host, decision.meta);
    api.tabs?.update(details.tabId, { url: targetUrl }).catch?.(() => {});
  }
}

function reconnectNow() {
  if (reconnectTimer !== null) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  reconnectDelayMs = 2_000;
  if (nativePort) {
    try {
      nativePort.disconnect();
    } catch {
      // Ignore disconnect errors on stale ports.
    }
    nativePort = null;
  }
  connected = false;
  connectNative();
  requestState();
}

api.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (!msg || typeof msg !== "object") {
    return false;
  }
  if (msg.type === "get_status") {
    sendResponse({
      connected,
      browser: BROWSER,
      version: EXTENSION_VERSION,
      extensionId: api.runtime.id || "",
      active: Boolean(currentState?.active),
      blockedRuleCount: currentState?.blocked_rules?.length || 0,
      allowlistCount: currentState?.allowlists?.length || 0,
      dnrRuleCount,
      dnrOverflow,
      needsWebNavigationFallback,
      lastSyncAt,
      lastError,
    });
    return false;
  }
  if (msg.type === "retry_connection") {
    reconnectNow();
    sendResponse({
      ok: true,
      connected,
      lastError,
    });
    return false;
  }
  if (msg.type === "report_block_rendered") {
    reportBlockRendered(msg.host);
    sendResponse({ ok: true });
    return false;
  }
  if (msg.type === "get_block_context") {
    const tabId = typeof sender?.tab?.id === "number" ? sender.tab.id : null;
    const tracked = tabId !== null ? blockedTabs.get(tabId) || null : null;
    sendResponse(
      resolveBlockContext({
        requestedHost: typeof msg.host === "string" ? msg.host : "",
        tracked,
        state: currentState,
        connected,
        now: currentState?.now || Date.now() / 1000,
      }),
    );
    return false;
  }
  return false;
});

api.runtime.onInstalled?.addListener(() => {
  connectNative();
  requestState();
  startPolling();
});

api.runtime.onStartup?.addListener(() => {
  connectNative();
  requestState();
  startPolling();
});

connectNative();
requestState();
startPolling();
