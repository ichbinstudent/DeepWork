import { hasRuntimeMessaging, sendRuntimeMessage } from "./src/messaging.js";

const badgeEl = document.getElementById("status-badge");
const activeEl = document.getElementById("active-state");
const ruleCountEl = document.getElementById("rule-count");
const fallbackRowEl = document.getElementById("fallback-row");
const hintEl = document.getElementById("hint");

function render(status) {
  if (!status || !status.connected) {
    badgeEl.textContent = "Disconnected";
    badgeEl.className = "badge disconnected";
    activeEl.textContent = "Unavailable";
    ruleCountEl.textContent = "0";
    fallbackRowEl.hidden = true;
    hintEl.textContent =
      "Waiting for deepwork-daemon native messaging host. Make sure the DeepWork service is running and the native host manifest is installed.";
    return;
  }

  badgeEl.textContent = "Connected";
  badgeEl.className = "badge connected";
  activeEl.textContent = status.active ? "Active" : "Idle";
  ruleCountEl.textContent = String(status.dnrRuleCount || status.blockedRuleCount || 0);
  fallbackRowEl.hidden = !status.needsWebNavigationFallback;
  hintEl.textContent =
    "Read-only companion extension. Manage blocks in the DeepWork desktop app.";
}

if (hasRuntimeMessaging()) {
  sendRuntimeMessage({ type: "get_status" })
    .then((reply) => {
      render(reply);
    })
    .catch(() => {
      render(null);
    });
}
