import assert from "node:assert/strict";
import test from "node:test";

import {
  COACH_ACTIVE_POLL_INTERVAL_MS,
  COACH_INTERVENTION_POLL_INTERVAL_MS,
  IDLE_POLL_INTERVAL_MS,
  coachBadgeForState,
  computePollIntervalMs,
  parseTabTelemetry,
  sanitizeTabUrl,
  shouldInjectBrowserOverlay,
} from "../src/coach.js";

test("parseTabTelemetry filters non-HTTP schemes, strips credentials, and normalizes domain", () => {
  assert.equal(parseTabTelemetry({ id: 1, url: "chrome://settings", title: "Settings" }, "chrome", "0.5.0"), null);
  assert.equal(parseTabTelemetry({ id: 2, url: "about:blank", title: "" }, "firefox", "0.5.0"), null);
  assert.equal(parseTabTelemetry({ id: 3, url: "file:///etc/hosts", title: "hosts" }, "chrome", "0.5.0"), null);

  const ev = parseTabTelemetry(
    {
      id: 42,
      url: "https://user:secret@WWW.YouTube.com/watch?v=123",
      title: "  Rust\tTalk\n2026  ",
    },
    "chrome",
    "0.5.0",
    "activated",
  );
  assert.deepEqual(ev, {
    cmd: "coach_tab_event",
    tab_id: 42,
    domain: "youtube.com",
    url: "https://www.youtube.com/watch?v=123",
    title: "Rust Talk 2026",
    browser: "chrome",
    version: "0.5.0",
    event_kind: "activated",
  });
  assert.equal(sanitizeTabUrl("javascript:alert(1)"), null);
});

test("computePollIntervalMs speeds up during active Coach sessions and Stage 2 prompts", () => {
  assert.equal(computePollIntervalMs(null), IDLE_POLL_INTERVAL_MS);
  assert.equal(computePollIntervalMs({ active: false }), IDLE_POLL_INTERVAL_MS);
  assert.equal(
    computePollIntervalMs({ active: true, pending_intervention: null }),
    COACH_ACTIVE_POLL_INTERVAL_MS,
  );
  assert.equal(
    computePollIntervalMs({ active: true, pending_intervention: { id: "frc-1" } }),
    COACH_INTERVENTION_POLL_INTERVAL_MS,
  );
});

test("shouldInjectBrowserOverlay is restricted to Firefox in-page nudges", () => {
  const nudge = { id: "frc-1", tab_id: 10, in_browser_overlay: true };
  assert.equal(shouldInjectBrowserOverlay("firefox", nudge), true);
  assert.equal(shouldInjectBrowserOverlay("chrome", nudge), false);
  assert.equal(shouldInjectBrowserOverlay("edge", nudge), false);
  assert.equal(shouldInjectBrowserOverlay("firefox", { ...nudge, in_browser_overlay: false }), false);
});

test("coachBadgeForState highlights ambient warnings only", () => {
  assert.deepEqual(coachBadgeForState(null), { text: "", color: null });
  assert.deepEqual(coachBadgeForState({ active: true, visual_state: "focused" }), {
    text: "",
    color: null,
  });
  assert.deepEqual(coachBadgeForState({ active: true, visual_state: "ambient_drift" }), {
    text: "!",
    color: "#f5a623",
  });
  assert.deepEqual(coachBadgeForState({ active: true, visual_state: "high_switching" }), {
    text: "!",
    color: "#f5a623",
  });
});

