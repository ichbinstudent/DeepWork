import assert from "node:assert/strict";
import test from "node:test";

import {
  addRuntimeMessageListener,
  hasRuntimeMessaging,
  sendRuntimeMessage,
} from "../src/messaging.js";

function createFirefoxMock(handler) {
  const calls = [];
  return {
    calls,
    env: {
      browser: {
        runtime: {
          sendMessage(...args) {
            if (args.length > 1 && typeof args[1] === "function") {
              throw new TypeError(
                "Type error for parameter options (Expected object instead of function) for runtime.sendMessage.",
              );
            }
            calls.push(args);
            return handler(args[0]);
          },
        },
      },
    },
  };
}

test("hasRuntimeMessaging detects browser, chrome, or unavailable runtime APIs", () => {
  assert.equal(hasRuntimeMessaging({}), false);
  assert.equal(hasRuntimeMessaging({ browser: {}, chrome: {} }), false);
  assert.equal(
    hasRuntimeMessaging({ browser: { runtime: { sendMessage: () => {} } } }),
    true,
  );
  assert.equal(
    hasRuntimeMessaging({ chrome: { runtime: { sendMessage: () => {} } } }),
    true,
  );
});

test("sendRuntimeMessage uses Firefox Promise-only browser.runtime.sendMessage without callbacks", async () => {
  const mock = createFirefoxMock(async (payload) => {
    if (payload.type === "get_status") {
      return { connected: true, active: true, blockedRuleCount: 4 };
    }
    if (payload.type === "get_block_context") {
      return { host: payload.host, meta: { block_name: "Deep Work" } };
    }
    return { ok: true };
  });

  const status = await sendRuntimeMessage({ type: "get_status" }, mock.env);
  assert.deepEqual(status, { connected: true, active: true, blockedRuleCount: 4 });

  const ctx = await sendRuntimeMessage(
    { type: "get_block_context", host: "reddit.com" },
    mock.env,
  );
  assert.deepEqual(ctx, { host: "reddit.com", meta: { block_name: "Deep Work" } });

  assert.equal(mock.calls.length, 2);
  assert.equal(mock.calls[0].length, 1);
  assert.equal(mock.calls[1].length, 1);
});

test("sendRuntimeMessage prefers browser.runtime over chrome.runtime when both exist", async () => {
  let chromeCalled = false;
  const mock = createFirefoxMock(async () => ({ connected: true }));
  mock.env.chrome = {
    runtime: {
      sendMessage() {
        chromeCalled = true;
      },
    },
  };

  const reply = await sendRuntimeMessage({ type: "get_status" }, mock.env);
  assert.deepEqual(reply, { connected: true });
  assert.equal(chromeCalled, false);
  assert.equal(mock.calls.length, 1);
});

test("sendRuntimeMessage rejects cleanly when Firefox sendMessage rejects or throws", async () => {
  const rejecting = createFirefoxMock(() => Promise.reject(new Error("receiving end does not exist")));
  await assert.rejects(
    sendRuntimeMessage({ type: "get_status" }, rejecting.env),
    /receiving end does not exist/,
  );

  const throwing = createFirefoxMock(() => {
    throw new Error("extension context invalidated");
  });
  await assert.rejects(
    sendRuntimeMessage({ type: "report_block_rendered", host: "example.com" }, throwing.env),
    /extension context invalidated/,
  );
});

test("sendRuntimeMessage handles Chromium callback responses and runtime.lastError", async () => {
  const chromeRuntime = {
    lastError: null,
    sendMessage(payload, callback) {
      assert.equal(typeof callback, "function");
      if (payload.type === "fail") {
        chromeRuntime.lastError = { message: "Could not establish connection." };
        callback(undefined);
        chromeRuntime.lastError = null;
        return;
      }
      callback({ connected: true, active: false, dnrRuleCount: 2 });
    },
  };
  const env = { chrome: { runtime: chromeRuntime } };

  const okReply = await sendRuntimeMessage({ type: "get_status" }, env);
  assert.deepEqual(okReply, { connected: true, active: false, dnrRuleCount: 2 });

  await assert.rejects(
    sendRuntimeMessage({ type: "fail" }, env),
    /Could not establish connection\./,
  );
});

