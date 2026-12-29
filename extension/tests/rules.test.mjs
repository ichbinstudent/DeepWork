import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  buildBlockPageUrl,
  buildDynamicRules,
  evaluateNavigation,
  formatCountdown,
  formatEnd,
  formatTime,
  isKnownHost,
  normalizeHost,
  parseBlockPageParams,
  parseRule,
  resolveBlockContext,
  resolveSafeRedirect,
  resolveSafeTargetUrl,
  sanitizeHostDisplay,
} from "../src/rules.js";

import {
  createCountdownController,
  formatBlockStatusAnnouncement,
  formatPopupStatusAnnouncement,
} from "../src/countdown.js";

import { describeProblem } from "../src/problem.js";

const BLOCK_PAGE_BASE = "chrome-extension://abcdefghijklmnop/block.html";

test("normalizeHost and sanitizeHostDisplay clean hostnames", () => {
  assert.equal(normalizeHost("  WWW.Reddit.COM. "), "www.reddit.com");
  assert.equal(normalizeHost("[::1]"), "::1");
  assert.equal(sanitizeHostDisplay("Reddit.COM."), "reddit.com");
  assert.equal(sanitizeHostDisplay("<script>alert(1)</script>"), "scriptalert1script");
  assert.equal(sanitizeHostDisplay("!!!"), "this site");
  assert.equal(sanitizeHostDisplay("this site"), "this site");
  assert.equal(
    parseBlockPageParams(new URL(buildBlockPageUrl(BLOCK_PAGE_BASE, "", null)).search).host,
    "this site",
  );
});

test("parseRule handles domains, wildcards, schemes, and paths", () => {
  assert.deepEqual(parseRule("reddit.com"), {
    raw: "reddit.com",
    host: "reddit.com",
    path: "",
    hasWildcardHost: false,
  });
  assert.deepEqual(parseRule("*.youtube.com/shorts"), {
    raw: "*.youtube.com/shorts",
    host: "youtube.com",
    path: "/shorts",
    hasWildcardHost: false,
  });
  assert.deepEqual(parseRule("https://example.com/"), {
    raw: "https://example.com/",
    host: "example.com",
    path: "",
    hasWildcardHost: false,
  });
});

test("evaluateNavigation blocks HTTPS/HTTP domains, subdomains, and respects path exceptions", () => {
  const state = {
    now: 1000,
    active: true,
    plan_generation: 3,
    blocked_rules: ["reddit.com", "youtube.com/shorts"],
    exceptions: ["reddit.com/r/rust"],
    allowlists: [],
    domain_meta: {
      "reddit.com": {
        block_id: "b1",
        block_name: "Deep Work",
        unblock_at: 4600,
        break_available: true,
        message: "Finish the report first",
        redirect_url: null,
      },
    },
    rule_meta: {
      "youtube.com/shorts": {
        block_id: "b1",
        block_name: "Deep Work",
        unblock_at: 4600,
        break_available: false,
        message: null,
        redirect_url: null,
      },
    },
  };

  // Blocked HTTPS domain & subdomain.
  const r1 = evaluateNavigation("https://www.reddit.com/r/all", state);
  assert.equal(r1.blocked, true);
  assert.equal(r1.host, "www.reddit.com");
  assert.equal(r1.meta.block_name, "Deep Work");
  assert.equal(r1.meta.message, "Finish the report first");
  assert.equal(r1.redirectUrl, null);

  // Path exception allows matching path and sub-paths.
  assert.equal(evaluateNavigation("https://reddit.com/r/rust", state).blocked, false);
  assert.equal(evaluateNavigation("https://old.reddit.com/r/rust/comments/123", state).blocked, false);

  // Path-only block blocks /shorts but allows normal videos.
  assert.equal(evaluateNavigation("https://youtube.com/shorts/abc", state).blocked, true);
  assert.equal(evaluateNavigation("https://youtube.com/watch?v=123", state).blocked, false);

  // Non-HTTP(S) schemes are never intercepted.
  assert.equal(evaluateNavigation("chrome://settings", state).blocked, false);
  assert.equal(evaluateNavigation("about:blank", state).blocked, false);
});

test("evaluateNavigation enforces narrower child block over parent exception", () => {
  const state = {
    now: 1000,
    active: true,
    plan_generation: 4,
    blocked_rules: ["reddit.com", "reddit.com/r/rust/memes"],
    exceptions: ["reddit.com/r/rust"],
    allowlists: [],
    domain_meta: {},
    rule_meta: {},
  };

  assert.equal(evaluateNavigation("https://reddit.com/r/rust/new", state).blocked, false);
  assert.equal(evaluateNavigation("https://reddit.com/r/rust/memes/top", state).blocked, true);
});

