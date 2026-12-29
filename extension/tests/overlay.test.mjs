import assert from "node:assert/strict";
import test from "node:test";

/** As much of a page as the question of the Focus Coach needs. */
class FakeElement {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.listeners = {};
    this.style = {};
  }
  append(...children) {
    this.children.push(...children);
  }
  appendChild(child) {
    this.children.push(child);
  }
  attachShadow() {
    this.shadow = new FakeElement("shadow");
    return this.shadow;
  }
  setAttribute() {}
  addEventListener(type, listener) {
    (this.listeners[type] ??= []).push(listener);
  }
  focus() {
    page.focused = this;
  }
  remove() {
    page.root.children = page.root.children.filter((child) => child !== this);
  }
  find(matches) {
    return matches(this) ? this : this.children.map((child) => child.find(matches)).find(Boolean);
  }
}

const page = { root: new FakeElement("html"), keys: [], sent: [], leftFullscreen: 0 };
let receive;

globalThis.document = {
  documentElement: page.root,
  fullscreenElement: null,
  createElement: (tag) => new FakeElement(tag),
  getElementById: (id) => page.root.children.find((child) => child.id === id) ?? null,
  addEventListener: (_type, listener) => page.keys.push(listener),
  removeEventListener: (_type, listener) => {
    page.keys = page.keys.filter((other) => other !== listener);
  },
  exitFullscreen: async () => {
    page.leftFullscreen += 1;
  },
};
globalThis.browser = {
  runtime: {
    onMessage: { addListener: (listener) => (receive = listener) },
    sendMessage: (message) => page.sent.push(message),
  },
};
await import("../src/coach_overlay.js");

function ask() {
  receive({
    type: "deepwork_coach_show_overlay",
    intervention: { id: "frc-1", tab_id: 7, session_intent: "Write the report", display_label: "youtube.com" },
  });
  const host = page.root.children.at(-1);
  return { host, find: (matches) => host.shadow.find(matches) };
}

test("the light colors come after the dark ones, which would win otherwise", () => {
  const css = ask().find((element) => element.tag === "style").textContent;
  const [dark, light] = css.split("@media (prefers-color-scheme: light)");
  const selectors = (text) => [...text.matchAll(/^\s*([^\s{}@/][^{}]*?)\s*\{/gm)].map((match) => match[1]);
  assert.ok(selectors(light).includes(".card"));
  for (const selector of selectors(light)) {
    assert.ok(selectors(dark).includes(selector), `${selector} has dark colors before its light ones`);
  }
  assert.match(light, /\}\s*\}\s*$/, "nothing follows the light colors");
});

test("a key pressed as the question appears does not answer it", () => {
  const { find } = ask();
  assert.equal(page.focused, find((element) => element.className === "card"));
});

test("the page does not take the letters of a note for shortcuts", () => {
  const { host } = ask();
  for (const type of ["keydown", "keypress", "keyup"]) {
    let stopped = false;
    for (const listener of host.listeners[type]) {
      listener({ key: "f", stopPropagation: () => (stopped = true) });
    }
    assert.ok(stopped, type);
  }
});

test("a video that fills the screen does not hide the question", async () => {
  ask();
  assert.equal(page.leftFullscreen, 0);
  document.fullscreenElement = new FakeElement("video");
  const { find } = ask();
  document.fullscreenElement = null;
  assert.equal(page.leftFullscreen, 1);
  // Firefox gives the focus to nothing else before the video has left the screen.
  page.focused = null;
  await new Promise((done) => setTimeout(done));
  assert.equal(page.focused, find((element) => element.className === "card"));
});

test("parking sends the note, and Escape closes the question", () => {
  const { find } = ask();
  find((element) => element.tag === "input").value = "  watch it later ";
  find((element) => element.className === "action btn-primary").listeners.click[0]();
  assert.deepEqual(page.sent.at(-1), {
    type: "coach_overlay_action",
    intervention_id: "frc-1",
    action: { action: "park_and_close", note: "watch it later" },
    tab_id: 7,
  });
  assert.equal(page.root.children.length, 0);

  ask();
  assert.equal(page.keys.length, 1);
  page.keys[0]({ key: "Escape" });
  assert.deepEqual(page.sent.at(-1).action, { action: "dismiss" });
  assert.equal(page.root.children.length, 0);
  assert.equal(page.keys.length, 0);
});
