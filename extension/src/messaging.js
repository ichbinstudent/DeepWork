/**
 * Cross-browser runtime messaging helper for Chromium and Firefox MV3.
 *
 * Firefox's `browser.runtime.sendMessage` returns a Promise and throws a
 * TypeError if a callback function is passed as the second argument.
 * Chromium's `chrome.runtime.sendMessage` supports callbacks (reporting
 * failures via `chrome.runtime.lastError`) as well as Promises in MV3.
 */

export function hasRuntimeMessaging(env = globalThis) {
  return (
    typeof env?.browser?.runtime?.sendMessage === "function" ||
    typeof env?.chrome?.runtime?.sendMessage === "function"
  );
}

function toError(lastError) {
  if (lastError instanceof Error) {
    return lastError;
  }
  return new Error(lastError?.message || String(lastError));
}

export function sendRuntimeMessage(payload, env = globalThis) {
  const browserRuntime = env?.browser?.runtime;
  if (typeof browserRuntime?.sendMessage === "function") {
    try {
      return Promise.resolve(browserRuntime.sendMessage(payload));
    } catch (err) {
      return Promise.reject(err);
    }
  }

  const chromeRuntime = env?.chrome?.runtime;
  if (typeof chromeRuntime?.sendMessage === "function") {
    return new Promise((resolve, reject) => {
      let settled = false;
      const finish = (fn, value) => {
        if (!settled) {
          settled = true;
          fn(value);
        }
      };

      try {
        const maybePromise = chromeRuntime.sendMessage(payload, (reply) => {
          if (chromeRuntime.lastError) {
            finish(reject, toError(chromeRuntime.lastError));
            return;
          }
          finish(resolve, reply);
        });

        if (maybePromise && typeof maybePromise.then === "function") {
          maybePromise.then(
            (reply) => {
              if (chromeRuntime.lastError) {
                finish(reject, toError(chromeRuntime.lastError));
                return;
              }
              finish(resolve, reply);
            },
            (err) => finish(reject, err),
          );
        }
      } catch (err) {
        finish(reject, err);
      }
    });
  }

  return Promise.reject(new Error("Extension runtime messaging API is unavailable."));
}

export function addRuntimeMessageListener(listener, env = globalThis) {
  const runtime = env?.browser?.runtime || env?.chrome?.runtime;
  if (typeof listener !== "function" || typeof runtime?.onMessage?.addListener !== "function") {
    return () => {};
  }
  runtime.onMessage.addListener(listener);
  return () => {
    runtime.onMessage?.removeListener?.(listener);
  };
}