test("evaluateNavigation enforces fail-closed intersection across multiple allowlists", () => {
  const state = {
    now: 1000,
    active: true,
    plan_generation: 5,
    blocked_rules: [],
    exceptions: [],
    allowlists: [
      {
        block_id: "al1",
        rules: ["docs.rs", "rust-lang.org"],
        meta: { block_id: "al1", block_name: "Docs Only", break_available: false },
      },
      {
        block_id: "al2",
        rules: ["docs.rs"],
        meta: { block_id: "al2", block_name: "Strict Docs", break_available: true },
      },
    ],
    domain_meta: {},
    rule_meta: {},
  };

  assert.equal(evaluateNavigation("https://docs.rs/tokio", state).blocked, false);

  const blockedBySecond = evaluateNavigation("https://rust-lang.org/learn", state);
  assert.equal(blockedBySecond.blocked, true);
  assert.equal(blockedBySecond.meta.block_name, "Strict Docs");

  const blockedByFirst = evaluateNavigation("https://news.ycombinator.com/", state);
  assert.equal(blockedByFirst.blocked, true);
  assert.equal(blockedByFirst.meta.block_name, "Docs Only");
});

test("blocks that allow only some websites leave this computer alone", () => {
  const state = {
    now: 1000,
    active: true,
    plan_generation: 6,
    blocked_rules: [],
    exceptions: [],
    allowlists: [{ block_id: "al1", rules: ["docs.rs"], meta: { block_name: "Docs Only" } }],
    domain_meta: {},
    rule_meta: {},
  };
  const local = buildDynamicRules(state, BLOCK_PAGE_BASE, 100).rules.find(
    (r) => r.action.type === "allow" && r.condition.regexFilter,
  );
  const regex = new RegExp(local.condition.regexFilter, "i");

  for (const url of [
    "http://localhost/",
    "http://localhost:3000/a?b",
    "https://app.localhost:8443/",
    "http://127.0.0.1:8000/",
    "http://[::1]:5173/",
  ]) {
    assert.equal(evaluateNavigation(url, state).blocked, false, url);
    assert.ok(regex.test(url), url);
  }
  for (const url of [
    "https://localhost.example/",
    "https://notlocalhost/",
    "http://localhost:80@news.example/",
    "http://news.example/.localhost/",
    "http://127.0.0.1.example/",
    "http://192.168.1.10/",
  ]) {
    assert.equal(evaluateNavigation(url, state).blocked, true, url);
    assert.ok(!regex.test(url), url);
  }
});

test("resolveSafeRedirect validates scheme, rejects credentials/CRLF, and prevents loops", () => {
  const state = {
    now: 1000,
    active: true,
    plan_generation: 6,
    blocked_rules: ["reddit.com"],
    exceptions: [],
    allowlists: [],
    domain_meta: {
      "reddit.com": {
        block_id: "b1",
        block_name: "Focus",
        redirect_url: "https://docs.rs/std",
      },
    },
    rule_meta: {},
  };

  assert.equal(resolveSafeRedirect("https://docs.rs/std", state), "https://docs.rs/std");
  assert.equal(resolveSafeRedirect("http://example.org/work", state), "http://example.org/work");

  // Reject unsafe schemes.
  assert.equal(resolveSafeRedirect("javascript:alert(1)", state), null);
  assert.equal(resolveSafeRedirect("data:text/html,hi", state), null);
  assert.equal(resolveSafeRedirect("file:///etc/passwd", state), null);

  // Reject embedded credentials.
  assert.equal(resolveSafeRedirect("https://user:pass@docs.rs/", state), null);

  // Prevent redirect loops when target is itself blocked.
  assert.equal(resolveSafeRedirect("https://www.reddit.com/r/focus", state), null);

  // End-to-end evaluation returns redirectUrl when safe.
  const decision = evaluateNavigation("https://reddit.com/r/all", state);
  assert.equal(decision.blocked, true);
  assert.equal(decision.redirectUrl, "https://docs.rs/std");
});

test("buildDynamicRules generates DNR redirect/allow rules and handles quota overflow", () => {
  const state = {
    now: 1000,
    active: true,
    plan_generation: 7,
    blocked_rules: ["reddit.com", "x.com"],
    exceptions: ["reddit.com/r/rust"],
    allowlists: [],
    domain_meta: {
      "reddit.com": {
        block_id: "b1",
        block_name: "Focus",
        unblock_at: 2800,
        break_available: true,
        message: "Stay on task",
        redirect_url: null,
      },
      "x.com": {
        block_id: "b1",
        block_name: "Focus",
        redirect_url: "https://docs.rs",
      },
    },
    rule_meta: {},
  };

  const built = buildDynamicRules(state, BLOCK_PAGE_BASE, 100);
  assert.equal(built.overflow, false);
  assert.equal(built.needsWebNavigationFallback, false);
  assert.equal(built.rules.length, 3);

  const allowRule = built.rules.find((r) => r.action.type === "allow");
  assert.equal(allowRule.condition.urlFilter, "||reddit.com/r/rust");
  assert.equal(allowRule.priority, 2);

  const redditRule = built.rules.find((r) => r.condition.urlFilter === "||reddit.com^");
  assert.equal(redditRule.action.type, "redirect");
  assert.ok(redditRule.action.redirect.url.startsWith(BLOCK_PAGE_BASE));
  assert.ok(redditRule.action.redirect.url.includes("host=reddit.com"));
  assert.ok(redditRule.action.redirect.url.includes("block=Focus"));

  const xRule = built.rules.find((r) => r.condition.urlFilter === "||x.com^");
  assert.equal(xRule.action.redirect.url, "https://docs.rs");

  // Quota overflow triggers graceful webNavigation fallback.
  const overflowBuilt = buildDynamicRules(state, BLOCK_PAGE_BASE, 2);
  assert.equal(overflowBuilt.overflow, true);
  assert.equal(overflowBuilt.needsWebNavigationFallback, true);
  assert.equal(overflowBuilt.rules.length, 2);
});

