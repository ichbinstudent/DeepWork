import { formatPopupStatusAnnouncement } from "./src/countdown.js";
import { hasRuntimeMessaging, sendRuntimeMessage } from "./src/messaging.js";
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
const statusAnnouncementEl = document.getElementById("status-announcement");

function announce(message) {
  if (statusAnnouncementEl) {
    statusAnnouncementEl.textContent = message;
  }
}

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

async function safeSendRuntimeMessage(payload) {
  if (!hasRuntimeMessaging()) {
    return null;
  }
  try {
    return (await sendRuntimeMessage(payload)) ?? null;
  } catch {
    return null;
  }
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
    if (errorSummaryEl) {
      errorSummaryEl.textContent = summary;
    }
    if (errorDetailEl) {
      if (detail) {
        errorDetailEl.textContent = `Details: ${detail}`;
        errorDetailEl.hidden = false;
      } else {
        errorDetailEl.textContent = "";
        errorDetailEl.hidden = true;
      }
    }
    if (copyIdBtn) {
      copyIdBtn.hidden = !currentExtensionId;
    }
    if (troubleshootEl) {
      troubleshootEl.hidden = false;
    }
    if (hintEl) {
      hintEl.textContent =
        "DeepWork isn't answering. Make sure it is installed and its service is running.";
      hintEl.hidden = Boolean(troubleshootEl);
    }
    announce(formatPopupStatusAnnouncement(status));
    return;
  }

  badgeEl.textContent = "Connected";
  badgeEl.className = "badge connected";
  activeEl.textContent = status.active ? "Active" : "Idle";
  ruleCountEl.textContent = String(status.dnrRuleCount || status.blockedRuleCount || 0);
  fallbackRowEl.hidden = !status.needsWebNavigationFallback;
  if (troubleshootEl) {
    troubleshootEl.hidden = true;
  }
  if (hintEl) {
    hintEl.hidden = false;
    hintEl.textContent =
      "Shows DeepWork's own page on blocked websites. Manage your blocks in the DeepWork app.";
  }
  announce(formatPopupStatusAnnouncement(status));
}

async function refreshStatus() {
  const status = await safeSendRuntimeMessage({ type: "get_status" });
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
  await safeSendRuntimeMessage({ type: "retry_connection" });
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
