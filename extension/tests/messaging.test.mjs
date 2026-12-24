import assert from "node:assert/strict";
import test from "node:test";

import { hasRuntimeMessaging, sendRuntimeMessage } from "../src/messaging.js";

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