test("evaluateNavigation and buildDynamicRules enforce regex and host-keyword url_patterns with exceptions", () => {
  const state = {
    now: 1000,
    active: true,
    plan_generation: 8,
    blocked_rules: ["reddit.com"],
    exceptions: [],
    url_patterns: ["*gambling*", "/youtube\\.com/shorts/"],
    url_pattern_exceptions: ["/youtube\\.com/shorts/allowed/", "*gambling-help*"],
    allowlists: [],
    domain_meta: {
      "reddit.com": {
        block_id: "b1",
        block_name: "Focus",
      },
    },
    rule_meta: {
      "*gambling*": {
        block_id: "b2",
        block_name: "No Gambling",
        message: "Stay focused",
      },
      "/youtube\\.com/shorts/": {
        block_id: "b2",
        block_name: "No Shorts",
      },
    },
  };

  // Keyword wildcard blocks across domains and paths.
  const gamblingHost = evaluateNavigation("https://best-gambling-site.example/", state);
  assert.equal(gamblingHost.blocked, true);
  assert.equal(gamblingHost.meta?.block_name, "No Gambling");

  const gamblingPath = evaluateNavigation("https://news.example/sports/gambling-odds", state);
  assert.equal(gamblingPath.blocked, true);

  // Pattern exception overrides matching url_pattern.
  const gamblingHelp = evaluateNavigation("https://gambling-help.org/support", state);
  assert.equal(gamblingHelp.blocked, false);

  // Regex pattern blocks matching URL and honors regex pattern exception.
  const shortsBlocked = evaluateNavigation("https://www.youtube.com/shorts/abc123", state);
  assert.equal(shortsBlocked.blocked, true);
  assert.equal(shortsBlocked.meta?.block_name, "No Shorts");

  const shortsAllowed = evaluateNavigation("https://www.youtube.com/shorts/allowed/lesson", state);
  assert.equal(shortsAllowed.blocked, false);

  // Non-matching URL stays allowed.
  const normalVideo = evaluateNavigation("https://www.youtube.com/watch?v=123", state);
  assert.equal(normalVideo.blocked, false);

  // DNR emits both bare-domain urlFilter and regexFilter rules without breaking bare-domain rules.
  const built = buildDynamicRules(state, BLOCK_PAGE_BASE, 100);
  assert.equal(built.overflow, false);
  assert.equal(built.needsWebNavigationFallback, false);
  assert.ok(built.rules.some((r) => r.condition.urlFilter === "||reddit.com^"));
  assert.ok(
    built.rules.some(
      (r) =>
        r.action.type === "redirect" &&
        r.condition.regexFilter === "youtube\\.com/shorts" &&
        r.condition.isUrlFilterCaseSensitive === false,
    ),
  );
  assert.ok(
    built.rules.some(
      (r) =>
        r.action.type === "allow" &&
        r.condition.regexFilter === "youtube\\.com/shorts/allowed" &&
        r.priority === 2,
    ),
  );

  // Non-ASCII regex falls back gracefully to webNavigation.onBeforeNavigate.
  const unicodeState = {
    ...state,
    url_patterns: ["/café/"],
    url_pattern_exceptions: [],
  };
  const unicodeBuilt = buildDynamicRules(unicodeState, BLOCK_PAGE_BASE, 100);
  assert.equal(unicodeBuilt.needsWebNavigationFallback, true);
  assert.equal(evaluateNavigation("https://example.com/café", unicodeState).blocked, true);
});

test("buildBlockPageUrl and parseBlockPageParams round-trip metadata", () => {
  const url = buildBlockPageUrl(BLOCK_PAGE_BASE, "www.reddit.com", {
    block_name: "Deep Work",
    unblock_at: 1700003600,
    break_available: true,
    message: "Ship the feature first",
  });
  const parsed = parseBlockPageParams(new URL(url).search);
  assert.equal(parsed.host, "www.reddit.com");
  assert.deepEqual(parsed.meta, {
    block_name: "Deep Work",
    unblock_at: 1700003600,
    break_available: true,
    message: "Ship the feature first",
  });
});

