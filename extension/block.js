import {
  addRuntimeMessageListener,
  hasRuntimeMessaging,
  sendRuntimeMessage,
} from "./src/messaging.js";
import {
  DEFAULT_QUOTE,
  formatCountdown,
  formatEnd,
  isKnownHost,
  parseBlockPageParams,
  resolveSafeTargetUrl,
} from "./src/rules.js";
import {
  createCountdownController,
  formatBlockStatusAnnouncement,
} from "./src/countdown.js";

const byId = (id) => document.getElementById(id);

let unblockAt = null;
let currentHost = "this site";
let currentTargetUrl = null;
let currentBlocked = true;
let reportedHost = null;
let lastExpiredUnblockAt = null;
let suppressExpiryQuery = false;

function announce(message) {
  const el = byId("status-announcement");
  if (el) {
    el.textContent = message;
  }
}

function canGoBack() {
  return (
    typeof window !== "undefined" &&
    typeof window.history?.length === "number" &&
    window.history.length > 1
  );
}

function formatDisplayHost(host) {
  return isKnownHost(host) ? host.replace(/^www\./, "") : "This site";
}

function renderHost(host) {
  const known = isKnownHost(host);
  // Long names break after a dot.
  const parts = known ? host.replace(/^www\./, "").split(/(?<=\.)/) : ["This site"];
  byId("host")?.replaceChildren(...parts.flatMap((part) => [part, document.createElement("wbr")]));
}

function syncActionBar({ blocked, targetUrl }) {
  const openEl = byId("open");
  const goBackEl = byId("go-back");
  const actionsEl = byId("actions");

  const safeUrl = blocked ? null : resolveSafeTargetUrl(targetUrl, currentHost);
  if (openEl) {
    if (safeUrl) {
      openEl.href = safeUrl;
      openEl.hidden = false;
    } else {
      openEl.hidden = true;
      openEl.removeAttribute?.("href");
    }
  }

  const showGoBack = (blocked || !safeUrl) && canGoBack();
  if (goBackEl) {
    goBackEl.hidden = !showGoBack;
  }

  if (actionsEl) {
    const openVisible = Boolean(openEl && !openEl.hidden);
    const goBackVisible = Boolean(goBackEl && !goBackEl.hidden);
    actionsEl.hidden = !openVisible && !goBackVisible;
  }
}

function reportBlockIfKnown(host) {
  if (!hasRuntimeMessaging() || !isKnownHost(host) || reportedHost === host) {
    return;
  }
  reportedHost = host;
  sendRuntimeMessage({
    type: "report_block_rendered",
    host,
  }).catch(() => {
    // Ignore if opened outside an extension context (e.g. local preview).
  });
}

const prefersReducedMotion =
  typeof window.matchMedia === "function" &&
  window.matchMedia("(prefers-reduced-motion: reduce)").matches;

const countdown = createCountdownController({
  prefersReducedMotion,
  onTick: renderCountdown,
  onStateChange: ({ active, paused }) => {
    const toggleBtn = byId("countdown-toggle");
    if (toggleBtn) {
      toggleBtn.hidden = !active;
      toggleBtn.textContent = paused ? "Show countdown" : "Hide countdown";
    }
    byId("dial-group")?.classList.toggle("is-paused", paused);
  },
});

byId("countdown-toggle")?.addEventListener?.("click", () => {
  countdown.toggle();
});

byId("go-back")?.addEventListener?.("click", () => {
  window.history?.back?.();
});

byId("open")?.addEventListener?.("click", (event) => {
  const openEl = byId("open");
  const candidate = openEl?.getAttribute?.("href") ?? openEl?.href ?? "";
  const safeUrl = resolveSafeTargetUrl(candidate, "");
  if (!safeUrl) {
    event?.preventDefault?.();
  }
});

function renderCountdown() {
  const remaining = unblockAt === null ? null : unblockAt - Date.now() / 1000;
  const running = remaining !== null && remaining > 0;
  byId("clock").hidden = !running;
  byId("dot").toggleAttribute("hidden", running);
  if (running) {
    byId("remaining").textContent = formatCountdown(remaining);
    byId("until").textContent = `until ${formatEnd(unblockAt)}`;
    // The ring is full until the last hour.
    byId("left").style.setProperty("--left", Math.min(remaining / 36, 100));
  } else if (remaining !== null) {
    countdown.stop();
    if (!suppressExpiryQuery) {
      if (hasRuntimeMessaging()) {
        if (unblockAt !== lastExpiredUnblockAt) {
          lastExpiredUnblockAt = unblockAt;
          refreshBlockContext({ announceUpdate: true, fallbackUnblock: true });
        }
      } else {
        renderUnblocked(currentHost, currentTargetUrl);
      }
    }
  }
  return running;
}