test("sendRuntimeMessage handles Chromium Promise-returning sendMessage mocks", async () => {
  const env = {
    chrome: {
      runtime: {
        sendMessage(payload) {
          if (payload.type === "reject") {
            return Promise.reject(new Error("channel closed"));
          }
          return Promise.resolve({ ok: true, host: payload.host });
        },
      },
    },
  };

  const reply = await sendRuntimeMessage(
    { type: "report_block_rendered", host: "example.com" },
    env,
  );
  assert.deepEqual(reply, { ok: true, host: "example.com" });

  await assert.rejects(sendRuntimeMessage({ type: "reject" }, env), /channel closed/);
});

test("sendRuntimeMessage rejects when no runtime messaging API is available", async () => {
  await assert.rejects(
    sendRuntimeMessage({ type: "get_status" }, {}),
    /messaging API is unavailable/,
  );
});

test("popup.js renders Connected status under a Firefox Promise-only mock", async () => {
  const elements = {
    "status-badge": { textContent: "", className: "" },
    "active-state": { textContent: "" },
    "rule-count": { textContent: "" },
    "fallback-row": { hidden: true },
    hint: { textContent: "" },
  };
  const prevBrowser = globalThis.browser;
  const prevChrome = globalThis.chrome;
  const prevDocument = globalThis.document;

  const mock = createFirefoxMock(async (payload) => {
    assert.deepEqual(payload, { type: "get_status" });
    return {
      connected: true,
      active: true,
      blockedRuleCount: 5,
      dnrRuleCount: 7,
      needsWebNavigationFallback: false,
    };
  });

  globalThis.browser = mock.env.browser;
  delete globalThis.chrome;
  globalThis.document = { getElementById: (id) => elements[id] };

  try {
    await import(`../popup.js?test=${Date.now()}`);
    await new Promise((resolve) => setTimeout(resolve, 0));
  } finally {
    if (prevBrowser === undefined) delete globalThis.browser;
    else globalThis.browser = prevBrowser;
    if (prevChrome === undefined) delete globalThis.chrome;
    else globalThis.chrome = prevChrome;
    if (prevDocument === undefined) delete globalThis.document;
    else globalThis.document = prevDocument;
  }

  assert.equal(elements["status-badge"].textContent, "Connected");
  assert.equal(elements["status-badge"].className, "badge connected");
  assert.equal(elements["active-state"].textContent, "Active");
  assert.equal(elements["rule-count"].textContent, "7");
  assert.equal(mock.calls.length, 1);
  assert.equal(mock.calls[0].length, 1);
});

test("block.js refreshes live metadata under a Firefox Promise-only mock", async () => {
  const makeEl = () => ({
    textContent: "",
    hidden: false,
    href: "",
    children: [],
    style: { setProperty() {} },
    replaceChildren(...items) {
      this.children = items;
    },
    toggleAttribute() {},
  });
  const elements = {
    host: makeEl(),
    "block-name": makeEl(),
    block: makeEl(),
    "break-hint": makeEl(),
    quote: makeEl(),
    clock: makeEl(),
    dot: makeEl(),
    remaining: makeEl(),
    until: makeEl(),
    left: makeEl(),
    verdict: makeEl(),
    open: makeEl(),
  };

  const prevBrowser = globalThis.browser;
  const prevChrome = globalThis.chrome;
  const prevDocument = globalThis.document;
  const prevWindow = globalThis.window;

  const mock = createFirefoxMock(async (payload) => {
    if (payload.type === "report_block_rendered") {
      return { ok: true };
    }
    if (payload.type === "get_block_context") {
      return {
        host: payload.host,
        meta: {
          block_name: "Morning Focus",
          break_available: true,
          message: "Stay focused on the task",
        },
      };
    }
    return null;
  });

  globalThis.browser = mock.env.browser;
  delete globalThis.chrome;
  globalThis.window = { location: { search: "?host=reddit.com" } };
  globalThis.document = {
    getElementById: (id) => elements[id],
    createElement: (tag) => ({ tag }),
  };

  try {
    await import(`../block.js?test=${Date.now()}`);
    await new Promise((resolve) => setTimeout(resolve, 0));
  } finally {
    if (prevBrowser === undefined) delete globalThis.browser;
    else globalThis.browser = prevBrowser;
    if (prevChrome === undefined) delete globalThis.chrome;
    else globalThis.chrome = prevChrome;
    if (prevDocument === undefined) delete globalThis.document;
    else globalThis.document = prevDocument;
    if (prevWindow === undefined) delete globalThis.window;
    else globalThis.window = prevWindow;
  }

  assert.deepEqual(
    mock.calls.map(([msg]) => msg.type),
    ["report_block_rendered", "get_block_context"],
  );
  assert.equal(elements["block-name"].textContent, "Morning Focus");
  assert.equal(elements.block.hidden, false);
  assert.equal(elements["break-hint"].hidden, false);
  assert.equal(elements.quote.textContent, "Stay focused on the task");
});

