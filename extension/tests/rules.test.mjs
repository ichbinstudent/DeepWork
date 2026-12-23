import assert from "node:assert/strict";
import test from "node:test";

import {
  buildBlockPageUrl,
  buildDynamicRules,
  evaluateNavigation,
  formatDuration,
  formatTime,
  normalizeHost,
  parseBlockPageParams,
  parseRule,
  resolveSafeRedirect,
  sanitizeHostDisplay,
} from "../src/rules.js";

const BLOCK_PAGE_BASE = "chrome-extension://abcdefghijklmnop/block.html";

test("normalizeHost and sanitizeHostDisplay clean hostnames", () => {
  assert.equal(normalizeHost("  WWW.Reddit.COM. "), "www.reddit.com");
  assert.equal(normalizeHost("[::1]"), "::1");
  assert.equal(sanitizeHostDisplay("Reddit.COM."), "reddit.com");
  assert.equal(sanitizeHostDisplay("<script>alert(1)</script>"), "scriptalert1script");
  assert.equal(sanitizeHostDisplay("!!!"), "this site");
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

test("formatDuration and formatTime format readable countdowns", () => {
  assert.equal(formatDuration(45), "45s");
  assert.equal(formatDuration(120), "2m");
  assert.equal(formatDuration(125), "2m 5s");
  assert.equal(formatDuration(3600), "1h");
  assert.equal(formatDuration(4500), "1h 15m");
  assert.match(formatTime(1700000000), /^\d{2}:\d{2}$/);
  assert.equal(formatTime(0), "");
});
