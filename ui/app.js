// Draws what the Rust side reports and forwards what the user does. Holds no secrets.
const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);

const NEXT_CODE_AT = 5; // show the upcoming code during the last N seconds
const rows = new Map(); // account id -> <li>
let state = null;
let dragging = false;

// ---- helpers ----

function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k in el && k !== "list") el[k] = v;
    else el.setAttribute(k, v);
  }
  el.append(...children.filter((c) => c != null));
  return el;
}

function icon(name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const use = document.createElementNS("http://www.w3.org/2000/svg", "use");
  use.setAttribute("href", "#i-" + name);
  svg.append(use);
  svg.setAttribute("aria-hidden", "true");
  return svg;
}

let toastTimer;
function toast(text, ms = 2500) {
  if (!text) return;
  const el = $("toast");
  el.textContent = text;
  // Re-opening the popover puts it above any dialog
  el.hidePopover();
  el.showPopover();
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.hidePopover(), ms);
}

/** Runs a command, shows its message or error, and redraws. An empty error means "cancelled". */
async function run(command, args) {
  try {
    const message = await invoke(command, args);
    if (typeof message === "string") toast(message, 3000);
    return true;
  } catch (e) {
    toast(String(e), 4500);
    return false;
  } finally {
    await refresh();
  }
}

/** Opens a dialog. Closing it (button, back, Escape, tap outside) always removes it. */
function show(kind, ...children) {
  const dialog = h("dialog", { className: kind }, ...children);
  dialog.addEventListener("close", () => dialog.remove());
  dialog.addEventListener("click", (e) => {
    if (e.target !== dialog) return;
    const r = dialog.getBoundingClientRect();
    if (e.clientY < r.top || e.clientY > r.bottom || e.clientX < r.left || e.clientX > r.right) dialog.close();
  });
  document.body.append(dialog);
  dialog.showModal();
  return dialog;
}

function item(name, label, action, className = "") {
  return h("button", {
    className: "item " + className,
    onclick: (e) => { e.currentTarget.closest("dialog").close(); action(); },
  }, icon(name), label);
}

function actions(...buttons) {
  return h("div", { className: "actions" }, ...buttons.map(([label, onclick, className = ""]) =>
    h("button", { type: "button", className, onclick }, label)));
}

const close = (e) => e.currentTarget.closest("dialog").close();