test("addRuntimeMessageListener subscribes and unsubscribes cleanly", () => {
  const listeners = new Set();
  const env = {
    browser: {
      runtime: {
        onMessage: {
          addListener: (fn) => listeners.add(fn),
          removeListener: (fn) => listeners.delete(fn),
        },
      },
    },
  };
  const fn = () => {};
  const unsub = addRuntimeMessageListener(fn, env);
  assert.equal(listeners.has(fn), true);
  unsub();
  assert.equal(listeners.has(fn), false);
});

test("block.js resolves single-allowlist host, transitions on block_state_changed, and validates targetUrl", async () => {
  const makeEl = () => {
    const el = {
      textContent: "",
      hidden: false,
      href: "",
      children: [],
      listeners: {},
      style: { setProperty() {} },
      classList: { toggle() {} },
      replaceChildren(...items) {
        this.children = items;
      },
      toggleAttribute() {},
      setAttribute() {},
      getAttribute(name) {
        return name === "href" ? this.href : null;
      },
      removeAttribute(name) {
        if (name === "href") {
          this.href = "";
        }
      },
      addEventListener(type, fn) {
        this.listeners[type] = fn;
      },
    };
    return el;
  };

  const elements = {
    "dial-group": makeEl(),
    "countdown-toggle": makeEl(),
    host: makeEl(),
    "block-name": makeEl(),
    block: makeEl(),
    "break-hint": makeEl(),
    quote: makeEl(),
    clock: makeEl(),
    dot: makeEl(),
    remaining: makeEl(),
    until: makeEl(),
    left: makeEl(),
    verdict: makeEl(),
    actions: makeEl(),
    open: makeEl(),
    "go-back": makeEl(),
    "footer-label": makeEl(),
    "status-announcement": makeEl(),
  };

  const prevBrowser = globalThis.browser;
  const prevChrome = globalThis.chrome;
  const prevDocument = globalThis.document;
  const prevWindow = globalThis.window;
  const prevSetInterval = globalThis.setInterval;
  const prevClearInterval = globalThis.clearInterval;
  globalThis.setInterval = () => 1;
  globalThis.clearInterval = () => {};

  const messageListeners = [];
  const docListeners = {};
  let backCalls = 0;
  let contextReply = {
    blocked: true,
    host: "news.ycombinator.com",
    targetUrl: "https://news.ycombinator.com/item?id=123",
    connected: true,
    meta: {
      block_name: "Docs Only",
      break_available: true,
      message: "Stay in docs",
    },
  };

  const mock = createFirefoxMock(async (payload) => {
    if (payload.type === "report_block_rendered") {
      return { ok: true };
    }
    if (payload.type === "get_block_context") {
      return contextReply;
    }
    return null;
  });
  mock.env.browser.runtime.onMessage = {
    addListener: (fn) => messageListeners.push(fn),
    removeListener: () => {},
  };

  globalThis.browser = mock.env.browser;
  delete globalThis.chrome;
  globalThis.window = {
    location: { search: "?host=this+site" },
    history: {
      length: 3,
      back: () => {
        backCalls += 1;
      },
    },
  };
  globalThis.document = {
    title: "Blocked — DeepWork",
    visibilityState: "visible",
    getElementById: (id) => elements[id],
    createElement: (tag) => ({ tag }),
    addEventListener: (type, fn) => {
      docListeners[type] = fn;
    },
  };

  try {
    await import(`../block.js?single-allowlist=${Date.now()}`);
    await new Promise((resolve) => setTimeout(resolve, 0));

    // Single-allowlist mode queries get_block_context even when initial host is "this site",
    // displays the real host, and reports block_rendered once known.
    assert.deepEqual(mock.calls.map(([msg]) => msg), [
      { type: "get_block_context", host: "" },
      { type: "report_block_rendered", host: "news.ycombinator.com" },
    ]);
    assert.equal(elements.host.children.filter((c) => typeof c === "string").join(""), "news.ycombinator.com");
    assert.equal(elements["go-back"].hidden, false);
    assert.equal(elements.open.hidden, true);
    assert.equal(elements.actions.hidden, false);

    // Clicking Go Back invokes window.history.back().
    elements["go-back"].listeners.click();
    assert.equal(backCalls, 1);

    // Background pushes block_state_changed when block ends -> transitions to unblocked.
    contextReply = {
      blocked: false,
      host: "news.ycombinator.com",
      targetUrl: "https://news.ycombinator.com/item?id=123",
      connected: true,
      meta: null,
    };
    messageListeners[0]({ type: "block_state_changed", active: false, plan_generation: 2 });
    await new Promise((resolve) => setTimeout(resolve, 0));

    assert.equal(elements.verdict.textContent, "is open again.");
    assert.equal(elements["dial-group"].hidden, true);
    assert.equal(elements.open.hidden, false);
    assert.equal(elements.open.href, "https://news.ycombinator.com/item?id=123");
    assert.equal(elements["go-back"].hidden, true);

    // Unsafe targetUrl falls back safely to https://<host>/.
    contextReply = {
      blocked: false,
      host: "news.ycombinator.com",
      targetUrl: "javascript:alert(1)",
      connected: true,
      meta: null,
    };
    docListeners.visibilitychange();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(elements.open.href, "https://news.ycombinator.com/");

    // Overlapping block re-activates when visibilitychange returns blocked: true with new meta.
    contextReply = {
      blocked: true,
      host: "news.ycombinator.com",
      targetUrl: "https://news.ycombinator.com/item?id=123",
      connected: true,
      meta: {
        block_name: "Evening Focus",
        unblock_at: Math.floor(Date.now() / 1000) + 1800,
        break_available: false,
        message: "Another block is active",
      },
    };
    docListeners.visibilitychange();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(elements.verdict.textContent, "can wait.");
    assert.equal(elements["dial-group"].hidden, false);
    assert.equal(elements["block-name"].textContent, "Evening Focus");
    assert.equal(elements.open.hidden, true);
    assert.equal(elements["go-back"].hidden, false);
  } finally {
    globalThis.setInterval = prevSetInterval;
    globalThis.clearInterval = prevClearInterval;
    if (prevBrowser === undefined) delete globalThis.browser;
    else globalThis.browser = prevBrowser;
    if (prevChrome === undefined) delete globalThis.chrome;
    else globalThis.chrome = prevChrome;
    if (prevDocument === undefined) delete globalThis.document;
    else globalThis.document = prevDocument;
    if (prevWindow === undefined) delete globalThis.window;
    else globalThis.window = prevWindow;
  }
});