test("formatCountdown and formatTime format readable times", () => {
  assert.equal(formatCountdown(-1), "0:00");
  assert.equal(formatCountdown(44.2), "0:45");
  assert.equal(formatCountdown(3599), "59:59");
  assert.equal(formatCountdown(4500), "1h 15m");
  assert.equal(formatCountdown(6 * 86400 + 7200), "6d 2h");
  const noon = new Date(2026, 11, 24, 12, 0).getTime() / 1000;
  assert.equal(formatEnd(noon, noon - 3600), "12:00");
  assert.equal(formatEnd(noon, noon - 2 * 86400), "24 Dec");
  assert.match(formatTime(1700000000), /^\d{2}:\d{2}$/);
  assert.equal(formatTime(0), "");
});

test("the native host and the installer know the extension's ID", () => {
  const text = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
  const read = (path) => JSON.parse(text(path));
  const { key, icons } = read("../manifest.json");
  const id = createHash("sha256").update(Buffer.from(key, "base64")).digest("hex").slice(0, 32)
    .replace(/./g, (c) => String.fromCharCode(97 + parseInt(c, 16)));
  const host = read("../native-messaging/io.github.ichbinstudent.deepwork.chromium.json");
  assert.deepEqual(host.allowed_origins, [`chrome-extension://${id}/`]);
  const [, storeId] = /#define StoreExtension "(\w*)"/.exec(text("../../windows/deepwork.iss"));
  assert.equal(storeId, id);
  // Chrome doesn't show SVG icons.
  assert.match(icons["128"], /\.png$/);
});

test("the background script replaces blocked pages, but not preloaded ones", async () => {
  const listeners = {};
  const event = (name) => ({ addListener: (f) => (listeners[name] = f) });
  const updates = [];
  const sent = [];
  globalThis.chrome = {
    runtime: {
      getURL: (path) => `chrome-extension://id/${path}`,
      getManifest: () => ({ version: "1" }),
      connectNative: () => ({
        onMessage: event("native"),
        onDisconnect: event("disconnect"),
        postMessage: (msg) => sent.push([msg.cmd, msg.browser]),
      }),
      onMessage: event("message"),
    },
    webNavigation: { onBeforeNavigate: event("navigate") },
    tabs: { update: async (id, { url }) => updates.push([id, url]) },
  };
  const { setInterval, navigator } = globalThis;
  globalThis.setInterval = () => 0;
  const brands = [{ brand: "Chromium" }, { brand: "Google Chrome" }];
  Object.defineProperty(globalThis, "navigator", { value: { userAgentData: { brands } }, configurable: true });
  try {
    await import("../src/background.js");
  } finally {
    globalThis.setInterval = setInterval;
    Object.defineProperty(globalThis, "navigator", { value: navigator, configurable: true });
  }
  const visit = (details) => listeners.navigate({ frameId: 0, tabId: 7, ...details });
  // Opened before the app has answered. Tab 5 has moved on since.
  visit({ url: "https://example.com/", tabId: 4 });
  visit({ url: "https://example.com/", tabId: 5 });
  visit({ url: "https://other.org/", tabId: 5 });
  assert.deepEqual(updates, []);
  listeners.native({ ok: true, data: { active: true, plan_generation: 1, blocked_rules: ["example.com"] } });
  assert.deepEqual(updates.splice(0), [[4, "chrome-extension://id/block.html?host=example.com"]]);

  visit({ url: "https://other.org/" });
  visit({ url: "https://example.com/", documentLifecycle: "prerender" });
  visit({ url: "https://example.com/", frameId: 3 });
  assert.deepEqual(updates, []);
  visit({ url: "https://www.example.com/", documentLifecycle: "active" });
  assert.deepEqual(updates, [[7, "chrome-extension://id/block.html?host=www.example.com"]]);
  // It asks again with each page, because a block may have started.
  assert.deepEqual(
    sent.map(([cmd]) => cmd),
    ["get_state", "block_rendered", "get_state", "block_rendered"],
  );
  assert.ok(sent.every(([, browser]) => browser === "chrome"));
});

test("a page opened just after a block started is replaced once the app has said so", async () => {
  const listeners = {};
  const event = (name) => ({ addListener: (f) => (listeners[name] = f) });
  const updates = [];
  let requests = 0;
  const { chrome: prevChrome, setInterval, setTimeout, clearTimeout } = globalThis;
  const { now: realNow } = Date;
  let time = realNow();
  let later = null;
  globalThis.setInterval = () => 0;
  globalThis.setTimeout = (f) => (later = f);
  globalThis.clearTimeout = () => (later = null);
  globalThis.chrome = {
    runtime: {
      getURL: (path) => `chrome-extension://id/${path}`,
      getManifest: () => ({ version: "1" }),
      connectNative: () => ({
        onMessage: event("native"),
        onDisconnect: event("disconnect"),
        postMessage: ({ cmd }) => (requests += cmd === "get_state" ? 1 : 0),
      }),
      onMessage: event("message"),
    },
    webNavigation: { onBeforeNavigate: event("navigate") },
    tabs: { update: async (id) => updates.push(id), onRemoved: event("removed") },
  };
  const visit = (tabId, url) => listeners.navigate({ frameId: 0, tabId, url });
  const say = (active, generation) =>
    listeners.native({
      ok: true,
      data: { active, plan_generation: generation, blocked_rules: ["example.com"] },
    });
  try {
    Date.now = () => time;
    await import("../src/background.js?just-opened");
    say(false, 1);
    requests = 0;

    // Open for a while already, so it stays: there may be something in it.
    visit(1, "https://example.com/old");
    say(false, 1);
    time += 20_000;
    // One question at a time is enough.
    visit(2, "https://example.com/");
    visit(3, "https://example.com/moved-on");
    visit(3, "chrome://newtab/");
    visit(4, "https://example.com/closed");
    listeners.removed(4);
    visit(5, "https://other.org/");
    assert.equal(requests, 2);
    // The service may still have to work it out, so it asks once more.
    say(false, 1);
    later();
    assert.equal(requests, 3);
    assert.deepEqual(updates, []);
    say(true, 2);
    assert.deepEqual(updates, [2]);
    // Only once, and nobody asks for a page of the browser.
    say(true, 2);
    requests = 0;
    visit(6, "chrome://settings/");
    assert.equal(requests, 0);
    assert.deepEqual(updates, [2]);
  } finally {
    Date.now = realNow;
    Object.assign(globalThis, { setInterval, setTimeout, clearTimeout });
    globalThis.chrome = prevChrome;
  }
});

