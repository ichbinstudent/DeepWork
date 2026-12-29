import {
  DEFAULT_MAX_DYNAMIC_RULES,
  buildBlockPageUrl,
  buildDynamicRules,
  evaluateNavigation,
  resolveBlockContext,
} from "./rules.js";
import {
  IDLE_POLL_INTERVAL_MS,
  coachBadgeForState,
  computePollIntervalMs,
  parseTabTelemetry,
  shouldInjectBrowserOverlay,
} from "./coach.js";

const api = globalThis.browser ?? globalThis.chrome;
const NATIVE_HOST = "io.github.ichbinstudent.deepwork";
const HEARTBEAT_ALARM = "deepwork-heartbeat";
// Daemon heartbeat TTL is 20s; poll every 10s when idle, faster during active
// Focus Coach sessions (2s, or 500ms while a Stage 2 modal is open so tab
// close commands execute almost immediately).
const POLL_INTERVAL_MS = IDLE_POLL_INTERVAL_MS;
const TAB_UPDATE_DEBOUNCE_MS = 400;
// The service is back within seconds when it restarts. After this long without
// it, forget the blocks: nothing would tell when they end.
const STATE_TTL_MS = 60_000;
// How long a page counts as just opened. A bit more than the time between two polls.
const JUST_OPENED_MS = 15_000;
// The service takes up to a second to work out what a new block means.
const ASK_AGAIN_MS = 1_500;