function renderUnblocked(host, targetUrl) {
  currentBlocked = false;
  unblockAt = null;
  countdown.stop();
  renderHost(host);
  const dialGroup = byId("dial-group");
  if (dialGroup) {
    dialGroup.hidden = true;
  }
  byId("clock").hidden = true;
  byId("verdict").textContent = "is open again.";
  byId("quote").textContent = "Your block has ended.";
  byId("break-hint").hidden = true;
  byId("block").hidden = true;
  const footerLabel = byId("footer-label");
  if (footerLabel) {
    footerLabel.textContent = "DeepWork";
  }
  if (typeof document !== "undefined" && "title" in document) {
    document.title = "Unblocked — DeepWork";
  }
  syncActionBar({ blocked: false, targetUrl });
  announce(`${formatDisplayHost(host)} is open again. Your block has ended.`);
}

function renderBlocked(host, meta, { announceUpdate = false, checkExpiry = true } = {}) {
  currentBlocked = true;
  renderHost(host);
  const dialGroup = byId("dial-group");
  if (dialGroup) {
    dialGroup.hidden = false;
  }
  byId("verdict").textContent = "can wait.";
  byId("block-name").textContent = meta?.block_name || "";
  byId("block").hidden = !meta?.block_name;
  byId("break-hint").hidden = !meta?.break_available;
  byId("quote").textContent = meta?.message?.trim() || DEFAULT_QUOTE;
  const footerLabel = byId("footer-label");
  if (footerLabel) {
    footerLabel.textContent = "Blocked by DeepWork";
  }
  if (typeof document !== "undefined" && "title" in document) {
    document.title = "Blocked — DeepWork";
  }
  syncActionBar({ blocked: true, targetUrl: null });
  unblockAt = Number.isFinite(meta?.unblock_at) ? meta.unblock_at : null;
  if (unblockAt !== null && unblockAt > Date.now() / 1000) {
    lastExpiredUnblockAt = null;
  }
  const prevSuppress = suppressExpiryQuery;
  suppressExpiryQuery = !checkExpiry;
  const isActive = renderCountdown();
  suppressExpiryQuery = prevSuppress;
  countdown.sync(isActive);
  if (announceUpdate) {
    announce(formatBlockStatusAnnouncement(host, meta));
  }
}

function refreshBlockContext({ announceUpdate = false, fallbackUnblock = false } = {}) {
  if (!hasRuntimeMessaging()) {
    if (fallbackUnblock) {
      renderUnblocked(currentHost, currentTargetUrl);
    }
    return Promise.resolve();
  }

  const requestHost = isKnownHost(currentHost) ? currentHost : "";
  return sendRuntimeMessage({
    type: "get_block_context",
    host: requestHost,
  })
    .then((reply) => {
      if (!reply || typeof reply !== "object") {
        if (fallbackUnblock) {
          renderUnblocked(currentHost, currentTargetUrl);
        }
        return;
      }

      if (isKnownHost(reply.host)) {
        currentHost = reply.host;
      }
      currentTargetUrl = resolveSafeTargetUrl(reply.targetUrl, currentHost);

      if (reply.blocked === false) {
        renderUnblocked(currentHost, currentTargetUrl);
        return;
      }

      reportBlockIfKnown(currentHost);

      if (reply.meta) {
        renderBlocked(currentHost, reply.meta, { announceUpdate, checkExpiry: false });
      } else if (isKnownHost(reply.host)) {
        renderHost(currentHost);
        if (!currentBlocked) {
          syncActionBar({ blocked: false, targetUrl: currentTargetUrl });
        }
      }
    })
    .catch(() => {
      // Ignore outside extension context, or fall back to unblocked on expiry.
      if (fallbackUnblock) {
        renderUnblocked(currentHost, currentTargetUrl);
      }
    });
}

const initial = parseBlockPageParams(window.location.search);
currentHost = initial.host;
currentTargetUrl = resolveSafeTargetUrl(null, currentHost);
const initialExpired =
  Number.isFinite(initial.meta?.unblock_at) && initial.meta.unblock_at <= Date.now() / 1000;

renderBlocked(currentHost, initial.meta, { checkExpiry: !hasRuntimeMessaging() });

if (hasRuntimeMessaging()) {
  reportBlockIfKnown(currentHost);
  refreshBlockContext({ announceUpdate: true, fallbackUnblock: initialExpired });

  addRuntimeMessageListener((msg) => {
    if (msg?.type === "block_state_changed") {
      refreshBlockContext({ announceUpdate: true });
    }
  });
}

document.addEventListener?.("visibilitychange", () => {
  if (document.visibilityState === "visible") {
    refreshBlockContext({ announceUpdate: false });
  }
});
