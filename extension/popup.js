import { describeConnectionError } from "./src/popup_helpers.js";

const api = globalThis.browser ?? globalThis.chrome;

const badgeEl = document.getElementById("status-badge");
const activeEl = document.getElementById("active-state");
const ruleCountEl = document.getElementById("rule-count");
const fallbackRowEl = document.getElementById("fallback-row");
const troubleshootEl = document.getElementById("troubleshoot-box");
const errorSummaryEl = document.getElementById("error-summary");
const errorDetailEl = document.getElementById("error-detail");
const retryBtn = document.getElementById("retry-btn");
const copyIdBtn = document.getElementById("copy-id-btn");
const feedbackEl = document.getElementById("action-feedback");
const hintEl = document.getElementById("hint");

let currentExtensionId = "";
let feedbackTimer = null;

function showFeedback(message) {
  if (!feedbackEl) {
    return;
  }
  feedbackEl.textContent = message;
  feedbackEl.hidden = !message;
  if (feedbackTimer !== null) {
    clearTimeout(feedbackTimer);
    feedbackTimer = null;
  }
  if (message) {
    feedbackTimer = setTimeout(() => {
      feedbackEl.hidden = true;
      feedbackTimer = null;
    }, 3000);
  }
}

function sendRuntimeMessage(payload) {
  return new Promise((resolve) => {
    if (!api?.runtime?.sendMessage) {
      resolve(null);
      return;
    }
    try {
      const maybePromise = api.runtime.sendMessage(payload, (reply) => {
        resolve(reply ?? null);
      });
      if (maybePromise && typeof maybePromise.then === "function") {
        maybePromise.then((reply) => resolve(reply ?? null)).catch(() => resolve(null));
      }
    } catch {
      resolve(null);
    }
  });
}

function render(status) {
  currentExtensionId = status?.extensionId || api?.runtime?.id || "";

  if (!status || !status.connected) {
    badgeEl.textContent = "Disconnected";
    badgeEl.className = "badge disconnected";
    activeEl.textContent = "Unavailable";
    ruleCountEl.textContent = "0";
    fallbackRowEl.hidden = true;

    const { summary, detail } = describeConnectionError(status?.lastError);
    errorSummaryEl.textContent = summary;
    if (detail) {
      errorDetailEl.textContent = `Details: ${detail}`;
      errorDetailEl.hidden = false;
    } else {
      errorDetailEl.textContent = "";
      errorDetailEl.hidden = true;
    }
    copyIdBtn.hidden = !currentExtensionId;
    troubleshootEl.hidden = false;
    hintEl.hidden = true;
    return;
  }

  badgeEl.textContent = "Connected";
  badgeEl.className = "badge connected";
  activeEl.textContent = status.active ? "Active" : "Idle";
  ruleCountEl.textContent = String(status.dnrRuleCount || status.blockedRuleCount || 0);
  fallbackRowEl.hidden = !status.needsWebNavigationFallback;
  troubleshootEl.hidden = true;
  hintEl.hidden = false;
  hintEl.textContent =
    "Read-only companion extension. Manage blocks in the DeepWork desktop app.";
}

async function refreshStatus() {
  const status = await sendRuntimeMessage({ type: "get_status" });
  render(status);
}

async function copyText(text) {
  if (navigator.clipboard?.writeText) {
    await navigator.clipboard.writeText(text);
    return;
  }
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.opacity = "0";
  document.body.appendChild(area);
  area.select();
  document.execCommand("copy");
  document.body.removeChild(area);
}

retryBtn?.addEventListener("click", async () => {
  retryBtn.disabled = true;
  showFeedback("Reconnecting…");
  await sendRuntimeMessage({ type: "retry_connection" });
  setTimeout(async () => {
    await refreshStatus();
    retryBtn.disabled = false;
  }, 600);
});

copyIdBtn?.addEventListener("click", async () => {
  if (!currentExtensionId) {
    showFeedback("Extension ID is unavailable.");
    return;
  }
  try {
    await copyText(currentExtensionId);
    showFeedback("Extension ID copied.");
  } catch {
    showFeedback(`Extension ID: ${currentExtensionId}`);
  }
});

refreshStatus();