test("background script reports tab events only while Coach is active and closes parked tabs immediately", async () => {
  const listeners = {};
  const event = (name) => ({ addListener: (f) => (listeners[name] = f) });
  const sent = [];
  const removedTabs = [];
  const intervals = [];
  let poll = null;
  let browserInFront = true;
  const badges = [];
  const prevChrome = globalThis.chrome;
  const prevBrowser = globalThis.browser;
  const { setInterval, clearInterval } = globalThis;

  let nextTimerId = 1;
  globalThis.setInterval = (fn, ms) => {
    const id = nextTimerId++;
    poll = fn;
    intervals.push(ms);
    return id;
  };
  globalThis.clearInterval = () => {};
  delete globalThis.browser;

  globalThis.chrome = {
    runtime: {
      getURL: (path) => `chrome-extension://id/${path}`,
      getManifest: () => ({ version: "0.5.0" }),
      connectNative: () => ({
        onMessage: event("native"),
        onDisconnect: event("disconnect"),
        postMessage: (msg) => sent.push(msg),
      }),
      onMessage: event("message"),
    },
    action: {
      setBadgeText: (v) => badges.push(v.text),
      setBadgeBackgroundColor: () => {},
    },
    webNavigation: {
      onBeforeNavigate: event("navigate"),
      onCompleted: event("completed"),
    },
    tabs: {
      onActivated: event("tabActivated"),
      onUpdated: event("tabUpdated"),
      onRemoved: event("tabRemoved"),
      get: async (id) => ({
        id,
        active: true,
        url: "https://www.reddit.com/r/all",
        title: "Reddit",
      }),
      query: async () => [
        { id: 77, active: true, url: "https://www.reddit.com/r/all", title: "Reddit" },
      ],
      remove: async (id) => {
        removedTabs.push(id);
      },
      update: async () => {},
    },
    windows: {
      onFocusChanged: event("windowFocus"),
      getLastFocused: async () => ({ id: 1, focused: browserInFront }),
    },
  };

  try {
    await import(`../src/background.js?coach-test=${Date.now()}`);
    sent.length = 0;

    // Inactive Coach: tab activation must NOT send browsing telemetry.
    listeners.tabActivated({ tabId: 77 });
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(sent.length, 0);

    // Coach becomes active with a pending Stage 2 desktop nudge -> fast 500ms polling + badge.
    listeners.native({
      ok: true,
      data: {
        now: 1000,
        active: false,
        plan_generation: 1,
        coach: {
          active: true,
          session_id: "coach-1",
          intent: "Thesis Exposé",
          visual_state: "friction",
          pending_intervention: {
            id: "frc-1",
            tab_id: 77,
            in_browser_overlay: false,
          },
          pending_close_tabs: [],
        },
      },
    });
    await new Promise((r) => setTimeout(r, 0));
    assert.ok(intervals.includes(COACH_INTERVENTION_POLL_INTERVAL_MS));
    assert.equal(badges.at(-1), "!");
    assert.ok(sent.some((m) => m.cmd === "coach_tab_event" && m.domain === "reddit.com"));

    // User clicks "Park & close" in Chromium Desktop Modal -> daemon queues tab close.
    sent.length = 0;
    listeners.native({
      ok: true,
      data: {
        now: 1001,
        active: false,
        plan_generation: 1,
        coach: {
          active: true,
          session_id: "coach-1",
          intent: "Thesis Exposé",
          visual_state: "focused",
          pending_intervention: null,
          pending_close_tabs: [
            { command_id: "close-42", browser: "Chrome", tab_id: 77, domain: "reddit.com" },
          ],
        },
      },
    });
    await new Promise((r) => setTimeout(r, 0));
    assert.deepEqual(removedTabs, [77]);
    assert.ok(sent.some((m) => m.cmd === "coach_ack_close" && m.command_id === "close-42"));

    // Someone reads one page for minutes: no tab event, but every poll repeats the page.
    for (let i = 0; i < 3; i++) {
      sent.length = 0;
      poll();
      await new Promise((r) => setTimeout(r, 0));
      assert.deepEqual(
        sent.map((m) => [m.cmd, m.domain]),
        [
          ["get_state", undefined],
          ["coach_tab_event", "reddit.com"],
        ],
      );
    }

    // Another app is in front: the open page isn't what they look at.
    browserInFront = false;
    sent.length = 0;
    poll();
    await new Promise((r) => setTimeout(r, 0));
    assert.deepEqual(sent.map((m) => m.cmd), ["get_state"]);
  } finally {
    globalThis.setInterval = setInterval;
    globalThis.clearInterval = clearInterval;
    globalThis.chrome = prevChrome;
    globalThis.browser = prevBrowser;
  }
});