// More would mean a longer store review and a frightening message for users.
test("the Chromium extension asks for no access to websites", () => {
  const manifest = JSON.parse(readFileSync(new URL("../manifest.json", import.meta.url), "utf8"));
  assert.deepEqual(manifest.permissions, ["webNavigation", "nativeMessaging", "alarms", "tabs"]);
  assert.equal(manifest.host_permissions, undefined);
  assert.equal(manifest.content_scripts, undefined);
});

test("countdown controller pauses, resumes, and honors prefers-reduced-motion", () => {
  let nextId = 1;
  const activeTimers = new Map();
  let ticks = 0;
  const states = [];

  const setIntervalFn = (fn, ms) => {
    const id = nextId++;
    activeTimers.set(id, { fn, ms });
    return id;
  };
  const clearIntervalFn = (id) => {
    activeTimers.delete(id);
  };

  // Default: starts running when active.
  const ctrl = createCountdownController({
    setIntervalFn,
    clearIntervalFn,
    prefersReducedMotion: false,
    onTick: () => {
      ticks += 1;
    },
    onStateChange: (s) => states.push(s),
  });

  ctrl.sync(true);
  assert.equal(ctrl.isPaused(), false);
  assert.equal(ctrl.isRunning(), true);
  assert.equal(activeTimers.size, 1);

  // Toggle pauses and clears the interval.
  assert.equal(ctrl.toggle(), true);
  assert.equal(ctrl.isPaused(), true);
  assert.equal(ctrl.isRunning(), false);
  assert.equal(activeTimers.size, 0);

  // Subsequent sync(true) (e.g. async metadata refresh) preserves paused state.
  ctrl.sync(true);
  assert.equal(ctrl.isPaused(), true);
  assert.equal(ctrl.isRunning(), false);
  assert.equal(activeTimers.size, 0);

  // Toggle resumes: ticks immediately once and restarts interval.
  assert.equal(ctrl.toggle(), false);
  assert.equal(ticks, 1);
  assert.equal(ctrl.isPaused(), false);
  assert.equal(ctrl.isRunning(), true);
  assert.equal(activeTimers.size, 1);

  // Stop clears interval and marks inactive.
  ctrl.stop();
  assert.equal(ctrl.isRunning(), false);
  assert.equal(activeTimers.size, 0);
  assert.deepEqual(states.at(-1), { active: false, paused: false });

  // Reduced motion: starts paused without scheduling an interval.
  const reduced = createCountdownController({
    setIntervalFn,
    clearIntervalFn,
    prefersReducedMotion: true,
    onTick: () => {
      ticks += 1;
    },
  });
  reduced.sync(true);
  assert.equal(reduced.isPaused(), true);
  assert.equal(reduced.isRunning(), false);
  assert.equal(activeTimers.size, 0);

  // User can explicitly resume even when reduced motion is enabled.
  assert.equal(reduced.toggle(), false);
  assert.equal(reduced.isRunning(), true);
  assert.equal(activeTimers.size, 1);
  reduced.stop();
});

test("status announcement formatters produce concise summaries without per-second countdown text", () => {
  assert.equal(
    formatPopupStatusAnnouncement(null),
    "Service disconnected. Website blocking is unavailable.",
  );
  assert.equal(
    formatPopupStatusAnnouncement({
      connected: true,
      active: true,
      dnrRuleCount: 3,
      needsWebNavigationFallback: false,
    }),
    "Service connected. Website blocking is Active, 3 active rules.",
  );
  assert.equal(
    formatPopupStatusAnnouncement({
      connected: true,
      active: false,
      blockedRuleCount: 1,
      needsWebNavigationFallback: true,
    }),
    "Service connected. Website blocking is Idle, 1 active rule. Navigation fallback enabled.",
  );

  const noon = new Date(2026, 11, 24, 12, 0).getTime() / 1000;
  const blockMsg = formatBlockStatusAnnouncement(
    "www.reddit.com",
    { block_name: "Deep Work", unblock_at: noon, break_available: true },
    noon - 1800,
  );
  assert.equal(
    blockMsg,
    "reddit.com is blocked by Deep Work. Unblocks at 12:00. A break is available in DeepWork.",
  );
});

