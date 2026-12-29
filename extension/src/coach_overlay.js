/**
 * In-page Shadow-DOM Stage 2 Friction Overlay (injected on demand in Firefox).
 *
 * Preserves 100% of page state (forms, scroll, media) without reloading the tab.
 */
(() => {
  const HOST_ID = "deepwork-coach-overlay-host";
  const api = globalThis.browser ?? globalThis.chrome;
  let activeKeyDown = null;

  function removeExisting() {
    if (activeKeyDown) {
      document.removeEventListener("keydown", activeKeyDown, true);
      activeKeyDown = null;
    }
    const existing = document.getElementById(HOST_ID);
    if (existing) {
      existing.remove();
    }
  }

  function sendAction(interventionId, action, tabId) {
    removeExisting();
    try {
      api.runtime.sendMessage({
        type: "coach_overlay_action",
        intervention_id: interventionId,
        action,
        tab_id: tabId ?? null,
      });
    } catch {
      // Ignore if extension context was invalidated.
    }
  }

  function mountOverlay(intervention) {
    removeExisting();
    if (!intervention || !intervention.id) {
      return;
    }

    const host = document.createElement("div");
    host.id = HOST_ID;
    host.style.cssText =
      "position:fixed;inset:0;z-index:2147483647;display:flex;align-items:center;" +
      "justify-content:center;background:rgba(15,17,21,0.52);backdrop-filter:blur(4px);" +
      "font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;";

    const shadow = host.attachShadow({ mode: "closed" });
    const style = document.createElement("style");
    style.textContent = `
      .card {
        width: min(420px, calc(100vw - 32px));
        background: #1b1e24;
        color: #f3f4f6;
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 16px;
        box-shadow: 0 24px 60px rgba(0, 0, 0, 0.45);
        padding: 20px 22px;
        box-sizing: border-box;
      }
      .card:focus { outline: none; }
      .top {
        display: flex;
        justify-content: space-between;
        align-items: center;
        margin-bottom: 10px;
      }
      .eyebrow {
        font-size: 12px;
        font-weight: 600;
        text-transform: uppercase;
        letter-spacing: 0.06em;
        color: #f5a623;
      }
      .close {
        background: transparent;
        border: none;
        color: inherit;
        opacity: 0.65;
        font-size: 18px;
        cursor: pointer;
        padding: 2px 6px;
        border-radius: 6px;
      }
      .close:hover { opacity: 1; }
      h2 {
        margin: 0 0 8px 0;
        font-size: 18px;
        line-height: 1.35;
      }
      .sub {
        margin: 0 0 14px 0;
        font-size: 13px;
        color: #a9b1c2;
        word-break: break-word;
      }
      input {
        width: 100%;
        box-sizing: border-box;
        padding: 9px 11px;
        margin-bottom: 14px;
        border-radius: 10px;
        border: 1px solid rgba(255, 255, 255, 0.16);
        background: #252a33;
        color: #f3f4f6;
        font-size: 13px;
      }
      .actions {
        display: flex;
        flex-direction: column;
        gap: 8px;
      }
      button.action {
        width: 100%;
        border: none;
        border-radius: 10px;
        padding: 10px 14px;
        font-size: 14px;
        font-weight: 600;
        cursor: pointer;
      }
      .btn-primary {
        background: #3584e4;
        color: #ffffff;
      }
      .btn-primary:hover { filter: brightness(1.08); }
      .btn-secondary {
        background: #2b313c;
        color: #f3f4f6;
      }
      .btn-secondary:hover { filter: brightness(1.1); }
      /* Last, so that it wins over the dark colors above. */
      @media (prefers-color-scheme: light) {
        .card {
          background: #ffffff;
          color: #1a1d24;
          border-color: rgba(0, 0, 0, 0.12);
        }
        .eyebrow { color: #8f5400; }
        .sub { color: #535b6b; }
        input {
          background: #f4f6fa;
          color: #1a1d24;
          border-color: rgba(0, 0, 0, 0.14);
        }
        .btn-secondary {
          background: #e6eaf1;
          color: #1a1d24;
        }
        .btn-secondary:hover { filter: brightness(0.96); }
      }
    `;

    const card = document.createElement("div");
    card.className = "card";
    card.setAttribute("role", "dialog");
    card.setAttribute("aria-modal", "true");
    card.tabIndex = -1;

    const top = document.createElement("div");
    top.className = "top";
    const eyebrow = document.createElement("span");
    eyebrow.className = "eyebrow";
    eyebrow.textContent = "DeepWork Focus Coach";
    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "close";
    closeBtn.setAttribute("aria-label", "Close");
    closeBtn.textContent = "×";
    closeBtn.addEventListener("click", () => {
      sendAction(intervention.id, { action: "dismiss" }, intervention.tab_id);
    });
    top.append(eyebrow, closeBtn);

    const title = document.createElement("h2");
    title.textContent = `Does this belong to “${intervention.session_intent || "your goal"}”?`;

    const sub = document.createElement("p");
    sub.className = "sub";
    sub.textContent = intervention.title
      ? `${intervention.display_label} — ${intervention.title}`
      : intervention.display_label || "";

    // Older services give no advice.
    const tip = document.createElement("p");
    tip.className = "sub";
    tip.textContent = intervention.tip || "";
    tip.hidden = !intervention.tip;

    const noteInput = document.createElement("input");
    noteInput.type = "text";
    noteInput.maxLength = 300;
    noteInput.placeholder = "Short note for the Parking Lot (optional)…";

    const actions = document.createElement("div");
    actions.className = "actions";

    const parkBtn = document.createElement("button");
    parkBtn.type = "button";
    parkBtn.className = "action btn-primary";
    parkBtn.textContent = "Park for later & close";
    parkBtn.addEventListener("click", () => {
      const note = noteInput.value.trim() || null;
      sendAction(
        intervention.id,
        { action: "park_and_close", note },
        intervention.tab_id,
      );
    });

    const snoozeMins = Math.max(1, Number(intervention.snooze_minutes) || 5);
    const snoozeBtn = document.createElement("button");
    snoozeBtn.type = "button";
    snoozeBtn.className = "action btn-secondary";
    snoozeBtn.textContent = `Allow ${snoozeMins} min`;
    snoozeBtn.addEventListener("click", () => {
      sendAction(
        intervention.id,
        { action: "snooze", minutes: snoozeMins },
        intervention.tab_id,
      );
    });

    const belongsBtn = document.createElement("button");
    belongsBtn.type = "button";
    belongsBtn.className = "action btn-secondary";
    belongsBtn.textContent = "Belongs to task";
    belongsBtn.addEventListener("click", () => {
      sendAction(intervention.id, { action: "belongs_to_task" }, intervention.tab_id);
    });

    actions.append(parkBtn, snoozeBtn, belongsBtn);
    card.append(top, title, tip, sub, noteInput, actions);
    shadow.append(style, card);

    activeKeyDown = (e) => {
      if (e.key === "Escape") {
        sendAction(intervention.id, { action: "dismiss" }, intervention.tab_id);
      }
    };
    document.addEventListener("keydown", activeKeyDown, true);
    // The page does not see that a note is being written: YouTube, for one, would take its letters
    // for shortcuts.
    for (const type of ["keydown", "keypress", "keyup"]) {
      host.addEventListener(type, (e) => e.stopPropagation());
    }

    (document.documentElement || document.body).appendChild(host);
    // Not a button: somebody who is typing in the page would press it by accident.
    card.focus();
    // A video that fills the screen would hide the question, and keeps the focus until then.
    if (document.fullscreenElement) {
      document.exitFullscreen().then(() => card.focus(), () => {});
    }
  }

  if (!globalThis.__deepworkCoachOverlayRegistered) {
    globalThis.__deepworkCoachOverlayRegistered = true;
    api.runtime?.onMessage?.addListener((msg) => {
      if (!msg || typeof msg !== "object") {
        return false;
      }
      if (msg.type === "deepwork_coach_show_overlay") {
        mountOverlay(msg.intervention);
      } else if (msg.type === "deepwork_coach_hide_overlay") {
        removeExisting();
      }
      return false;
    });
  }
})();
