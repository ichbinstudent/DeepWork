/**
 * Pure Focus Coach helpers for the DeepWork MV3 browser companion extension.
 *
 * Kept free of browser globals so it can be unit-tested directly under Node.js.
 */

import { normalizeHost } from "./rules.js";

export const IDLE_POLL_INTERVAL_MS = 10_000;
export const COACH_ACTIVE_POLL_INTERVAL_MS = 2_000;
export const COACH_INTERVENTION_POLL_INTERVAL_MS = 500;
export const MAX_COACH_TITLE_CHARS = 256;

/**
 * Compute the native-messaging sync cadence based on live Focus Coach state.
 *
 * - Idle / no Coach session: 10s (standard heartbeat)
 * - Active Coach session: 2s (responsive drift detection)
 * - Active Stage 2 prompt open (e.g. Chromium desktop modal): 500ms so
 *   "Park & close" closes the target tab almost immediately over the open port.
 */
export function computePollIntervalMs(coachState) {
  if (!coachState || !coachState.active) {
    return IDLE_POLL_INTERVAL_MS;
  }
  if (coachState.pending_intervention) {
    return COACH_INTERVENTION_POLL_INTERVAL_MS;
  }
  return COACH_ACTIVE_POLL_INTERVAL_MS;
}

/**
 * Strip embedded credentials from an HTTP(S) URL before handing it to the
 * local daemon (used only in memory / Parking Lot).
 */
export function sanitizeTabUrl(rawUrl) {
  if (typeof rawUrl !== "string" || !rawUrl.trim()) {
    return null;
  }
  try {
    const parsed = new URL(rawUrl.trim());
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    parsed.username = "";
    parsed.password = "";
    return parsed.href;
  } catch {
    return null;
  }
}

/**
 * Build a sanitized `coach_tab_event` payload from a browser `Tab` object, or
 * return `null` for non-HTTP(S) pages (`chrome://`, `about:`, `file://`, etc.).
 */
export function parseTabTelemetry(tab, browser, version, eventKind = "activated") {
  if (!tab || typeof tab.id !== "number" || tab.id < 0) {
    return null;
  }
  const safeUrl = sanitizeTabUrl(tab.url);
  if (!safeUrl) {
    return null;
  }
  let domain = "";
  try {
    const host = normalizeHost(new URL(safeUrl).hostname);
    domain = host.startsWith("www.") ? host.slice(4) : host;
  } catch {
    return null;
  }
  if (!domain) {
    return null;
  }
  const title =
    typeof tab.title === "string"
      ? tab.title.replace(/[\u0000-\u001f\u007f]/g, " ").trim().slice(0, MAX_COACH_TITLE_CHARS)
      : "";
  return {
    cmd: "coach_tab_event",
    tab_id: tab.id,
    domain,
    url: safeUrl,
    title,
    browser,
    version,
    event_kind: eventKind,
  };
}

/**
 * Whether this browser renders Stage 2 nudges via the in-page Shadow-DOM
 * overlay (Firefox, which already carries host permissions) instead of the
 * GTK desktop modal (Chromium).
 */
export function shouldInjectBrowserOverlay(browser, intervention) {
  return (
    browser === "firefox" &&
    Boolean(intervention) &&
    Boolean(intervention.in_browser_overlay) &&
    typeof intervention.tab_id === "number" &&
    intervention.tab_id >= 0
  );
}

/**
 * Derive toolbar badge presentation for Stage 1 ambient hints.
 */
export function coachBadgeForState(coachState) {
  if (!coachState || !coachState.active) {
    return { text: "", color: null };
  }
  const state = coachState.visual_state;
  if (state === "ambient_drift" || state === "high_switching" || state === "friction") {
    return { text: "!", color: "#f5a623" };
  }
  return { text: "", color: null };
}