test("extension HTML surfaces and Firefox manifest include WCAG landmarks, live regions, and tokens.css", () => {
  const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
  const popupHtml = read("../popup.html");
  assert.match(popupHtml, /<link rel="stylesheet" href="tokens\.css">/);
  assert.match(popupHtml, /<main>[\s\S]*<\/main>/);
  assert.match(popupHtml, /<dl class="card">/);
  assert.match(popupHtml, /<dt class="label">Service<\/dt>/);
  assert.match(popupHtml, /<dd id="status-badge"/);
  assert.match(popupHtml, /role="status"[^>]*aria-live="polite"/);
  // The browser sizes the popup by its content: a percentage would leave a narrow strip.
  assert.match(read("../popup.css"), /^body \{[^}]*\n {2}width: [\d.]+rem;/);

  const blockHtml = read("../block.html");
  assert.match(blockHtml, /<link rel="stylesheet" href="tokens\.css">/);
  assert.match(blockHtml, /<button type="button" id="countdown-toggle"[^>]*>Hide countdown</);
  assert.match(blockHtml, /role="status"[^>]*aria-live="polite"/);

  const firefoxManifest = JSON.parse(read("../manifest.firefox.json"));
  assert.ok(firefoxManifest.web_accessible_resources[0].resources.includes("tokens.css"));
});

test("resolveSafeTargetUrl validates HTTP/HTTPS URLs and falls back safely to https://<host>/", () => {
  assert.equal(isKnownHost("reddit.com"), true);
  assert.equal(isKnownHost("this site"), false);
  assert.equal(isKnownHost(""), false);

  assert.equal(
    resolveSafeTargetUrl("https://www.reddit.com/r/rust?sort=top#top", "reddit.com"),
    "https://www.reddit.com/r/rust?sort=top#top",
  );
  assert.equal(
    resolveSafeTargetUrl("http://example.org/path", "example.org"),
    "http://example.org/path",
  );

  // Reject unsafe schemes and embedded credentials, falling back to fallbackHost.
  assert.equal(resolveSafeTargetUrl("javascript:alert(1)", "reddit.com"), "https://reddit.com/");
  assert.equal(resolveSafeTargetUrl("data:text/html,hi", "reddit.com"), "https://reddit.com/");
  assert.equal(resolveSafeTargetUrl("file:///etc/passwd", "reddit.com"), "https://reddit.com/");
  assert.equal(
    resolveSafeTargetUrl("https://user:pass@reddit.com/", "reddit.com"),
    "https://reddit.com/",
  );

  // Worker restart fallback when tracked URL is missing.
  assert.equal(resolveSafeTargetUrl(null, "www.reddit.com"), "https://www.reddit.com/");
  assert.equal(resolveSafeTargetUrl("", "news.ycombinator.com"), "https://news.ycombinator.com/");

  // Returns null when neither URL nor host is valid.
  assert.equal(resolveSafeTargetUrl("javascript:alert(1)", "this site"), null);
  assert.equal(resolveSafeTargetUrl(null, ""), null);
  assert.equal(resolveSafeTargetUrl(null, "this site"), null);
});