function readFile(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result.split(",")[1] ?? "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

function pickFiles(props, onpick) {
  const input = h("input", { type: "file", ...props, onchange: () => input.files.length && onpick([...input.files]) });
  input.click();
}

// ---- list ----

const group = (code) => code.length < 6 ? code : code.slice(0, Math.floor(code.length / 2)) + " " + code.slice(Math.floor(code.length / 2));

function makeRow(id) {
  const li = h("li", { className: "row" });
  li.innerHTML = `
    <div class="swipe options"><svg><use href="#i-more"/></svg>Options</div>
    <div class="swipe delete">Delete<svg><use href="#i-trash"/></svg></div>
    <div class="card">
      <button class="copy">
        <div class="who"><b dir="auto"></b><span dir="auto"></span></div>
        <div class="digits"><span class="code"></span><span class="next" hidden></span></div>
      </button>
      <div class="ring" aria-hidden="true"><svg viewBox="0 0 38 38"><circle class="track" cx="19" cy="19" r="16"/><circle class="left" cx="19" cy="19" r="16" pathLength="100"/></svg><span></span></div>
      <button class="grip" aria-label="Reorder: drag, or use the arrow keys"><svg><use href="#i-grip"/></svg></button>
    </div>`;
  li.dataset.id = id;
  li.querySelector(".copy").onclick = () => run("copy_code", { id });
  li.oncontextmenu = (e) => { e.preventDefault(); if (e.pointerType !== "touch") showOptions(id); };
  addSwipe(li, id);
  addReorder(li);
  return li;
}

function setText(el, text) {
  if (el.textContent !== text) el.textContent = text;
}

function draw() {
  const query = $("search").value.trim().toLowerCase();
  const seen = new Set();
  let shown = 0;
  for (const acc of state.accounts) {
    seen.add(acc.id);
    let li = rows.get(acc.id);
    if (!li) rows.set(acc.id, (li = makeRow(acc.id)));
    const prefix = acc.issuer + ":";
    const named = acc.issuer && acc.id.startsWith(prefix) && acc.id.length > prefix.length;
    setText(li.querySelector("b"), named ? acc.issuer : acc.id);
    setText(li.querySelector(".who span"), named ? acc.id.slice(prefix.length).trim() : acc.issuer === acc.id ? "" : acc.issuer);
    setText(li.querySelector(".code"), group(acc.code));
    const ending = acc.remaining <= NEXT_CODE_AT;
    li.classList.toggle("ending", ending);
    li.querySelector(".next").hidden = !ending;
    setText(li.querySelector(".next"), "next\n" + group(acc.next));
    setText(li.querySelector(".ring span"), String(acc.remaining));
    li.querySelector(".left").style.strokeDashoffset = 100 - (acc.remaining / acc.period) * 100;
    li.hidden = !!query && !acc.id.toLowerCase().includes(query) && !acc.issuer.toLowerCase().includes(query);
    // Reordering a filtered list would be confusing
    li.querySelector(".grip").hidden = !!query;
    if (!li.hidden) shown++;
  }
  for (const [id, li] of rows) if (!seen.has(id)) { li.remove(); rows.delete(id); }
  if (!dragging) {
    state.accounts.forEach((acc, i) => {
      const li = rows.get(acc.id);
      if ($("list").children[i] !== li) $("list").insertBefore(li, $("list").children[i] ?? null);
    });
  }
  $("empty").hidden = shown > 0;
  $("hint").hidden = shown === 0;
  setText($("empty"), query ? "No matches" : "No accounts yet. Tap Add to set one up.");
}

function addSwipe(li, id) {
  const card = li.querySelector(".card");
  let start = null, dx = 0, swiped = false, hold;
  const reset = () => {
    clearTimeout(hold);
    start = null;
    dx = 0;
    li.classList.remove("moving");
    card.style.transform = "";
    setTimeout(() => { if (!start) li.classList.remove("left", "right"); }, 200);
  };
  card.addEventListener("pointerdown", (e) => {
    if (e.button || e.target.closest(".grip")) return;
    start = e;
    swiped = false;
    hold = setTimeout(() => { swiped = true; reset(); showOptions(id); }, 500);
  });
  card.addEventListener("pointermove", (e) => {
    if (!start) return;
    dx = e.clientX - start.clientX;
    if (Math.hypot(dx, e.clientY - start.clientY) > 10) clearTimeout(hold);
    if (!swiped && Math.abs(dx) > 10) {
      swiped = true;
      card.setPointerCapture(e.pointerId);
      li.classList.add("moving");
    }
    if (swiped) {
      card.style.transform = `translateX(${dx}px)`;
      li.classList.toggle("right", dx > 0);
      li.classList.toggle("left", dx < 0);
    }
  });
  card.addEventListener("pointerup", () => {
    if (!start) return;
    const part = swiped ? dx / card.offsetWidth : 0;
    reset();
    if (part > 0.25) showOptions(id);
    else if (part < -0.4) confirmDelete(id);
  });
  card.addEventListener("pointercancel", reset);
  // A swipe or long press isn't a tap
  card.addEventListener("click", (e) => { if (swiped) { e.stopPropagation(); swiped = false; } }, true);
}

const saveOrder = () => run("reorder", { ids: [...$("list").children].map((li) => li.dataset.id) });

function addReorder(li) {
  const grip = li.querySelector(".grip");
  let startY;
  grip.addEventListener("pointerdown", (e) => {
    grip.setPointerCapture(e.pointerId);
    dragging = true;
    startY = e.clientY;
    li.classList.add("dragging");
  });
  grip.addEventListener("pointermove", (e) => {
    if (!li.classList.contains("dragging")) return;
    const { previousElementSibling: prev, nextElementSibling: next } = li;
    const step = li.offsetHeight + 8;
    const dy = e.clientY - startY;
    // Moving the neighbour, not the dragged row, keeps the pointer captured
    if (next && dy > step / 2) { li.before(next); startY += step; }
    else if (prev && dy < -step / 2) { li.after(prev); startY -= step; }
    li.style.transform = `translateY(${e.clientY - startY}px)`;
  });
  const drop = async () => {
    if (!li.classList.contains("dragging")) return;
    li.classList.remove("dragging");
    li.style.transform = "";
    await invokeOrder();
  };
  const invokeOrder = async () => {
    try { await invoke("reorder", { ids: [...$("list").children].map((el) => el.dataset.id) }); }
    catch (e) { toast(String(e), 4500); }
    dragging = false;
    await refresh();
  };
  grip.addEventListener("pointerup", drop);
  grip.addEventListener("pointercancel", drop);
  grip.addEventListener("keydown", async (e) => {
    if (e.key === "ArrowUp" && li.previousElementSibling) li.previousElementSibling.before(li);
    else if (e.key === "ArrowDown" && li.nextElementSibling) li.nextElementSibling.after(li);
    else return;
    e.preventDefault();
    await saveOrder();
    grip.focus();
  });
}

// ---- account dialogs ----

function showOptions(id) {
  const acc = state.accounts.find((a) => a.id === id);
  if (!acc) return;
  show("sheet",
    h("h2", { dir: "auto" }, id),
    h("p", {}, acc.details),
    item("copy", "Copy code", () => run("copy_code", { id })),
    item("edit", "Rename", () => showRename(id)),
    item("top", "Move to top", () => { $("list").prepend(rows.get(id)); saveOrder(); }),
    item("qr", "Show QR code", () => showQr(id, "standard")),
    item("share", "Export", () => showExport(id)),
    item("trash", "Delete", () => confirmDelete(id), "danger"));
}

function confirmDelete(id) {
  show("",
    h("h2", {}, "Remove this account?"),
    h("p", { dir: "auto" }, `The codes for “${id}” will be gone from this phone.`),
    actions(["Cancel", close], ["Remove", (e) => { close(e); run("remove", { id }); }, "danger"]));
}

function form(title, fields, label, onsubmit) {
  const dialog = show("", h("form", { onsubmit: (e) => { e.preventDefault(); onsubmit(dialog); } },
    h("h2", {}, title), ...fields,
    h("div", { className: "actions" },
      h("button", { type: "button", onclick: close }, "Cancel"),
      h("button", { type: "submit" }, label))));
  return dialog;
}

function showRename(id) {
  const input = h("input", { value: id, dir: "auto", autocomplete: "off" });
  form("Rename", [h("label", { className: "field" }, "Name", input)], "Save", (dialog) => {
    dialog.close();
    run("rename", { id, name: input.value });
  });
  input.focus();
}

// ---- export and backup ----

const FORMAT_NOTES = {
  standard: "otpauth:// links, one per account. Works with any authenticator app, including this one.",
  google: "Google migration codes, up to 10 accounts each. In Google Authenticator: Transfer accounts → Import accounts.",
};

/** Exports one account (id) or all of them (null), in either format. */
function showExport(id) {
  let format = "standard";
  const note = h("p", {}, FORMAT_NOTES[format]);
  const choice = (value, label) => h("label", {},
    h("input", { type: "radio", name: "format", value, checked: value === format, onchange: () => { format = value; note.textContent = FORMAT_NOTES[value]; } }),
    h("span", {}, label));
  show("sheet",
    h("h2", { dir: "auto" }, id === null ? "Export all accounts" : `Export ${id}`),
    h("div", { className: "segmented" }, choice("standard", "Standard"), choice("google", "Google Authenticator")),
    note,
    h("p", {}, "Exports aren't encrypted: anyone who gets one can generate your codes."),
    item("qr", id === null ? "Show QR codes" : "Show QR code", () => showQr(id, format)),
    item("copy", id === null ? "Copy links" : "Copy link", () => run("export_text", { id, format, toFile: false })),
    item("save", "Save to file", () => run("export_text", { id, format, toFile: true })));
}

async function showQr(id, format) {
  let result;
  try {
    result = await invoke("export_qr", { id, format });
  } catch (e) {
    return toast(String(e), 4500);
  }
  const { codes, leftOut } = result;
  let index = 0;
  const image = h("img", { className: "qr", alt: "QR code" });
  const label = h("span", { dir: "auto" });
  const move = (step) => {
    index += step;
    image.src = "data:image/svg+xml," + encodeURIComponent(codes[index].svg);
    label.textContent = format === "standard" ? `${codes[index].label} (${index + 1}/${codes.length})` : codes[index].label;
    prev.disabled = index === 0;
    next.disabled = index === codes.length - 1;
  };
  const prev = h("button", { className: "icon", ariaLabel: "Previous", onclick: () => move(-1) }, icon("left"));
  const next = h("button", { className: "icon", ariaLabel: "Next", onclick: () => move(1) }, icon("right"));
  move(0);
  show("",
    h("h2", { dir: "auto" }, id ?? (format === "google" ? "Export to Google Authenticator" : "Export all accounts")),
    image,
    codes.length > 1 ? h("div", { className: "pager" }, prev, label, next) : null,
    h("p", {}, format === "google"
      ? "In Google Authenticator: Transfer accounts → Import accounts, then scan each code. Anyone who sees it can generate your codes."
      : "Scan with any authenticator app. Anyone who sees this code can generate your codes."),
    leftOut.length ? h("p", {}, `Not included, because Google Authenticator only supports 30-second codes with 6 or 8 digits: ${leftOut.join(", ")}. Use the standard format for those.`) : null,
    actions(["Done", close]));
}

function askPassword(title, intro, label, confirm, onsubmit) {
  const input = () => h("input", { type: "password", autocomplete: "off" });
  const [password, repeat] = [input(), input()];
  const [passwordError, repeatError] = [h("em", { role: "alert" }), h("em", { role: "alert" })];
  form(title, [
    h("p", {}, intro),
    h("label", { className: "field" }, "Password", password, passwordError),
    confirm ? h("label", { className: "field" }, "Repeat password", repeat, repeatError) : null,
    h("label", { className: "check" }, h("input", {
      type: "checkbox",
      onchange: (e) => { password.type = repeat.type = e.target.checked ? "text" : "password"; },
    }), "Show password"),
  ].filter(Boolean), label, (dialog) => {
    const value = password.value;
    passwordError.textContent = !value ? "Enter the password" : confirm && [...value].length < 8 ? "At least 8 characters" : "";
    repeatError.textContent = confirm && !passwordError.textContent && value !== repeat.value ? "Passwords don't match" : "";
    if (passwordError.textContent || repeatError.textContent) return;
    dialog.close();
    onsubmit(value);
  });
  password.focus();
}

function backup() {
  if (!state.accounts.length) return toast("No accounts to back up");
  askPassword("Back up to file",
    "The backup is encrypted with this password. You'll need it to restore, and it can't be recovered if you forget it.",
    "Back up", true, (password) => run("backup", { password }));
}

function restore() {
  pickFiles({}, async ([file]) => {
    // Files from "Export" are plain links, so they need no password
    if ((await file.slice(0, 7).text()).toLowerCase() === "otpauth") return run("import_text", { text: await file.text() });
    const data = await readFile(file);
    askPassword("Restore from backup", `Enter the password for ${file.name}.`, "Restore", false,
      (password) => run("restore", { data, password }));
  });
}

function showMenu() {
  show("sheet",
    h("h2", {}, "Backup and export"),
    item("save", "Back up to file", backup),
    item("restore", "Restore from file", restore),
    item("share", "Export all accounts", () => state.accounts.length ? showExport(null) : toast("No accounts to export")));
}

// ---- adding ----

function showAdd() {
  show("sheet",
    h("h2", {}, "Add account"),
    item("scan", "Scan QR with camera", scanCamera),
    item("paste", "Paste otpauth:// link or secret", showPaste),
    item("image", "Import QR from image", () => pickFiles({ accept: "image/*", multiple: true }, async (files) => {
      try { await run("import_images", { images: await Promise.all(files.map(readFile)) }); }
      catch (e) { toast(`Couldn't read the image: ${e}`, 4500); }
    })));
}

function showPaste() {
  const input = h("textarea", { rows: 3, autocapitalize: "off", spellcheck: false });
  form("Add account", [
    h("label", { className: "field" }, "otpauth:// link or secret", input),
    h("button", { type: "button", className: "link", onclick: async () => { input.value = await invoke("clipboard_text"); } }, icon("paste"), "Paste from clipboard"),
  ], "Add", (dialog) => {
    dialog.close();
    if (input.value.trim()) run("import_text", { text: input.value });
  });
  input.focus();
}

async function scanCamera() {
  const video = h("video", { muted: true, playsInline: true, autoplay: true });
  const status = h("p", { role: "status" }, "Point the camera at a QR code");
  const dialog = show("", h("h2", {}, "Scan QR code"), h("div", { className: "camera" }, video), status, actions(["Cancel", close]));
  let stream;
  dialog.addEventListener("close", () => stream?.getTracks().forEach((t) => t.stop()));
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      video: { facingMode: "environment", width: { ideal: 1920 }, height: { ideal: 1080 } },
    });
  } catch (e) {
    dialog.close();
    return toast({
      NotAllowedError: "Camera permission denied - allow it in the app settings",
      NotFoundError: "No camera found on this device",
    }[e.name] ?? `Camera error: ${e.message}`, 5000);
  }
  if (!dialog.open) return stream.getTracks().forEach((t) => t.stop());
  video.srcObject = stream;
  const canvas = h("canvas");
  while (dialog.open) {
    await new Promise((r) => setTimeout(r, 150));
    if (!video.videoWidth || !dialog.open) continue;
    const scale = Math.min(1, 1600 / Math.max(video.videoWidth, video.videoHeight));
    canvas.width = video.videoWidth * scale;
    canvas.height = video.videoHeight * scale;
    canvas.getContext("2d").drawImage(video, 0, 0, canvas.width, canvas.height);
    try {
      const frame = await invoke("scan_frame", { image: canvas.toDataURL("image/jpeg", 0.85).split(",")[1] });
      if (frame.status === "other") status.textContent = "QR found, but it isn't an OTP code";
      if (frame.status === "done") { dialog.close(); toast(frame.message, 3000); refresh(); }
    } catch (e) {
      status.textContent = String(e);
    }
  }
}