let nativePort = null;
let connected = false;
let lastError = null;
let lastSyncAt = 0;
let currentState = null;
let currentCoachState = null;
let activePollIntervalMs = POLL_INTERVAL_MS;
let tabUpdateDebounce = null;
let lastOverlayKey = null;
const inFlightCloseCommands = new Set();
// Pages just opened that weren't blocked as far as we knew, by tab. A block may have started since the
// app last said what is blocked, and then the browser's own message is there instead of ours.
const opened = new Map();
let awaitingState = false;
let askAgainTimer = null;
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
  awaitingState = sendNative({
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

function syncPollInterval() {
  const desired = computePollIntervalMs(currentCoachState);
  if (desired === activePollIntervalMs && pollTimer !== null) {
    return;
  }
  activePollIntervalMs = desired;
  if (pollTimer !== null) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
  pollTimer = setInterval(poll, activePollIntervalMs);
}

function updateCoachBadge(coachState) {
  const badge = coachBadgeForState(coachState);
  try {
    api.action?.setBadgeText?.({ text: badge.text });
    if (badge.color) {
      api.action?.setBadgeBackgroundColor?.({ color: badge.color });
    }
  } catch {
    // Ignore if action badge API is unavailable in tests or browser context.
  }
}

function executePendingCloseTabs(coachState) {
  const commands = Array.isArray(coachState?.pending_close_tabs)
    ? coachState.pending_close_tabs
    : [];
  for (const cmd of commands) {
    if (!cmd || !cmd.command_id || typeof cmd.tab_id !== "number") {
      continue;
    }
    if (inFlightCloseCommands.has(cmd.command_id)) {
      continue;
    }
    inFlightCloseCommands.add(cmd.command_id);
    const ack = () => {
      sendNative({
        cmd: "coach_ack_close",
        command_id: cmd.command_id,
        browser: BROWSER,
        version: EXTENSION_VERSION,
      });
      inFlightCloseCommands.delete(cmd.command_id);
    };
    if (typeof api.tabs?.remove === "function") {
      try {
        Promise.resolve(api.tabs.remove(cmd.tab_id)).then(ack, ack);
      } catch {
        ack();
      }
    } else {
      ack();
    }
  }
}

function syncCoachOverlay(coachState) {
  const intervention = coachState?.pending_intervention || null;
  if (!shouldInjectBrowserOverlay(BROWSER, intervention)) {
    if (lastOverlayKey !== null) {
      const prevTabId = lastOverlayKey.tabId;
      lastOverlayKey = null;
      if (typeof prevTabId === "number" && typeof api.tabs?.sendMessage === "function") {
        try {
          Promise.resolve(
            api.tabs.sendMessage(prevTabId, { type: "deepwork_coach_hide_overlay" }),
          ).catch(() => {});
        } catch {
          // Ignore tabs that closed.
        }
      }
    }
    return;
  }

  if (
    lastOverlayKey &&
    lastOverlayKey.id === intervention.id &&
    lastOverlayKey.tabId === intervention.tab_id
  ) {
    return;
  }
  lastOverlayKey = { id: intervention.id, tabId: intervention.tab_id };

  const tabId = intervention.tab_id;
  const show = () => {
    if (typeof api.tabs?.sendMessage === "function") {
      try {
        Promise.resolve(
          api.tabs.sendMessage(tabId, {
            type: "deepwork_coach_show_overlay",
            intervention,
          }),
        ).catch(() => {});
      } catch {
        // Ignore tabs where content script cannot run.
      }
    }
  };

  if (typeof api.scripting?.executeScript === "function") {
    try {
      Promise.resolve(
        api.scripting.executeScript({
          target: { tabId },
          files: ["src/coach_overlay.js"],
        }),
      )
        .then(show)
        .catch(() => {});
    } catch {
      // Ignore privileged pages (`about:*`, etc.).
    }
  } else {
    show();
  }
}

function applyCoachState(coachState) {
  currentCoachState = coachState && coachState.active ? coachState : null;
  updateCoachBadge(currentCoachState);
  syncPollInterval();
  executePendingCloseTabs(currentCoachState);
  syncCoachOverlay(currentCoachState);
}

function reportActiveTabTelemetry(tab, eventKind) {
  if (!currentCoachState?.active) {
    return;
  }
  const payload = parseTabTelemetry(tab, BROWSER, EXTENSION_VERSION, eventKind);
  if (!payload) {
    return;
  }
  sendNative(payload);
}

function queryAndReportActiveTab(eventKind) {
  if (!currentCoachState?.active || typeof api.tabs?.query !== "function") {
    return;
  }
  try {
    Promise.resolve(api.tabs.query({ active: true, lastFocusedWindow: true }))
      .then((tabs) => {
        if (Array.isArray(tabs) && tabs[0]) {
          reportActiveTabTelemetry(tabs[0], eventKind);
        }
      })
      .catch(() => {});
  } catch {
    // Ignore if tabs API is unavailable.
  }
}

// The service soon forgets a tab, because it can't tell whether the page is
// still open. Someone who stays on one page causes no tab events, so repeat it.
// Not while another app is in front: the page isn't what they look at then.
async function reportFrontTab() {
  if (!currentCoachState?.active || typeof api.windows?.getLastFocused !== "function") {
    return;
  }
  try {
    const front = await api.windows.getLastFocused();
    if (front?.focused) {
      queryAndReportActiveTab("activated");
    }
  } catch {
    // Ignore: no window is open.
  }
}

function poll() {
  requestState();
  reportFrontTab();
}

function forgetState() {
  currentState = null;
  currentCoachState = null;
  lastOverlayKey = null;
  inFlightCloseCommands.clear();
  updateCoachBadge(null);
  syncPollInterval();
  awaitingState = false;
  opened.clear();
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
      awaitingState = false;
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
        const wasCoachActive = Boolean(currentCoachState?.active);
        currentState = msg.data;
        const stateChanged =
          prevGeneration !== currentState.plan_generation ||
          prevActive !== Boolean(currentState.active);
        applyCoachState(currentState.coach || null);
        if (!wasCoachActive && currentCoachState?.active) {
          queryAndReportActiveTab("activated");
        }
        replaceOpenedPages(prevActive === null);
        syncDynamicRules(currentState).catch((err) => {
          lastError = String(err?.message || err);
          needsWebNavigationFallback = Boolean(currentState?.active);
        });
        if (stateChanged) {
          notifyBlockTabs();
        }
      } else if (
        msg.data &&
        typeof msg.data === "object" &&
        "session_id" in msg.data &&
        "pending_close_tabs" in msg.data
      ) {
        // Immediate `CoachExtensionState` returned from `coach_tab_event` / `coach_action`.
        applyCoachState(msg.data);
      }
    });
    port.onDisconnect.addListener(() => {
      // Firefox puts the error on the port.
      const err = port.error?.message || api.runtime.lastError?.message;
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
    pollTimer = setInterval(poll, activePollIntervalMs);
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
    poll();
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
  if (replacePage(details)) {
    opened.delete(details.tabId);
  } else if (nativePort) {
    opened.set(details.tabId, { details, at: Date.now() });
    // Without waiting for the next poll.
    if (currentState && /^https?:/.test(details.url)) {
      if (!awaitingState) {
        requestState();
      }
      clearTimeout(askAgainTimer);
      askAgainTimer = setTimeout(requestState, ASK_AGAIN_MS);
    }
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
  opened.delete(tabId);
  if (lastOverlayKey?.tabId === tabId) {
    lastOverlayKey = null;
  }
});

// Privacy-strict tab tracking: only reports active tab domain/title while a
// Focus Coach session is actively running.
api.tabs?.onActivated?.addListener((activeInfo) => {
  if (!currentCoachState?.active || typeof activeInfo?.tabId !== "number") {
    return;
  }
  if (typeof api.tabs?.get === "function") {
    try {
      Promise.resolve(api.tabs.get(activeInfo.tabId))
        .then((tab) => reportActiveTabTelemetry(tab, "activated"))
        .catch(() => {});
    } catch {
      // Ignore closed tabs.
    }
  } else {
    queryAndReportActiveTab("activated");
  }
});

api.tabs?.onUpdated?.addListener((tabId, changeInfo, tab) => {
  if (!currentCoachState?.active || !tab?.active) {
    return;
  }
  if (!changeInfo || (!changeInfo.url && !changeInfo.title)) {
    return;
  }
  if (tabUpdateDebounce !== null) {
    clearTimeout(tabUpdateDebounce);
  }
  tabUpdateDebounce = setTimeout(() => {
    tabUpdateDebounce = null;
    reportActiveTabTelemetry({ ...tab, id: tabId }, "updated");
  }, TAB_UPDATE_DEBOUNCE_MS);
});

api.windows?.onFocusChanged?.addListener((windowId) => {
  if (!currentCoachState?.active || windowId === -1) {
    return;
  }
  queryAndReportActiveTab("window_focus");
});

// `isFirst`: the app has said for the first time what is blocked. How long ago a page was opened doesn't
// matter then.
function replaceOpenedPages(isFirst) {
  for (const [tabId, { details, at }] of opened) {
    const isOld = Date.now() - at > JUST_OPENED_MS;
    const isReplaced = (isFirst || !isOld) && replacePage(details);
    if (isReplaced || isOld) {
      opened.delete(tabId);
    }
  }
}

// Shows DeepWork's page in place of this one if it's blocked. Returns whether it is.
function replacePage(details) {
  if (!currentState?.active) {
    return false;
  }
  const decision = evaluateNavigation(details.url, currentState);
  if (!decision.blocked) {
    return false;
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
  return true;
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
  if (msg.type === "report_block_rendered") {
    reportBlockRendered(msg.host);
    sendResponse({ ok: true });
    return false;
  }
  if (msg.type === "coach_overlay_action" && msg.intervention_id && msg.action) {
    lastOverlayKey = null;
    sendNative({
      cmd: "coach_action",
      intervention_id: msg.intervention_id,
      action: msg.action,
      browser: BROWSER,
      version: EXTENSION_VERSION,
    });
    // Close the parked tab immediately when triggered directly from the Firefox overlay.
    if (
      msg.action?.action === "park_and_close" &&
      typeof msg.tab_id === "number" &&
      typeof api.tabs?.remove === "function"
    ) {
      try {
        Promise.resolve(api.tabs.remove(msg.tab_id)).catch(() => {});
      } catch {
        // Ignore if already closed.
      }
    }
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