test("resolveBlockContext handles single-allowlist tab lookup, host fallback, and unblocked transitions", () => {
  const allowlistState = {
    now: 2000,
    active: true,
    plan_generation: 10,
    blocked_rules: [],
    exceptions: [],
    allowlists: [
      {
        block_id: "al1",
        rules: ["docs.rs"],
        meta: { block_id: "al1", block_name: "Docs Only", unblock_at: 5600, break_available: true },
      },
    ],
    domain_meta: {},
    rule_meta: {},
  };

  // Single-allowlist mode: empty request host resolves from tracked tab navigation.
  const singleAl = resolveBlockContext({
    requestedHost: "",
    tracked: {
      host: "news.ycombinator.com",
      url: "https://news.ycombinator.com/item?id=42",
      timestamp: 1999,
    },
    state: allowlistState,
    connected: true,
  });
  assert.equal(singleAl.blocked, true);
  assert.equal(singleAl.host, "news.ycombinator.com");
  assert.equal(singleAl.targetUrl, "https://news.ycombinator.com/item?id=42");
  assert.equal(singleAl.meta?.block_name, "Docs Only");
  assert.equal(singleAl.connected, true);
  assert.equal(singleAl.now, 2000);

  // Blocklist DNR rule host ("reddit.com") preserves full tracked subdomain URL.
  const blocklistState = {
    now: 2100,
    active: true,
    plan_generation: 11,
    blocked_rules: ["reddit.com"],
    exceptions: [],
    allowlists: [],
    domain_meta: {
      "reddit.com": { block_id: "b1", block_name: "Deep Focus", unblock_at: 4000 },
    },
    rule_meta: {},
  };
  const trackedBlocklist = resolveBlockContext({
    requestedHost: "reddit.com",
    tracked: {
      host: "www.reddit.com",
      url: "https://www.reddit.com/r/all?sort=hot",
      timestamp: 2099,
    },
    state: blocklistState,
    connected: true,
  });
  assert.equal(trackedBlocklist.blocked, true);
  assert.equal(trackedBlocklist.host, "www.reddit.com");
  assert.equal(trackedBlocklist.targetUrl, "https://www.reddit.com/r/all?sort=hot");
  assert.equal(trackedBlocklist.meta?.block_name, "Deep Focus");

  // Unblocked transition after block ends (including worker restart with no tracked entry).
  const inactiveState = { ...blocklistState, active: false, plan_generation: 12 };
  const unblockedFallback = resolveBlockContext({
    requestedHost: "www.reddit.com",
    tracked: null,
    state: inactiveState,
    connected: true,
  });
  assert.equal(unblockedFallback.blocked, false);
  assert.equal(unblockedFallback.host, "www.reddit.com");
  assert.equal(unblockedFallback.targetUrl, "https://www.reddit.com/");
  assert.equal(unblockedFallback.meta, null);

  // Disconnected / unsynced state stays fail-safe (blocked: null, not false).
  const disconnected = resolveBlockContext({
    requestedHost: "reddit.com",
    tracked: null,
    state: null,
    connected: false,
  });
  assert.equal(disconnected.blocked, null);
  assert.equal(disconnected.connected, false);
});