// ---- theme, lock, clock ----

const isDark = () => document.documentElement.classList.contains("dark");

function applyTheme(dark, save) {
  document.documentElement.classList.toggle("dark", dark);
  $("theme-button").replaceChildren(icon(dark ? "sun" : "moon"));
  $("theme-button").ariaLabel = dark ? "Light theme" : "Dark theme";
  invoke("set_theme", { dark, save }).catch((e) => toast(String(e)));
}

async function unlock() {
  try { await invoke("unlock"); } catch (e) { toast(String(e), 4500); }
  await refresh();
}

async function refresh() {
  const before = state;
  state = await invoke("state");
  if (!before) {
    applyTheme(state.theme ? state.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches, false);
    if (state.loadError) {
      show("",
        h("h2", {}, "Couldn't read your accounts"),
        h("p", {}, state.loadError),
        h("p", {}, "Nothing was deleted. Changes won't be saved until the app can read its storage again. Restore from a backup if this keeps happening."),
        actions(["OK", close]));
    }
  }
  $("app").hidden = state.locked;
  $("locked").hidden = !state.locked;
  $("lock-button").hidden = !state.lockSupported;
  if (before?.lockEnabled !== state.lockEnabled) {
    $("lock-button").replaceChildren(icon(state.lockEnabled ? "lock" : "unlock"));
    $("lock-button").classList.toggle("on", state.lockEnabled);
    $("lock-button").ariaLabel = state.lockEnabled ? "App lock: on" : "App lock: off";
  }
  if (state.locked && !before?.locked) {
    // Don't leave account options or QR codes showing over the lock screen
    document.querySelectorAll("dialog").forEach((d) => d.close());
    unlock();
  }
  draw();
}

function tick() {
  if (!document.hidden) refresh();
  setTimeout(tick, 1000 - (Date.now() % 1000) + 10);
}

$("search").oninput = draw;
$("lock-button").onclick = () => run("toggle_lock");
$("theme-button").onclick = () => applyTheme(!isDark(), true);
$("menu-button").onclick = showMenu;
$("add").onclick = showAdd;
$("unlock-button").onclick = unlock;
document.addEventListener("visibilitychange", async () => {
  await invoke("visibility", { hidden: document.hidden });
  if (!document.hidden) refresh();
});
window.__TAURI__.app.onBackButtonPress?.(() => {
  const open = [...document.querySelectorAll("dialog")].pop();
  if (open) open.close();
  else invoke("exit");
})?.catch?.(() => {}); // no back button on desktop
tick();
