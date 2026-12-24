/**
 * Pure countdown pause/resume controller and screen-reader status announcement
 * formatters for the DeepWork browser extension.
 *
 * Kept free of DOM globals so it can be unit-tested directly under Node.js.
 */

import { formatEnd } from "./rules.js";

/**
 * Create a pauseable 1-second interval controller for the block page countdown.
 *
 * When `prefersReducedMotion` is true, the controller starts paused so the page
 * displays the static unblock timestamp without ticking every second.
 */
export function createCountdownController({
  setIntervalFn = globalThis.setInterval,
  clearIntervalFn = globalThis.clearInterval,
  prefersReducedMotion = false,
  intervalMs = 1_000,
  onTick = () => {},
  onStateChange = () => {},
} = {}) {
  let active = false;
  let paused = Boolean(prefersReducedMotion);
  let timer = null;

  function emit() {
    onStateChange({ active, paused });
  }

  function clearTimer() {
    if (timer !== null) {
      clearIntervalFn(timer);
      timer = null;
    }
  }

  function ensureTimer() {
    if (active && !paused && timer === null) {
      timer = setIntervalFn(() => {
        onTick();
      }, intervalMs);
    }
  }

  return {
    /**
     * Synchronize whether a countdown is currently active (e.g. `unblockAt` is
     * in the future). Preserves the user's paused preference across refreshes.
     */
    sync(isActive) {
      active = Boolean(isActive);
      if (!active) {
        clearTimer();
      } else if (paused) {
        clearTimer();
      } else {
        ensureTimer();
      }
      emit();
    },

    /** Pause ticking without clearing the active state. */
    pause() {
      if (paused) {
        return;
      }
      paused = true;
      clearTimer();
      emit();
    },

    /** Resume ticking if a countdown is active, ticking immediately once. */
    resume() {
      if (!paused) {
        return;
      }
      paused = false;
      if (active) {
        onTick();
        ensureTimer();
      }
      emit();
    },

    /** Toggle between paused and running states. */
    toggle() {
      if (paused) {
        this.resume();
      } else {
        this.pause();
      }
      return paused;
    },

    /** Stop the countdown (e.g. when the block ends). */
    stop() {
      active = false;
      clearTimer();
      emit();
    },

    isPaused() {
      return paused;
    },

    isRunning() {
      return timer !== null;
    },
  };
}

/**
 * Format a concise polite live-region summary for `popup.html` after async
 * service-worker status arrives.
 */
export function formatPopupStatusAnnouncement(status) {
  if (!status || !status.connected) {
    return "Service disconnected. Website blocking is unavailable.";
  }
  const state = status.active ? "Active" : "Idle";
  const count = Number(status.dnrRuleCount || status.blockedRuleCount || 0);
  const rulesLabel = count === 1 ? "1 active rule" : `${count} active rules`;
  const modeSuffix = status.needsWebNavigationFallback ? " Navigation fallback enabled." : "";
  return `Service connected. Website blocking is ${state}, ${rulesLabel}.${modeSuffix}`;
}

/**
 * Format a concise polite live-region summary for `block.html` when async block
 * context resolves (kept free of per-second countdown text).
 */
export function formatBlockStatusAnnouncement(host, meta, now = Date.now() / 1000) {
  const displayHost = host && host !== "this site" ? host.replace(/^www\./, "") : "This site";
  const parts = [`${displayHost} is blocked`];
  if (meta?.block_name) {
    parts[0] += ` by ${meta.block_name}`;
  }
  parts[0] += ".";
  if (typeof meta?.unblock_at === "number" && Number.isFinite(meta.unblock_at) && meta.unblock_at > now) {
    const end = formatEnd(meta.unblock_at, now);
    if (end) {
      parts.push(`Unblocks at ${end}.`);
    }
  }
  if (meta?.break_available) {
    parts.push("A break is available in DeepWork.");
  }
  return parts.join(" ");
}