test("block.js re-queries live status on countdown expiry and refreshes overlapping block metadata", async () => {
  const makeEl = () => ({
    textContent: "",
    hidden: false,
    href: "",
    children: [],
    style: { setProperty() {} },
    classList: { toggle() {} },
    replaceChildren(...items) {
      this.children = items;
    },
    toggleAttribute() {},
    setAttribute() {},
    getAttribute(name) {
      return name === "href" ? this.href : null;
    },
    removeAttribute(name) {
      if (name === "href") {
        this.href = "";
      }
    },
    addEventListener() {},
  });

  const elements = {
    "dial-group": makeEl(),
    "countdown-toggle": makeEl(),
    host: makeEl(),
    "block-name": makeEl(),
    block: makeEl(),
    "break-hint": makeEl(),
    quote: makeEl(),
    clock: makeEl(),
    dot: makeEl(),
    remaining: makeEl(),
    until: makeEl(),
    left: makeEl(),
    verdict: makeEl(),
    actions: makeEl(),
    open: makeEl(),
    "go-back": makeEl(),
    "footer-label": makeEl(),
    "status-announcement": makeEl(),
  };

  const prevBrowser = globalThis.browser;
  const prevChrome = globalThis.chrome;
  const prevDocument = globalThis.document;
  const prevWindow = globalThis.window;
  const prevSetInterval = globalThis.setInterval;
  const prevClearInterval = globalThis.clearInterval;
  const prevDateNow = Date.now;

  let nowMs = 1_700_000_000_000;
  Date.now = () => nowMs;

  let intervalCb = null;
  globalThis.setInterval = (cb) => {
    intervalCb = cb;
    return 1;
  };
  globalThis.clearInterval = () => {
    intervalCb = null;
  };

  let queryCount = 0;
  const mock = createFirefoxMock(async (payload) => {
    if (payload.type === "report_block_rendered") {
      return { ok: true };
    }
    if (payload.type === "get_block_context") {
      queryCount += 1;
      if (queryCount === 1) {
        return {
          blocked: true,
          host: "reddit.com",
          targetUrl: "https://reddit.com/r/all",
          connected: true,
          meta: {
            block_name: "Morning Sprint",
            unblock_at: Math.floor(nowMs / 1000) + 10,
            break_available: false,
            message: "First block",
          },
        };
      }
      return {
        blocked: true,
        host: "reddit.com",
        targetUrl: "https://reddit.com/r/all",
        connected: true,
        meta: {
          block_name: "Afternoon Deep Work",
          unblock_at: Math.floor(nowMs / 1000) + 1800,
          break_available: true,
          message: "Overlapping block still active",
        },
      };
    }
    return null;
  });
  mock.env.browser.runtime.onMessage = { addListener: () => {}, removeListener: () => {} };

  globalThis.browser = mock.env.browser;
  delete globalThis.chrome;
  globalThis.window = {
    location: { search: `?host=reddit.com&until=${Math.floor(nowMs / 1000) + 10}` },
    history: { length: 2, back() {} },
  };
  globalThis.document = {
    title: "Blocked — DeepWork",
    visibilityState: "visible",
    getElementById: (id) => elements[id],
    createElement: (tag) => ({ tag }),
    addEventListener: () => {},
  };

  try {
    await import(`../block.js?expiry-overlap=${Date.now()}`);
    await new Promise((resolve) => setTimeout(resolve, 0));

    assert.equal(elements["block-name"].textContent, "Morning Sprint");
    assert.equal(typeof intervalCb, "function");

    // Advance clock past first block's unblock_at and tick countdown.
    nowMs += 15_000;
    intervalCb();
    await new Promise((resolve) => setTimeout(resolve, 0));

    assert.equal(queryCount, 2);
    assert.equal(elements.verdict.textContent, "can wait.");
    assert.equal(elements["block-name"].textContent, "Afternoon Deep Work");
    assert.equal(elements.quote.textContent, "Overlapping block still active");
    assert.equal(elements["break-hint"].hidden, false);
    assert.equal(elements.open.hidden, true);
  } finally {
    Date.now = prevDateNow;
    globalThis.setInterval = prevSetInterval;
    globalThis.clearInterval = prevClearInterval;
    if (prevBrowser === undefined) delete globalThis.browser;
    else globalThis.browser = prevBrowser;
    if (prevChrome === undefined) delete globalThis.chrome;
    else globalThis.chrome = prevChrome;
    if (prevDocument === undefined) delete globalThis.document;
    else globalThis.document = prevDocument;
    if (prevWindow === undefined) delete globalThis.window;
    else globalThis.window = prevWindow;
  }
});
