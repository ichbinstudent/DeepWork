import {
  DEFAULT_QUOTE,
  formatDuration,
  formatTime,
  parseBlockPageParams,
} from "./src/rules.js";

const api = globalThis.browser ?? globalThis.chrome;

const hostEl = document.getElementById("host");
const cardEl = document.getElementById("card");
const blockNameEl = document.getElementById("block-name");
const timeRowEl = document.getElementById("time-row");
const unblockTimeEl = document.getElementById("unblock-time");
const breakHintEl = document.getElementById("break-hint");
const quoteEl = document.getElementById("quote");

let activeUnblockAt = null;
let countdownTimer = null;

function renderCountdown() {
  if (typeof activeUnblockAt !== "number" || !Number.isFinite(activeUnblockAt)) {
    timeRowEl.hidden = true;
    return;
  }
  const nowSecs = Date.now() / 1000;
  const remainingSecs = activeUnblockAt - nowSecs;
  if (remainingSecs <= 0) {
    timeRowEl.hidden = true;
    if (countdownTimer !== null) {
      clearInterval(countdownTimer);
      countdownTimer = null;
    }
    return;
  }
  const remaining = formatDuration(remainingSecs);
  const at = formatTime(activeUnblockAt);
  unblockTimeEl.textContent = at ? `in ${remaining} (at ${at})` : `in ${remaining}`;
  timeRowEl.hidden = false;
}

function render(host, meta) {
  hostEl.textContent = host || "this site";

  if (meta && meta.block_name) {
    blockNameEl.textContent = meta.block_name;
    cardEl.hidden = false;
    activeUnblockAt = typeof meta.unblock_at === "number" ? meta.unblock_at : null;
    renderCountdown();
    if (activeUnblockAt !== null && countdownTimer === null) {
      countdownTimer = setInterval(renderCountdown, 1_000);
    }
    breakHintEl.hidden = !meta.break_available;
  } else {
    cardEl.hidden = true;
    breakHintEl.hidden = true;
  }

  const customMsg = meta?.message?.trim();
  quoteEl.textContent = customMsg || DEFAULT_QUOTE;
}

const initial = parseBlockPageParams(window.location.search);
render(initial.host, initial.meta);

// Notify the background worker so the daemon suppresses duplicate desktop
// notifications, and refresh live metadata when available.
if (api?.runtime?.sendMessage) {
  if (initial.host && initial.host !== "this site") {
    try {
      api.runtime.sendMessage({
        type: "report_block_rendered",
        host: initial.host,
      });
    } catch {
      // Ignore if opened outside an extension context (e.g. local preview).
    }
    try {
      api.runtime.sendMessage(
        { type: "get_block_context", host: initial.host },
        (reply) => {
          if (reply && reply.meta) {
            render(initial.host, reply.meta);
          }
        },
      );
    } catch {
      // Ignore outside extension context.
    }
  }
}