test("background script tracks blocked URLs per tab, clears on completion/close, and pushes block_state_changed", async () => {
  const listeners = {};
  const event = (name) => ({ addListener: (f) => (listeners[name] = f) });
  const tabMessages = [];
  const openBlockTabs = [
    { id: 11, url: "chrome-extension://id/block.html?host=this+site" },
    { id: 12, url: "chrome-extension://id/block.html?host=reddit.com" },
  ];
  const prevChrome = globalThis.chrome;
  const prevBrowser = globalThis.browser;
  const { setInterval } = globalThis;
  globalThis.setInterval = () => 0;
  delete globalThis.browser;
  globalThis.chrome = {
    runtime: {
      getURL: (path) => `chrome-extension://id/${path}`,
      getManifest: () => ({ version: "1" }),
      connectNative: () => ({
        onMessage: event("native"),
        onDisconnect: event("disconnect"),
        postMessage: () => {},
      }),
      onMessage: event("message"),
    },
    webNavigation: {
      onBeforeNavigate: event("navigate"),
      onCompleted: event("completed"),
    },
    tabs: {
      update: async () => {},
      onRemoved: event("removed"),
      query: async (filter) => {
        assert.equal(filter.url, "chrome-extension://id/block.html*");
        return openBlockTabs;
      },
      sendMessage: async (tabId, payload) => {
        tabMessages.push([tabId, payload]);
      },
    },
  };

  try {
    await import(`../src/background.js?live-status=${Date.now()}`);

    // Initial state arrives (single-allowlist active).
    listeners.native({
      ok: true,
      data: {
        now: 1000,
        active: true,
        plan_generation: 1,
        blocked_rules: [],
        allowlists: [
          {
            block_id: "al1",
            rules: ["docs.rs"],
            meta: { block_id: "al1", block_name: "Docs Only", unblock_at: 3000 },
          },
        ],
      },
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(tabMessages.length, 2);
    assert.equal(tabMessages[0][1].type, "block_state_changed");
    assert.equal(tabMessages[0][1].active, true);
    tabMessages.length = 0;

    // Repeated state with identical plan_generation and active does NOT re-push.
    listeners.native({
      ok: true,
      data: {
        now: 1010,
        active: true,
        plan_generation: 1,
        blocked_rules: [],
        allowlists: [
          {
            block_id: "al1",
            rules: ["docs.rs"],
            meta: { block_id: "al1", block_name: "Docs Only", unblock_at: 3000 },
          },
        ],
      },
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(tabMessages.length, 0);

    // Blocked navigation on tab 11 records exact host and URL.
    listeners.navigate({
      frameId: 0,
      tabId: 11,
      url: "https://news.ycombinator.com/item?id=99",
    });

    // Completing block.html load must NOT clear the tracked entry.
    listeners.completed({
      frameId: 0,
      tabId: 11,
      url: "chrome-extension://id/block.html?host=this+site",
    });

    // Querying get_block_context with empty host resolves via sender.tab.id.
    let ctxReply = null;
    listeners.message(
      { type: "get_block_context", host: "" },
      { tab: { id: 11 } },
      (reply) => {
        ctxReply = reply;
      },
    );
    assert.equal(ctxReply.blocked, true);
    assert.equal(ctxReply.host, "news.ycombinator.com");
    assert.equal(ctxReply.targetUrl, "https://news.ycombinator.com/item?id=99");
    assert.equal(ctxReply.meta?.block_name, "Docs Only");

    // Block ends -> pushes block_state_changed to all open block tabs.
    listeners.native({
      ok: true,
      data: {
        now: 1020,
        active: false,
        plan_generation: 2,
        blocked_rules: [],
        allowlists: [],
      },
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(tabMessages.length, 2);
    assert.equal(tabMessages[0][0], 11);
    assert.equal(tabMessages[0][1].active, false);
    assert.equal(tabMessages[0][1].plan_generation, 2);

    // Context now reports blocked: false while retaining the tracked targetUrl.
    listeners.message(
      { type: "get_block_context", host: "" },
      { tab: { id: 11 } },
      (reply) => {
        ctxReply = reply;
      },
    );
    assert.equal(ctxReply.blocked, false);
    assert.equal(ctxReply.targetUrl, "https://news.ycombinator.com/item?id=99");

    // Completing navigation to an unblocked page clears the tracked entry.
    listeners.completed({
      frameId: 0,
      tabId: 11,
      url: "https://news.ycombinator.com/item?id=99",
    });
    listeners.message(
      { type: "get_block_context", host: "" },
      { tab: { id: 11 } },
      (reply) => {
        ctxReply = reply;
      },
    );
    assert.equal(ctxReply.host, "");
    assert.equal(ctxReply.targetUrl, null);

    // Tab removal clears tracked entry as well.
    listeners.native({
      ok: true,
      data: {
        now: 1030,
        active: true,
        plan_generation: 3,
        blocked_rules: ["reddit.com"],
        allowlists: [],
      },
    });
    listeners.navigate({ frameId: 0, tabId: 12, url: "https://www.reddit.com/r/all" });
    listeners.removed(12);
    listeners.message(
      { type: "get_block_context", host: "" },
      { tab: { id: 12 } },
      (reply) => {
        ctxReply = reply;
      },
    );
    assert.equal(ctxReply.host, "");
    assert.equal(ctxReply.targetUrl, null);
  } finally {
    globalThis.setInterval = setInterval;
    if (prevChrome === undefined) delete globalThis.chrome;
    else globalThis.chrome = prevChrome;
    if (prevBrowser === undefined) delete globalThis.browser;
    else globalThis.browser = prevBrowser;
  }
});

test("background script notices that the service is gone, and forgets its blocks after a while", async () => {
  const listeners = {};
  const event = (name) => ({ addListener: (f) => (listeners[name] = f) });
  const updates = [];
  const prevChrome = globalThis.chrome;
  const prevBrowser = globalThis.browser;
  const { setInterval } = globalThis;
  const prevDateNow = Date.now;
  let nowMs = 1_700_000_000_000;
  Date.now = () => nowMs;
  globalThis.setInterval = () => 0;
  delete globalThis.browser;
  globalThis.chrome = {
    runtime: {
      getURL: (path) => `chrome-extension://id/${path}`,
      getManifest: () => ({ version: "1" }),
      connectNative: () => ({
        onMessage: event("native"),
        onDisconnect: event("disconnect"),
        postMessage: () => {},
      }),
      onMessage: event("message"),
    },
    webNavigation: { onBeforeNavigate: event("navigate") },
    tabs: { update: async (...args) => updates.push(args) },
  };
  const connected = () => {
    let status = null;
    listeners.message({ type: "get_status" }, {}, (reply) => (status = reply));
    return status.connected;
  };
  const open = () => listeners.navigate({ frameId: 0, tabId: 1, url: "https://reddit.com/" });
  const state = {
    ok: true,
    data: { now: 1, active: true, plan_generation: 1, blocked_rules: ["reddit.com"], allowlists: [] },
  };
  const down = { ok: false, error: "The DeepWork service isn't running" };

  try {
    await import("../src/background.js?service-down");
    listeners.native(state);
    assert.equal(connected(), true);

    // A restart: the popup tells, and the page stays blocked.
    nowMs += 10_000;
    listeners.native(down);
    assert.equal(connected(), false);
    open();
    assert.equal(updates.length, 1);

    // Gone for good.
    nowMs += 60_000;
    listeners.native(down);
    open();
    assert.equal(updates.length, 1);

    listeners.native(state);
    assert.equal(connected(), true);
    open();
    assert.equal(updates.length, 3); // Also the page opened in between.
  } finally {
    Date.now = prevDateNow;
    globalThis.setInterval = setInterval;
    globalThis.chrome = prevChrome;
    globalThis.browser = prevBrowser;
  }
});

test("describeProblem says what to do for each kind of error", () => {
  for (const [error, hint] of [
    ["Specified native messaging host not found.", /Install or update/],
    ["No such native application io.github.ichbinstudent.deepwork", /Install or update/],
    ["Access to the specified native messaging host is forbidden.", /Set Up/],
    ["Native host has exited.", /service isn't answering/],
    ["DeepWork service unavailable: the service isn't running.", /service isn't answering/],
    [null, /service isn't answering/],
  ]) {
    assert.match(describeProblem(error), hint, String(error));
  }
});
