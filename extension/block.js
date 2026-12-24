import {
  DEFAULT_QUOTE,
  formatCountdown,
  formatEnd,
  parseBlockPageParams,
} from "./src/rules.js";

const api = globalThis.browser ?? globalThis.chrome;

const byId = (id) => document.getElementById(id);

let unblockAt = null;
let countdownTimer = null;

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
    renderEnd();
  }
}

function renderEnd() {
  clearInterval(countdownTimer);
  countdownTimer = null;
  byId("verdict").textContent = "is open again.";
  byId("quote").textContent = "Your block has ended.";
  byId("break-hint").hidden = true;
  if (initial.host && initial.host !== "this site") {
    byId("open").href = `https://${initial.host}/`;
    byId("open").hidden = false;
  }
}

function render(host, meta) {
  const known = host && host !== "this site";
  // Long names break after a dot.
  const parts = known ? host.replace(/^www\./, "").split(/(?<=\.)/) : ["This site"];
  byId("host").replaceChildren(...parts.flatMap((part) => [part, document.createElement("wbr")]));
  byId("block-name").textContent = meta?.block_name || "";
  byId("block").hidden = !meta?.block_name;
  byId("break-hint").hidden = !meta?.break_available;
  byId("quote").textContent = meta?.message?.trim() || DEFAULT_QUOTE;
  unblockAt = Number.isFinite(meta?.unblock_at) ? meta.unblock_at : null;
  renderCountdown();
  if (unblockAt !== null && countdownTimer === null) {
    countdownTimer = setInterval(renderCountdown, 1_000);
  }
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
