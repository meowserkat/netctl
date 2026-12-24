// netctl dashboard. Vanilla JS, no dependencies. All device data is inserted with
// textContent (never innerHTML) because names, descriptions and configs come from devices.
"use strict";

const $ = (s, r = document) => r.querySelector(s);
const main = () => $("#main");
const SVGNS = "http://www.w3.org/2000/svg";

function h(tag, attrs = {}, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "class") el.className = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  for (const c of kids.flat()) if (c !== null && c !== undefined && c !== false) el.append(c instanceof Node ? c : String(c));
  return el;
}
function s(tag, attrs = {}, ...kids) {
  const el = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs || {})) if (v !== null && v !== undefined) el.setAttribute(k, v);
  for (const c of kids.flat()) if (c != null) el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  return el;
}

// ---------------------------------------------------------------- API
const tokenKey = "netctl.token";
// Counts page changes. A page that is still loading when you open another one must not
// draw over it when its data arrives, so reads that belong to an old page never finish.
let pageNo = 0;
async function api(path, opts = {}) {
  const page = pageNo, isRead = !opts.method || opts.method === "GET";
  const headers = { "Content-Type": "application/json" };
  const t = localStorage.getItem(tokenKey);
  if (t) headers.Authorization = "Bearer " + t;
  const r = await fetch("/api" + path, { ...opts, headers: { ...headers, ...(opts.headers || {}) } });
  if (r.status === 401) { showLogin(); throw new Error("Sign in required"); }
  const ct = r.headers.get("content-type") || "";
  const body = ct.includes("json") ? await r.json() : await r.text();
  if (isRead && page !== pageNo) return new Promise(() => {});
  if (!r.ok) throw new Error((body && body.error) || ("HTTP " + r.status));
  return body;
}
const post = (p, body) => api(p, { method: "POST", body: JSON.stringify(body || {}) });

function toast(msg, isError) {
  const t = $("#toast");
  t.textContent = msg;
  t.className = "toast" + (isError ? " error" : "");
  t.hidden = false;
  clearTimeout(toast._t);
  toast._t = setTimeout(() => (t.hidden = true), isError ? 8000 : 3500);
}

// ---------------------------------------------------------------- formatting
const fmtBps = (v) => {
  if (v == null || isNaN(v)) return "–";
  const u = ["bps", "Kbps", "Mbps", "Gbps", "Tbps"];
  let i = 0;
  while (Math.abs(v) >= 1000 && i < u.length - 1) { v /= 1000; i++; }
  return (v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)) + " " + u[i];
};
const fmtPct = (v) => (v == null ? "–" : Math.round(v) + "%");
const fmtTime = (ts) => (ts ? new Date(ts * 1000).toLocaleString() : "–");
const timeCell = (ts) => h("span", { class: "nowrap" }, fmtTime(ts));
const fmtAgo = (ts) => {
  if (!ts) return "never";
  const d = Date.now() / 1000 - ts;
  if (d < 90) return Math.round(d) + " s ago";
  if (d < 5400) return Math.round(d / 60) + " min ago";
  if (d < 172800) return Math.round(d / 3600) + " h ago";
  return Math.round(d / 86400) + " days ago";
};
const fmtUptime = (sec) => {
  if (sec == null) return "–";
  const d = Math.floor(sec / 86400), hh = Math.floor((sec % 86400) / 3600), m = Math.floor((sec % 3600) / 60);
  return d ? `${d}d ${hh}h` : hh ? `${hh}h ${m}m` : `${m}m`;
};
const fmtBytes = (v) => {
  if (v == null || isNaN(v)) return "–";
  const u = ["B", "KB", "MB", "GB", "TB", "PB"];
  let i = 0;
  while (Math.abs(v) >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return (v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)) + " " + u[i];
};
const fmtPps = (v) => {
  if (v == null || isNaN(v)) return "–";
  if (v >= 1e6) return (v / 1e6).toFixed(1) + " Mpps";
  if (v >= 1e3) return (v / 1e3).toFixed(1) + " Kpps";
  return (v >= 10 ? v.toFixed(0) : v.toFixed(1)) + " pps";
};
const fmtNum = (v) => (v == null ? "–" : Number(v).toLocaleString());
const fmtSensor = (x) => x.value == null ? (x.state || "–") : (Math.round(x.value * 10) / 10) + (x.unit ? (x.unit.length > 2 ? " " : "") + x.unit : "") + (x.state ? ` (${x.state})` : "");
const fmtSpeed = (m) => (m == null || m === 0 ? "–" : m >= 1000 ? m / 1000 + "G" : m + "M");
const KIND = {
  cisco_ios: "Cisco IOS", fortigate: "FortiGate", opnsense: "OPNsense", omada: "Omada controller",
  tplink_switch: "TP-Link switch", tplink_ap: "TP-Link AP", aruba_instant: "Aruba Instant", proxmox: "Proxmox VE", snmp: "SNMP device",
};

function status(st, label) {
  const icon = { up: "✓", down: "✕", warn: "!", pending: "…", unknown: "?" }[st] || "?";
  return h("span", { class: "status " + st }, h("span", { class: "dot" }), h("span", { class: "icon", "aria-hidden": "true" }, icon), label || st);
}
function meter(pct) {
  if (pct == null) return "–";
  const i = h("i");
  i.style.width = Math.max(0, Math.min(100, pct)) + "%";
  return h("span", { class: "nowrap" }, h("span", { class: "meter" }, i), fmtPct(pct));
}

// ---------------------------------------------------------------- modal
function modal(title, fields, submitLabel = "OK", danger = false) {
  return new Promise((resolve) => {
    const dlg = $("#modal"), form = $("#modal-form");
    form.replaceChildren(h("h2", {}, title));
    const inputs = {};
    for (const f of fields) {
      if (f.text) { form.append(h("p", { class: "muted" }, f.text)); continue; }
      form.append(h("label", { for: "f-" + f.name }, f.label));
      let el;
      if (f.type === "textarea") el = h("textarea", { id: "f-" + f.name, placeholder: f.placeholder || "" });
      else if (f.type === "select") el = h("select", { id: "f-" + f.name }, ...f.options.map((o) => h("option", { value: o }, o)));
      else el = h("input", { id: "f-" + f.name, type: f.type || "text", placeholder: f.placeholder || "" });
      if (f.value != null) el.value = f.value;
      inputs[f.name] = el;
      form.append(el);
    }
    const cancel = h("button", { type: "button", onclick: () => { dlg.close(); resolve(null); } }, "Cancel");
    const ok = h("button", { type: "submit", class: danger ? "primary danger-fill" : "primary" }, submitLabel);
    form.append(h("div", { class: "actions" }, cancel, ok));
    form.onsubmit = (e) => {
      e.preventDefault();
      const out = {};
      for (const [k, el] of Object.entries(inputs)) out[k] = el.value;
      dlg.close();
      resolve(out);
    };
    dlg.oncancel = () => resolve(null);
    dlg.showModal();
    const first = Object.values(inputs)[0];
    if (first) first.focus();
  });
}
const confirmBox = (title, text, label = "Continue") => modal(title, [{ text }], label, true);

function showOutput(title, text, { cli = false } = {}) {
  const dlg = $("#modal"), form = $("#modal-form");
  dlg.style.width = "min(1000px, 95vw)";
  form.replaceChildren(
    h("h2", {}, title),
    cli ? cliPre(text) : h("pre", { class: "output" }, text || "(no output)"),
    h("div", { class: "actions" }, h("button", { type: "submit", class: "primary" }, "Close"))
  );
  form.onsubmit = () => { dlg.style.width = ""; };
  dlg.showModal();
}

// ---------------------------------------------------------------- CLI highlighting
// Colors CLI output the way terminal apps like MobaXterm do: interface names, addresses,
// up/down states, "unassigned", config separators and "interface" lines. Builds text
// nodes and spans only (never HTML), so device output can't inject markup.
const HL_RULES = [
  ["hl-err", String.raw`^%.*$`],
  ["hl-prompt", String.raw`^[\w.\-()/:]+[#>]\s?(?=\S|$)`],
  ["hl-sep", String.raw`^\s*!.*$|^#$`],
  ["hl-ifline", String.raw`^interface\s+\S+.*$`],
  ["hl-if", String.raw`\b(?:(?:Gigabit|FastEthernet|TenGigabit|TwentyFiveGig|FortyGigabit|HundredGig|TwoGigabit|FiveGigabit|AppGigabit)E(?:thernet)?|Ethernet|Port-channel|port-channel|Vlan|vlan|Loopback|Tunnel|Null|mgmt|BDI|BVI|Gi|Fa|Te|Tw|Twe|Fo|Hu|Po|Lo|Tu|Vl|Eth|eth|ens|eno|enp|igb|em|ix|vtnet|wlan|ath)\s?\d+(?:/\d+)*(?:[.:]\d+)?\b`],
  ["hl-ip", String.raw`\b(?:\d{1,3}\.){3}\d{1,3}(?:/\d{1,2})?\b`],
  ["hl-mac", String.raw`\b(?:[0-9a-fA-F]{4}\.[0-9a-fA-F]{4}\.[0-9a-fA-F]{4}|(?:[0-9a-fA-F]{2}[:-]){5}[0-9a-fA-F]{2})\b`],
  ["hl-down", String.raw`\b(?:administratively down|down|notconnect|notconnected|err-disabled|disabled|failed|failure|deny|denied|blocked|inactive|offline|LinkDown|shutdown)\b`],
  ["hl-up", String.raw`\b(?:up|connected|enabled|active|online|permit|forwarding|LinkUp|FULL|established|no shutdown)\b`],
  ["hl-warn", String.raw`\b(?:unassigned|unknown|half|monitoring|pending)\b`],
  ["hl-kw", String.raw`\b(?:manual|unset|DHCP|dhcp|NVRAM|TFTP|static|trunk|access|routed|auto|full|a-full|a-\d+[GM]?)\b`],
];
const HL_RE = new RegExp(HL_RULES.map(([, re], i) => `(?<g${i}>${re})`).join("|"), "gm");
function highlight(text) {
  const frag = document.createDocumentFragment();
  let last = 0;
  for (const m of text.matchAll(HL_RE)) {
    if (!m[0]) continue;
    const i = HL_RULES.findIndex((_, k) => m.groups["g" + k] !== undefined);
    if (m.index > last) frag.append(document.createTextNode(text.slice(last, m.index)));
    const sp = document.createElement("span");
    sp.className = HL_RULES[i][0];
    sp.textContent = m[0];
    frag.append(sp);
    last = m.index + m[0].length;
  }
  if (last < text.length) frag.append(document.createTextNode(text.slice(last)));
  return frag;
}
const cliPre = (text) => { const p = h("pre", { class: "output cli" }); p.append(highlight(text || "(no output)")); return p; };

// One-click commands for the console, per device type.
const QUICK_CMDS = {
  proxmox: ["pveversion -v", "qm list", "pct list", "pvecm status", "pvesm status", "ip -br addr", "zpool status", "journalctl -n 50 --no-pager"],
  cisco_ios: ["show ip interface brief", "show interfaces status", "show version", "show vlan brief", "show mac address-table", "show cdp neighbors", "show lldp neighbors", "show logging", "show running-config"],
  tplink_switch: ["show interface status", "show system-info", "show vlan", "show mac address-table all", "show lldp neighbor-information", "show cpu-utilization", "show memory-utilization", "show logging buffer", "show running-config"],
  fortigate: ["get system status", "get system interface physical", "get router info routing-table all", "diagnose sys top 1 1", "get system arp", "show firewall policy"],
  aruba_instant: ["show aps", "show clients", "show version", "show ap bss-table", "show log system", "show running-config"],
  opnsense: ["ifconfig -a", "netstat -rn", "uptime", "top -b -n 1 | head -20", "tail -n 50 /var/log/system/latest.log"],
  tplink_ap: ["ifconfig", "uptime", "cat /proc/meminfo", "logread | tail -50"],
  snmp: ["uptime", "ip -br addr", "ip route", "df -h"],
};
const CMD_HINTS = {
  "show interface brief": "show ip interface brief", "show int brief": "show ip interface brief", "sh int br": "sh ip int br",
  "show interface status": "show interfaces status", "show run": "show running-config", "show vlans": "show vlan brief",
};
function invalidHint(kind, command) {
  const c = command.trim().toLowerCase();
  const exact = CMD_HINTS[c];
  if (exact && !(kind === "tplink_switch" && c === "show interface status")) return `Did you mean "${exact}"?`;
  const list = QUICK_CMDS[kind] || [];
  return list.length ? `The device didn't accept that command. Common ones for this device: ${list.slice(0, 4).join(", ")}. Type "?" after a word to see what the device accepts.` : "";
}

// Drag to reorder: children of `box` with data-key; the order is saved under `storeKey`.
function sortable(box, storeKey) {
  const saved = JSON.parse(localStorage.getItem(storeKey) || "[]");
  const kids = [...box.children];
  saved.forEach((k) => { const el = kids.find((c) => c.dataset.key === k); if (el) box.append(el); });
  // A widget added since the layout was saved goes first if it is first by default, and
  // otherwise before the one it precedes by default.
  if (saved.length) kids.reverse().forEach((c, i) => { if (!saved.includes(c.dataset.key)) box.insertBefore(c, i === kids.length - 1 ? box.firstChild : kids[i - 1] || null); });
  let drag = null;
  const save = () => localStorage.setItem(storeKey, JSON.stringify([...box.children].map((c) => c.dataset.key)));
  for (const el of box.children) {
    el.classList.add("movable");
    const handle = h("button", { type: "button", class: "grip", title: "Drag to move (or use arrow keys)", "aria-label": "Move " + (el.dataset.title || "widget") }, "⠿");
    handle.addEventListener("keydown", (e) => {
      if (e.key === "ArrowLeft" || e.key === "ArrowUp") { e.preventDefault(); if (el.previousElementSibling) { box.insertBefore(el, el.previousElementSibling); save(); handle.focus(); } }
      if (e.key === "ArrowRight" || e.key === "ArrowDown") { e.preventDefault(); if (el.nextElementSibling) { box.insertBefore(el.nextElementSibling, el); save(); handle.focus(); } }
    });
    handle.addEventListener("mousedown", () => (el.draggable = true));
    handle.addEventListener("mouseup", () => (el.draggable = false));
    el.addEventListener("dragstart", (e) => { drag = el; el.classList.add("dragging"); e.dataTransfer.effectAllowed = "move"; e.dataTransfer.setData("text/plain", el.dataset.key); });
    el.addEventListener("dragend", () => { el.draggable = false; el.classList.remove("dragging"); drag = null; save(); });
    el.addEventListener("dragover", (e) => {
      if (!drag || drag === el || drag.parentNode !== box) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const after = r.width > r.height * 1.5 && box.classList.contains("dash") ? e.clientY > r.top + r.height / 2 : e.clientX > r.left + r.width / 2;
      box.insertBefore(drag, after ? el.nextSibling : el);
    });
    el.prepend(handle);
  }
}

// Masonry flow for a CSS grid: each child spans as many 4px rows as its height needs, and
// "dense" placement fills the holes, so short widgets tuck under short ones with no gaps.
function masonry(box) {
  const ROW = 4, GAP = 16;
  const fit = (el) => { el.style.gridRowEnd = "span " + Math.max(1, Math.ceil((el.getBoundingClientRect().height + GAP) / ROW)); };
  const ro = new ResizeObserver((entries) => entries.forEach((e) => fit(e.target)));
  [...box.children].forEach((el) => ro.observe(el));
  box.classList.add("masonry");
}

// Widget widths: each child of a grid can span 1..all columns. Narrower/wider buttons sit
// beside the drag handle; widths are saved per widget under `storeKey`. "wide" widgets
// start at full width, "double" ones at two columns.
function resizable(box, storeKey) {
  const FULL = 99;
  const sizes = JSON.parse(localStorage.getItem(storeKey) || "{}");
  const cols = () => Math.max(1, getComputedStyle(box).gridTemplateColumns.split(" ").filter(Boolean).length);
  const want = (el) => sizes[el.dataset.key] ?? (el.classList.contains("wide") ? FULL : el.classList.contains("double") ? 2 : 1);
  const apply = () => {
    const n = cols();
    for (const el of box.children) {
      const span = Math.min(want(el), n);
      el.style.gridColumn = span >= n ? "1 / -1" : `span ${span}`;
      const [less, more] = el.querySelectorAll(":scope > .sizer > button");
      if (less) { less.disabled = span <= 1; more.disabled = span >= n; }
    }
  };
  const set = (el, delta) => {
    const n = cols();
    const next = Math.max(1, Math.min(n, Math.min(want(el), n) + delta));
    sizes[el.dataset.key] = next >= n ? FULL : next;
    localStorage.setItem(storeKey, JSON.stringify(sizes));
    apply();
  };
  for (const el of box.children) {
    el.classList.add("sizable");
    const name = el.dataset.title || "widget";
    el.append(h("span", { class: "sizer" },
      h("button", { type: "button", title: "Narrower", "aria-label": "Make " + name + " narrower", onclick: () => set(el, -1) }, "◂"),
      h("button", { type: "button", title: "Wider", "aria-label": "Make " + name + " wider", onclick: () => set(el, 1) }, "▸")));
  }
  new ResizeObserver(apply).observe(box);
  apply();
}

// Column chooser for tables: returns the visible columns and a control to change them.
function columnChooser(cols, storeKey, onChange, defaultHidden = []) {
  let hidden = new Set(JSON.parse(localStorage.getItem(storeKey) || "null") || defaultHidden);
  const menu = h("div", { class: "colmenu" });
  const det = h("details", { class: "colchooser" }, h("summary", { class: "btn small" }, "Columns"), menu);
  const render = () => {
    menu.replaceChildren(...cols.filter((c) => c.label && !c.fixed).map((c) => {
      const cb = h("input", { type: "checkbox", checked: !hidden.has(c.label) });
      cb.addEventListener("change", () => { cb.checked ? hidden.delete(c.label) : hidden.add(c.label); localStorage.setItem(storeKey, JSON.stringify([...hidden])); onChange(); });
      return h("label", { class: "inline" }, cb, c.label);
    }), h("button", { type: "button", class: "small", onclick: () => { hidden = new Set(defaultHidden); localStorage.removeItem(storeKey); render(); onChange(); } }, "Reset"));
  };
  render();
  return { control: det, visible: () => cols.filter((c) => !hidden.has(c.label)) };
}

// ---------------------------------------------------------------- chart
// Line chart: one y axis, 2px lines, crosshair + tooltip, legend for >= 2 series.
// A series with `neg: true` is drawn below the axis (LibreNMS-style in/out mirror);
// its values stay positive in labels and the tooltip. Gaps in polling break the line.
// `range` ({hours} or {from, to}) pins the time axis to the chosen period instead of the data's extent.
// The styling follows EvilCharts: smooth lines with a soft glow over a fading fill, a dotted
// plot area, a pulse on the newest point and a left-to-right reveal when a page opens.
let chartId = 0;
let revealUntil = 0;
// Fill that fades from `from` opacity at the line to nothing at the axis.
const fadeFill = (id, color, up, from) => s("linearGradient", { id, x1: 0, x2: 0, y1: up ? 0 : 1, y2: up ? 1 : 0 },
  s("stop", { offset: "0%", "stop-color": `var(${color})`, "stop-opacity": from }),
  s("stop", { offset: "100%", "stop-color": `var(${color})`, "stop-opacity": 0 }));
// Smooth path through [x, y] points. Monotone cubic, so the curve never goes above or below
// the measured values the way an ordinary spline does.
function smoothPath(p) {
  const f = (v) => v.toFixed(1), n = p.length;
  let d = `M${f(p[0][0])},${f(p[0][1])}`;
  if (n < 3) return n === 2 ? d + `L${f(p[1][0])},${f(p[1][1])}` : d;
  const slope = [], m = [];
  for (let i = 0; i < n - 1; i++) slope.push((p[i + 1][1] - p[i][1]) / Math.max(p[i + 1][0] - p[i][0], 1e-6));
  for (let i = 0; i < n; i++) {
    const a = slope[Math.max(i - 1, 0)], b = slope[Math.min(i, n - 2)];
    m.push(a * b <= 0 ? 0 : (2 * a * b) / (a + b));
  }
  for (let i = 0; i < n - 1; i++) {
    const w = (p[i + 1][0] - p[i][0]) / 3;
    d += `C${f(p[i][0] + w)},${f(p[i][1] + m[i] * w)} ${f(p[i + 1][0] - w)},${f(p[i + 1][1] - m[i + 1] * w)} ${f(p[i + 1][0])},${f(p[i + 1][1])}`;
  }
  return d;
}
function lineChart(series, { yFmt = (v) => v, height = 220, yMax = null, mini = false, range = null, empty = "No data yet: graphs fill in after two polls" } = {}) {
  const wrap = h("div", { class: "chart" + (mini ? " mini" : "") });
  if (series.length > 1 && !mini) {
    wrap.append(h("div", { class: "legend" }, ...series.map((sr) => {
      const sw = h("span", { class: "sw" });
      sw.style.background = `var(${sr.color})`;
      return h("span", {}, sw, sr.name + (sr.neg ? " (below axis)" : ""));
    })));
  }
  const svg = s("svg", { height, role: "img", "aria-label": series.map((x) => x.name).join(", ") + " over time" });
  wrap.append(svg);
  const mirror = series.some((x) => x.neg);
  const cid = "c" + ++chartId;
  const draw = () => {
    const W = Math.max(svg.clientWidth || wrap.clientWidth || 600, 120), H = height;
    const m = mini ? { l: 2, r: 2, t: 4, b: 4 } : { l: 64, r: 12, t: 10, b: 24 };
    svg.replaceChildren();
    const pts = series.flatMap((x) => x.points);
    if (!pts.length) {
      svg.append(s("text", { x: W / 2, y: H / 2 + 4, "text-anchor": "middle", class: "empty" }, mini ? "no data" : empty));
      return;
    }
    let t0 = Infinity, t1 = -Infinity, vmax = 0, lo = 0;
    for (const p of pts) { if (p.t < t0) t0 = p.t; if (p.t > t1) t1 = p.t; if (p.v > vmax) vmax = p.v; if (p.v < lo) lo = p.v; }
    if (range) [t0, t1] = rangeBounds(range);
    vmax = vmax > 0 ? niceMax(yMax ?? vmax) : lo < 0 ? 0 : (yMax ?? 1);
    // negative readings (e.g. optical dBm) get an axis below zero
    const vmin = mirror ? -vmax : lo < 0 ? -niceMax(-lo) : 0;
    const x = (t) => m.l + ((t - t0) / Math.max(t1 - t0, 1)) * (W - m.l - m.r);
    const y = (v) => H - m.b - ((v - vmin) / (vmax - vmin)) * (H - m.t - m.b);
    const sv = (sr, v) => (sr.neg ? -v : v);
    svg.append(s("defs", {},
      s("pattern", { id: cid + "-dots", width: 16, height: 16, patternUnits: "userSpaceOnUse" }, s("circle", { cx: 2, cy: 2, r: 1, class: "dots" })),
      s("filter", { id: cid + "-glow", filterUnits: "userSpaceOnUse", x: 0, y: -20, width: W, height: H + 40 },
        s("feGaussianBlur", { in: "SourceGraphic", stdDeviation: 5, result: "b" }), s("feComponentTransfer", { in: "b", result: "g" }, s("feFuncA", { type: "linear", slope: 0.45 })),
        s("feMerge", {}, s("feMergeNode", { in: "g" }), s("feMergeNode", { in: "SourceGraphic" }))),
      ...series.map((sr, i) => fadeFill(`${cid}-${i}`, sr.color, !sr.neg, series.length === 1 || mirror ? 0.32 : 0.16))));
    if (!mini) {
      svg.append(s("rect", { x: m.l, y: m.t, width: Math.max(W - m.l - m.r, 1), height: Math.max(H - m.t - m.b, 1), fill: `url(#${cid}-dots)` }));
      const steps = mirror ? [-1, -0.5, 0, 0.5, 1] : [0, 0.25, 0.5, 0.75, 1];
      for (const f of steps) {
        const v = mirror ? vmax * f : vmin + (vmax - vmin) * f, yy = y(v);
        svg.append(s("line", { x1: m.l, x2: W - m.r, y1: yy, y2: yy, class: Math.abs(v) < 1e-9 ? "baseline" : "gridline" }));
        svg.append(s("text", { x: m.l - 8, y: yy + 4, "text-anchor": "end", class: "tick" }, yFmt(mirror ? Math.abs(v) : v)));
      }
      const span = t1 - t0, nt = Math.min(6, Math.floor((W - m.l) / 110));
      for (let i = 0; i <= nt; i++) {
        const t = t0 + (span * i) / Math.max(nt, 1);
        const d = new Date(t * 1000);
        const lbl = span > 300 * 86400 ? d.toLocaleDateString([], { year: "numeric", month: "short" })
          : span > 2 * 86400 ? d.toLocaleDateString([], { month: "short", day: "numeric" })
          : span < 900 ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })
          : d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
        svg.append(s("text", { x: x(t), y: H - 6, "text-anchor": i === 0 ? "start" : i === nt ? "end" : "middle", class: "tick" }, lbl));
      }
    } else {
      svg.append(s("line", { x1: m.l, x2: W - m.r, y1: y(0), y2: y(0), class: "baseline" }));
    }
    const plot = s("g", { class: !mini && Date.now() < revealUntil ? "reveal" : null });
    svg.append(plot);
    series.forEach((sr, i) => {
      const all = runs(sr.points);
      for (const run of all) {
        const d = smoothPath(run.map((p) => [x(p.t), y(sv(sr, p.v))]));
        if (run.length === 1) { plot.append(s("circle", { cx: x(run[0].t), cy: y(sv(sr, run[0].v)), r: 2, fill: `var(${sr.color})` })); continue; }
        plot.append(s("path", { d: d + `L${x(run[run.length - 1].t).toFixed(1)},${y(0)}L${x(run[0].t).toFixed(1)},${y(0)}Z`, class: "area", fill: `url(#${cid}-${i})` }),
          s("path", { d, class: "line", stroke: `var(${sr.color})`, filter: mini ? null : `url(#${cid}-glow)` }));
      }
      const last = sr.points[sr.points.length - 1];
      if (last && !mini && !range?.from) {
        const at = { cx: x(last.t), cy: y(sv(sr, last.v)), fill: `var(${sr.color})` };
        plot.append(s("circle", { ...at, r: 4, class: "ping" }), s("circle", { ...at, r: 4, class: "marker" }));
      }
    });
    // hover layer
    const cross = s("line", { y1: m.t, y2: H - m.b, class: "cross", visibility: "hidden" });
    const markers = series.map((sr) => s("circle", { r: mini ? 3 : 4, class: "marker", fill: `var(${sr.color})`, visibility: "hidden" }));
    svg.append(cross, ...markers);
    const hit = s("rect", { x: m.l, y: 0, width: Math.max(W - m.l - m.r, 1), height: H, fill: "transparent" });
    svg.append(hit);
    const tip = $("#tooltip");
    // Series can come from different devices, polled at slightly different moments, so each one
    // shows its reading nearest to the crosshair, if it has one within about a poll of it.
    const base = series.reduce((a, b) => (b.points.length > a.points.length ? b : a)).points;
    const nearest = (points, t) => points.reduce((a, p) => (!a || Math.abs(p.t - t) < Math.abs(a.t - t) ? p : a), null);
    const reach = base.length > 1 ? (base[base.length - 1].t - base[0].t) / (base.length - 1) : 1;
    hit.addEventListener("mousemove", (ev) => {
      const rect = svg.getBoundingClientRect();
      const t = t0 + ((ev.clientX - rect.left - m.l) / (W - m.l - m.r)) * (t1 - t0);
      const best = nearest(base, t);
      if (!best) return;
      cross.setAttribute("x1", x(best.t)); cross.setAttribute("x2", x(best.t)); cross.setAttribute("visibility", "visible");
      tip.replaceChildren(h("div", { class: "muted" }, new Date(best.t * 1000).toLocaleString()));
      series.forEach((sr, i) => {
        const p = nearest(sr.points, best.t);
        if (!p || Math.abs(p.t - best.t) > reach) { markers[i].setAttribute("visibility", "hidden"); return; }
        markers[i].setAttribute("cx", x(p.t)); markers[i].setAttribute("cy", y(sv(sr, p.v))); markers[i].setAttribute("visibility", "visible");
        const sw = h("span", { class: "sw" });
        sw.style.background = `var(${sr.color})`;
        tip.append(h("div", { class: "row" }, h("span", {}, sw, sr.name), h("strong", {}, yFmt(p.v))));
      });
      tip.hidden = false;
      tip.style.left = Math.min(ev.clientX + 14, window.innerWidth - 220) + "px";
      tip.style.top = ev.clientY + 14 + "px";
    });
    hit.addEventListener("mouseleave", () => {
      tip.hidden = true;
      cross.setAttribute("visibility", "hidden");
      markers.forEach((mk) => mk.setAttribute("visibility", "hidden"));
    });
  };
  requestAnimationFrame(draw);
  new ResizeObserver(() => draw()).observe(wrap);
  return wrap;
}
// Split a series where the gap between points is much longer than usual (device down, server stopped).
function runs(points) {
  if (points.length < 3) return points.length ? [points] : [];
  const gaps = points.slice(1).map((p, i) => p.t - points[i].t).sort((a, b) => a - b);
  const med = gaps[Math.floor(gaps.length / 2)] || 1;
  const out = [[points[0]]];
  for (let i = 1; i < points.length; i++) {
    if (points[i].t - points[i - 1].t > med * 3.5) out.push([]);
    out[out.length - 1].push(points[i]);
  }
  return out;
}
function niceMax(v) {
  const p = Math.pow(10, Math.floor(Math.log10(v)));
  for (const f of [1, 2, 2.5, 5, 10]) if (f * p >= v) return f * p;
  return 10 * p;
}

// Time ranges, as in LibreNMS: presets from 6 hours to 2 years, plus a custom from/to.
const RANGES = [[6, "6 h"], [24, "24 h"], [48, "48 h"], [168, "1 week"], [336, "2 weeks"], [720, "1 month"], [1440, "2 months"], [8760, "1 year"], [17520, "2 years"]];
const rangeBounds = (r) => (r.from ? [r.from, r.to] : [Date.now() / 1000 - r.hours * 3600, Date.now() / 1000]);
const rq = (r) => (r.from ? `from=${r.from}&to=${r.to}` : `hours=${r.hours}`);
const rangeLabel = (r) => r.from ? `${new Date(r.from * 1000).toLocaleString()} to ${new Date(r.to * 1000).toLocaleString()}` : (RANGES.find((x) => x[0] === r.hours) || [0, r.hours + " h"])[1];
function rangePicker(cur, onChange) {
  const toLocal = (ts) => { const d = new Date(ts * 1000); d.setMinutes(d.getMinutes() - d.getTimezoneOffset()); return d.toISOString().slice(0, 16); };
  return h("span", { class: "range" }, ...RANGES.map(([hrs, l]) =>
    h("button", { class: "small" + (!cur.from && hrs === cur.hours ? " active" : ""), type: "button", onclick: () => onChange({ hours: hrs }) }, l)),
  h("button", { class: "small" + (cur.from ? " active" : ""), type: "button", onclick: async () => {
    const now = Date.now() / 1000;
    const v = await modal("Custom time range", [
      { name: "from", label: "From", type: "datetime-local", value: toLocal(cur.from || now - (cur.hours || 24) * 3600) },
      { name: "to", label: "To", type: "datetime-local", value: toLocal(cur.to || now) },
    ], "Update");
    if (!v) return;
    const from = Math.floor(new Date(v.from).getTime() / 1000), to = Math.floor(new Date(v.to).getTime() / 1000);
    if (!(from < to)) return toast("From must be before To", true);
    onChange({ from, to });
  } }, "Custom…"));
}

// Tiny trend line for headers and lists. `pairs` is [[ts, value], ...].
function sparkline(pairs, { color = "--series-1", fmt = (v) => v, label = "" } = {}) {
  const W = 120, H = 28;
  const svg = s("svg", { width: W, height: H, viewBox: `0 0 ${W} ${H}`, class: "spark", role: "img", "aria-label": label + " trend" });
  if (!pairs || pairs.length < 2) { svg.append(s("line", { x1: 0, x2: W, y1: H - 2, y2: H - 2, class: "baseline" })); return svg; }
  const t0 = pairs[0][0], t1 = pairs[pairs.length - 1][0];
  let max = Math.max(...pairs.map((p) => p[1])), min = Math.min(0, ...pairs.map((p) => p[1]));
  if (max <= min) max = min + 1;
  const x = (t) => 1 + ((t - t0) / Math.max(t1 - t0, 1)) * (W - 4);
  const y = (v) => H - 2 - ((v - min) / (max - min)) * (H - 5);
  const d = smoothPath(pairs.map((p) => [x(p[0]), y(p[1])]));
  const id = "s" + ++chartId;
  svg.append(s("defs", {}, fadeFill(id, color, true, 0.35)),
    s("path", { d: d + `L${x(t1)},${H - 2}L${x(t0)},${H - 2}Z`, class: "area", fill: `url(#${id})` }),
    s("path", { d, class: "line", stroke: `var(${color})` }));
  const dot = s("circle", { r: 3, class: "marker", fill: `var(${color})`, visibility: "hidden" });
  svg.append(dot);
  const tip = $("#tooltip");
  svg.addEventListener("mousemove", (ev) => {
    const r = svg.getBoundingClientRect();
    const t = t0 + ((ev.clientX - r.left) / r.width) * (t1 - t0);
    let best = pairs[0];
    for (const p of pairs) if (Math.abs(p[0] - t) < Math.abs(best[0] - t)) best = p;
    dot.setAttribute("cx", x(best[0])); dot.setAttribute("cy", y(best[1])); dot.setAttribute("visibility", "visible");
    tip.replaceChildren(h("div", { class: "muted" }, new Date(best[0] * 1000).toLocaleString()), h("div", { class: "row" }, h("span", {}, label), h("strong", {}, fmt(best[1]))));
    tip.hidden = false;
    tip.style.left = Math.min(ev.clientX + 14, window.innerWidth - 220) + "px";
    tip.style.top = ev.clientY + 14 + "px";
  });
  svg.addEventListener("mouseleave", () => { tip.hidden = true; dot.setAttribute("visibility", "hidden"); });
  return svg;
}

// Used/total bar. Over 90% it turns amber, over 95% red, with an icon so it is not color alone.
// `relative: true` is for rankings (share of the largest), where high is not a problem.
function usageBar(name, pct, text, { relative = false } = {}) {
  const i = h("i");
  const lvl = pct == null || relative ? "" : pct >= 95 ? "crit" : pct >= 90 ? "warn" : "";
  i.style.width = Math.max(0, Math.min(100, pct || 0)) + "%";
  return h("div", { class: "ubar " + lvl },
    h("div", { class: "ubar-head" }, h("span", { class: "ubar-name" }, name),
      h("span", { class: "ubar-val" }, lvl ? h("span", { class: "flag", "aria-label": "high" }, "!") : null, text || fmtPct(pct))),
    h("div", { class: "ubar-track" }, i));
}
// Ring gauge for a share of a total, after EvilCharts' radial chart.
function ring(pct, color) {
  const R = 26, len = 2 * Math.PI * R, p = Math.max(0, Math.min(100, pct));
  // 100% only when it is all of them: 199 of 200 is not "100%"
  const shown = p === 100 ? 100 : Math.min(99, Math.round(p));
  return s("svg", { class: "ring", viewBox: "0 0 60 60", role: "img", "aria-label": shown + "%" },
    s("circle", { class: "track", cx: 30, cy: 30, r: R }),
    p > 0 ? s("circle", { class: "arc", cx: 30, cy: 30, r: R, stroke: `var(${color})`, transform: "rotate(-90 30 30)", "stroke-dasharray": `${(p / 100) * len} ${len}` }) : null,
    s("text", { x: 30, y: 34.5 }, shown + "%"));
}
// Line icons for the summary tiles.
const ICONS = {
  devices: "M4 5h16v6H4zM4 13h16v6H4zM8 8h.01M8 16h.01",
  ports: "M4 5h16v14H4zM8 19v-5h8v5M9 8v2M12 8v2M15 8v2",
  managed: "M12 18h.01M8.5 14.5a5 5 0 0 1 7 0M5.5 11a9.5 9.5 0 0 1 13 0M2.5 7.5a14 14 0 0 1 19 0",
  clients: "M9 11a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7M2.5 20a6.5 6.5 0 0 1 13 0M16 4.3a3.5 3.5 0 0 1 0 6.4M18.5 14.5a6.5 6.5 0 0 1 3 5.5",
  alerts: "M6 9a6 6 0 0 1 12 0c0 6 2.5 7.5 2.5 7.5h-17S6 15 6 9M10 20.5h4",
};
const icon = (name) => s("svg", { viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", "stroke-width": 1.8, "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" }, s("path", { d: ICONS[name] }));
const usagePct = (u) => (u.total ? (u.used / u.total) * 100 : null);

// ---------------------------------------------------------------- table helper
// Columns with `sort` get a clickable header; nulls always sort last.
function table(cols, rows, { onRow, empty = "Nothing to show.", sortBy = null, desc = false } = {}) {
  if (!rows.length) return h("div", { class: "empty-note" }, empty);
  const wrap = h("div", { class: "table-wrap" });
  let sc = sortBy, sd = desc;
  const render = () => {
    let rs = rows;
    if (sc != null && cols[sc].sort) {
      const f = cols[sc].sort;
      rs = [...rows].sort((a, b) => {
        const x = f(a), y = f(b);
        if (x == null && y == null) return 0;
        if (x == null) return 1;
        if (y == null) return -1;
        const c = typeof x === "number" && typeof y === "number" ? x - y : String(x).localeCompare(String(y), undefined, { numeric: true });
        return sd ? -c : c;
      });
    }
    const thead = h("thead", {}, h("tr", {}, ...cols.map((c, ci) => {
      if (!c.sort) return h("th", { class: c.num ? "num" : "" }, c.label);
      const arrow = sc === ci ? (sd ? " ▼" : " ▲") : "";
      return h("th", { class: (c.num ? "num " : "") + "sortable", "aria-sort": sc === ci ? (sd ? "descending" : "ascending") : null },
        h("button", { type: "button", class: "th-sort", onclick: () => { if (sc === ci) sd = !sd; else { sc = ci; sd = !!c.num; } render(); } }, c.label + arrow));
    })));
    const tbody = h("tbody", {}, ...rs.map((r) => {
      const tr = h("tr", { class: onRow ? "click" : "" }, ...cols.map((c) => {
        const v = c.get(r);
        return h("td", { class: c.num ? "num" : "" }, v == null || v === "" ? "–" : v);
      }));
      if (onRow) tr.addEventListener("click", (e) => { if (!e.target.closest("button,a,input")) onRow(r); });
      return tr;
    }));
    wrap.replaceChildren(h("table", {}, thead, tbody));
  };
  render();
  return wrap;
}

// ---------------------------------------------------------------- views
let refreshTimer = null;
function setNav(name) {
  document.querySelectorAll("nav a").forEach((a) => a.classList.toggle("active", a.dataset.nav === name));
}

function showLogin() {
  clearInterval(refreshTimer);
  const input = h("input", { type: "password", id: "tok", autocomplete: "current-password" });
  main().replaceChildren(h("div", { class: "card login" },
    h("h1", {}, "Sign in"),
    h("p", { class: "muted" }, "Enter the API token (the value of NETCTL_TOKEN on the server)."),
    h("form", { onsubmit: (e) => { e.preventDefault(); localStorage.setItem(tokenKey, input.value.trim()); route(); } },
      h("label", { for: "tok" }, "API token"), input, h("div", { class: "actions" }, h("button", { class: "primary", type: "submit" }, "Sign in")))));
  input.focus();
}

// ---- device groups, as in LibreNMS's Devices menu
const KIND_TYPE = { cisco_ios: "Network", tplink_switch: "Network", fortigate: "Firewall", opnsense: "Firewall", omada: "Wireless", proxmox: "Server", tplink_ap: "Wireless", aruba_instant: "Wireless", snmp: "Server" };
const DEVICE_TYPES = ["Network", "Firewall", "Wireless", "Server"];
const devState = (d) => (d.status === "up" ? ((d.warnings || []).length || d.alerts ? "warn" : "up") : d.status);
const upDown = (d) => {
  if (d.status === "up") return d.facts?.uptime_secs != null ? fmtUptime(d.facts.uptime_secs) : "up";
  if (d.status === "down") return h("span", { class: "down-text" }, d.last_up ? `down ${fmtUptime(Date.now() / 1000 - d.last_up)}` : "down");
  return "not polled yet";
};

function deviceSummary(sum) {
  const row = (label, cls, dev, ports, health) => h("tr", {}, h("th", {}, h("span", { class: "sev " + cls }, label)), h("td", { class: "num" }, dev), h("td", { class: "num" }, ports), h("td", { class: "num" }, health));
  return h("div", { class: "table-wrap" }, h("table", { class: "summary" },
    h("thead", {}, h("tr", {}, h("th", {}, "Summary"), h("th", { class: "num" }, "Devices"), h("th", { class: "num" }, "Ports"), h("th", { class: "num" }, "Health"))),
    h("tbody", {},
      row("Up", "ok", sum.up, sum.ports_up, sum.sensors_ok),
      row("Down", "critical", sum.down, sum.ports_down, sum.sensors_alert),
      row("Disabled / not polled", "", sum.pending, sum.ports_disabled, sum.sensors - sum.sensors_ok - sum.sensors_alert),
      h("tr", { class: "total" }, h("th", {}, "Total"), h("td", { class: "num" }, sum.devices), h("td", { class: "num" }, sum.ports), h("td", { class: "num" }, sum.sensors)))));
}

function syslogTable(list, showDevice = true) {
  return table([
    { label: "Time", sort: (m) => m.id, get: (m) => timeCell(m.ts) },
    { label: "Level", sort: (m) => m.severity, get: (m) => h("span", { class: "sev " + (m.severity <= 3 ? "critical" : m.severity === 4 ? "warning" : m.severity === 5 ? "info" : "") }, m.level) },
    ...(showDevice ? [{ label: "Hostname", sort: (m) => m.device, get: (m) => m.device === m.source ? m.source : h("a", { href: `#/device/${encodeURIComponent(m.device)}/Logs` }, m.device) }] : []),
    { label: "Program", sort: (m) => m.program, get: (m) => m.program },
    { label: "Message", get: (m) => h("span", { class: "msg" }, m.message) },
  ], list, { empty: "No syslog messages yet." });
}
const syslogOff = (r) => h("p", { class: "muted" }, "The syslog receiver is off. Set syslog_listen = \"0.0.0.0:514\" under [server] in netctl.toml, restart, and point your devices' syslog at this server.");

async function viewSyslog() {
  setNav("syslog");
  const devs = await api("/devices");
  const q = h("input", { type: "search", placeholder: "Search messages, programs, devices…" });
  const lvl = h("select", {}, h("option", { value: "7" }, "All levels"), ...[0, 1, 2, 3, 4, 5, 6].map((i) => h("option", { value: String(i) }, `${["Emergency", "Alert", "Critical", "Error", "Warning", "Notice", "Info"][i]} and worse`)));
  const dev = h("select", {}, h("option", { value: "" }, "All devices"), ...devs.map((d) => h("option", { value: d.name }, d.name)));
  const box = h("div");
  const load = async () => {
    const p = new URLSearchParams({ level: lvl.value, limit: "500" });
    if (q.value) p.set("q", q.value);
    if (dev.value) p.set("device", dev.value);
    const r = await api("/syslog?" + p);
    box.replaceChildren(r.enabled ? h("p", { class: "muted small" }, `Receiving on udp://${r.listen}. Showing the newest ${r.messages.length}.`) : syslogOff(r), syslogTable(r.messages));
  };
  let t;
  q.addEventListener("input", () => { clearTimeout(t); t = setTimeout(load, 300); });
  lvl.addEventListener("change", load);
  dev.addEventListener("change", load);
  main().replaceChildren(h("div", { class: "card" }, h("div", { class: "toolbar" }, h("h2", {}, "Syslog"), h("span", { class: "spacer" }), dev, lvl, q,
    h("button", { type: "button", onclick: load }, "Refresh")), box));
  await load();
}

// Devices page: LibreNMS-style list with type groups, filters, Basic/Detail lists and graph views.
async function viewDevices(type) {
  setNav("devices");
  const devs = await api("/devices");
  const uniq = (f) => [...new Set(devs.map(f).filter(Boolean))].sort();
  const mkSel = (label, opts) => h("select", {}, h("option", { value: "" }, label), ...opts.map((o) => h("option", { value: o }, o)));
  const q = h("input", { type: "search", placeholder: "Search name, address, model…" });
  const fStatus = mkSel("Any status", ["up", "down", "pending"]);
  const fOs = mkSel("All OS", uniq((d) => KIND[d.kind] || d.kind));
  const fVer = mkSel("All versions", uniq((d) => d.facts?.os_version));
  const fPlat = mkSel("All platforms", uniq((d) => d.facts?.model));
  const fLoc = mkSel("All locations", uniq((d) => d.site || d.facts?.location));
  let mode = sessionStorage.getItem("netctl.devmode") || "Detail";
  const modes = h("span", { class: "range" });
  const box = h("div");
  const pick = (m) => { mode = m; sessionStorage.setItem("netctl.devmode", m); render(); };
  const chips = h("div", { class: "range typechips" },
    h("a", { class: "btn small" + (!type ? " active" : ""), href: "#/devices" }, `All (${devs.length})`),
    ...DEVICE_TYPES.map((t) => h("a", { class: "btn small" + (type === t ? " active" : ""), href: "#/devices/type/" + t }, `${t} (${devs.filter((d) => KIND_TYPE[d.kind] === t).length})`)));
  const rows = () => devs.filter((d) => (!type || KIND_TYPE[d.kind] === type)
    && (!q.value || JSON.stringify([d.name, d.host, d.facts?.hostname, d.facts?.model, d.facts?.serial, d.tags]).toLowerCase().includes(q.value.toLowerCase()))
    && (!fStatus.value || d.status === fStatus.value)
    && (!fOs.value || (KIND[d.kind] || d.kind) === fOs.value)
    && (!fVer.value || d.facts?.os_version === fVer.value)
    && (!fPlat.value || d.facts?.model === fPlat.value)
    && (!fLoc.value || (d.site || d.facts?.location) === fLoc.value));
  const link = (d, tab) => `#/device/${encodeURIComponent(d.name)}` + (tab ? "/" + tab : "");
  const render = () => {
    modes.replaceChildren(h("span", { class: "muted small" }, "Lists:"), ...["Basic", "Detail"].map((m) => h("button", { type: "button", class: "small" + (mode === m ? " active" : ""), onclick: () => pick(m) }, m)),
      h("span", { class: "muted small" }, " Graphs:"), ...["Bits", "CPU", "Memory", "Temperature"].map((m) => h("button", { type: "button", class: "small" + (mode === m ? " active" : ""), onclick: () => pick(m) }, m)));
    const list = rows();
    if (mode === "Basic") {
      box.replaceChildren(table([
        { label: "Status", sort: (d) => d.status, get: (d) => status(devState(d), d.status) },
        { label: "Device", sort: (d) => d.name, get: (d) => h("a", { href: link(d) }, d.name) },
        { label: "Type", sort: (d) => KIND_TYPE[d.kind], get: (d) => KIND_TYPE[d.kind] },
        { label: "Address", sort: (d) => d.host, get: (d) => d.host },
        { label: "Location", sort: (d) => d.site || d.facts?.location, get: (d) => d.site || d.facts?.location },
      ], list, { sortBy: 1, onRow: (d) => (location.hash = link(d)), empty: "No devices match." }));
    } else if (mode === "Detail") {
      box.replaceChildren(table([
        { label: "", sort: (d) => d.status, get: (d) => h("span", { class: "stripe " + devState(d), title: d.status }) },
        { label: "Device", sort: (d) => d.name, get: (d) => h("div", {}, h("a", { href: link(d), class: d.status === "down" ? "down-text" : "" }, d.name), h("div", { class: "muted small" }, [d.facts?.hostname, d.host].filter((x, i, a) => x && a.indexOf(x) === i).join(" · "))) },
        { label: "Metrics", sort: (d) => d.ports, get: (d) => h("div", { class: "metrics" },
          d.ports != null ? h("a", { href: link(d, "Ports"), title: "Ports" }, `${d.ports} ports`) : null,
          d.sensors ? h("a", { href: link(d, "Health"), title: "Sensors", class: d.sensors_alert ? "down-text" : "" }, `${d.sensors} sensors`) : null,
          d.managed ? h("a", { href: link(d, "Wireless") }, `${d.managed} APs/switches`) : null,
          d.clients ? h("a", { href: link(d, "Wireless") }, `${d.clients} clients`) : null) },
        { label: "Platform", sort: (d) => d.facts?.model, get: (d) => d.facts?.model },
        { label: "Device OS", sort: (d) => KIND[d.kind], get: (d) => h("div", {}, KIND[d.kind] || d.kind, h("div", { class: "muted small" }, d.facts?.os_version || "")) },
        { label: "Up/down time", num: true, sort: (d) => (d.status === "up" ? d.facts?.uptime_secs : -1), get: upDown },
        { label: "Location", sort: (d) => d.site || d.facts?.location, get: (d) => d.site || d.facts?.location },
        { label: "Traffic", num: true, sort: (d) => d.traffic_bps, get: (d) => (d.traffic_bps == null ? null : fmtBps(d.traffic_bps)) },
        { label: "Alerts", num: true, sort: (d) => d.alerts, get: (d) => d.alerts ? h("a", { href: link(d, "Alerts"), class: "badge alert" }, d.alerts) : null },
        { label: "Actions", get: (d) => h("span", { class: "acts" },
          h("a", { class: "btn small", href: link(d, "Graphs"), title: "Graphs" }, "Graphs"),
          h("a", { class: "btn small", href: link(d, "Console"), title: "Console" }, "Console"),
          h("a", { class: "btn small", href: `#/device/${encodeURIComponent(d.name)}/edit`, title: "Settings" }, d.editable ? "Edit" : "Settings")) },
      ], list, { sortBy: 1, empty: "No devices match." }));
    } else {
      const grid = h("div", { class: "devgraphs" });
      box.replaceChildren(list.length ? grid : h("div", { class: "empty-note" }, "No devices match."));
      for (const d of list) {
        const chart = h("div", { class: "thumb-chart" });
        grid.append(h("a", { class: "devgraph", href: link(d, "Graphs") }, h("div", { class: "toolbar" }, status(devState(d), ""), h("strong", {}, d.name), h("span", { class: "spacer" }), h("span", { class: "muted small" }, "24 h")), chart));
        api(`/devices/${encodeURIComponent(d.name)}/sparks?hours=24`).then((sp) => {
          let pairs = [], fmt = fmtPct, yMax = 100;
          if (mode === "Bits") { pairs = sp.traffic; fmt = fmtBps; yMax = null; }
          else if (mode === "CPU") pairs = sp.cpu;
          else if (mode === "Memory") pairs = sp.mem;
          else { const k = Object.keys(sp.sensors || {}).find((x) => x.startsWith("temperature:")); pairs = k ? sp.sensors[k] : []; fmt = (v) => v.toFixed(1) + " °C"; yMax = null; }
          chart.replaceChildren(lineChart([{ name: mode, color: "--series-1", points: (pairs || []).map(([t, v]) => ({ t, v })) }], { yFmt: fmt, yMax, height: 90, mini: true, range: { hours: 24 } }));
        }).catch(() => {});
      }
    }
  };
  for (const el of [fStatus, fOs, fVer, fPlat, fLoc]) el.addEventListener("change", render);
  q.addEventListener("input", render);
  main().replaceChildren(h("div", { class: "card" },
    h("div", { class: "toolbar" }, h("h2", {}, type ? `${type} devices` : "All devices"), h("span", { class: "spacer" }), chips,
      h("button", { class: "primary", type: "button", onclick: () => (location.hash = "#/devices/new") }, "Add device")),
    h("div", { class: "toolbar" }, modes),
    h("div", { class: "toolbar filters" }, q, fStatus, fOs, fVer, fPlat, fLoc, h("button", { type: "button", onclick: () => { q.value = ""; for (const el of [fStatus, fOs, fVer, fPlat, fLoc]) el.value = ""; render(); } }, "Reset")),
    box));
  render();
}

// A device keeps its color in the traffic chart while it is one of the busiest, whatever its rank.
let trafficSlots = {};
function trafficColors(names) {
  const kept = Object.fromEntries(names.filter((n) => trafficSlots[n]).map((n) => [n, trafficSlots[n]]));
  const free = ["--series-1", "--series-2", "--series-3"].filter((x) => !Object.values(kept).includes(x));
  for (const n of names) kept[n] ??= free.shift();
  trafficSlots = kept;
  return names.map((n) => kept[n]);
}

// Dashboard, in the spirit of the LibreNMS default dashboard: summary tiles, an
// availability map, top-N widgets, active alerts and the event log.
async function viewOverview() {
  setNav("overview");
  const [sum, devs, ports, alerts, slog] = await Promise.all([api("/summary"), api("/devices"), api("/ports"), api("/alerts"), api("/syslog?limit=10")]);
  const chip = (cls, text) => h("span", { class: "chip " + cls }, text);
  // One summary tile. `of` turns the value into "value / of" with a ring showing the share.
  const tile = (key, label, value, { of = null, color = "--good", chips = [], cls = "" } = {}) => h("div", { class: "tile " + cls, "data-key": key, "data-title": label },
    h("div", { class: "tile-head" }, h("span", { class: "tile-icon" }, icon(key)), h("div", { class: "label" }, label)),
    h("div", { class: "tile-body" }, h("div", { class: "value" }, value, of != null ? h("span", { class: "of" }, " / " + of) : null), of ? ring((value / of) * 100, color) : null),
    h("div", { class: "sub" }, ...chips));
  // availability map: one tile per device, plus one per AP/switch a controller manages
  const map = h("div", { class: "availmap" });
  for (const d of devs) {
    const st = d.status === "up" ? (d.warnings?.length ? "warn" : "up") : d.status;
    map.append(h("a", { class: "am " + st, href: "#/device/" + encodeURIComponent(d.name), title: `${d.name}: ${d.status}` },
      h("span", { class: "icon", "aria-hidden": "true" }, { up: "✓", down: "✕", warn: "!", pending: "…" }[st] || "?"), d.name));
  }
  const top = (rows, val, fmt, link, max) => rows.length ? h("div", { class: "toplist" }, ...rows.map((r) =>
    h("a", { href: link(r), class: "toprow" }, usageBar(r._label, max ? (val(r) / max) * 100 : val(r), fmt(val(r)), { relative: !!max })))) : h("div", { class: "empty-note" }, "No data yet.");
  const withLabel = (list, f) => list.map((x) => ({ ...x, _label: f(x) }));
  const topCpu = withLabel(devs.filter((d) => d.facts?.cpu_pct != null).sort((a, b) => b.facts.cpu_pct - a.facts.cpu_pct).slice(0, 8), (d) => d.name);
  const topMem = withLabel(devs.filter((d) => d.facts?.mem_pct != null).sort((a, b) => b.facts.mem_pct - a.facts.mem_pct).slice(0, 8), (d) => d.name);
  const portTotal = (p) => (p.in_bps || 0) + (p.out_bps || 0);
  const topPorts = withLabel(ports.filter((p) => portTotal(p) > 0 && !["loopback", "virtual", "tunnel"].includes(p.if_type)).sort((a, b) => portTotal(b) - portTotal(a)).slice(0, 8), (p) => `${p.device} ${p.name}` + (p.description ? ` (${p.description})` : ""));
  const portMax = topPorts.length ? portTotal(topPorts[0]) : 0;
  const active = unacked(alerts);
  const crit = active.filter((a) => a.severity === "critical").length;

  // Top devices by traffic, each with its 24-hour sparkline (LibreNMS "Top Devices" widget),
  // and the three busiest together in one large chart.
  const topDev = devs.filter((d) => d.traffic_bps > 0).sort((a, b) => b.traffic_bps - a.traffic_bps).slice(0, 6);
  const topDevBox = h("div"), trafficBox = h("div", { class: "traffic-box" });
  const history = topDev.map((d) => api(`/devices/${encodeURIComponent(d.name)}/sparks?hours=24`).then((sp) => sp.traffic || [], () => []));
  topDevBox.replaceChildren(topDev.length ? h("table", { class: "topdev" }, h("tbody", {}, ...topDev.map((d, i) => {
    const cell = h("td", {});
    history[i].then((pairs) => cell.replaceChildren(sparkline(pairs, { label: d.name, fmt: fmtBps })));
    return h("tr", {}, h("td", {}, h("a", { href: `#/device/${encodeURIComponent(d.name)}/Graphs/Traffic` }, d.name)), cell, h("td", { class: "num" }, fmtBps(d.traffic_bps)));
  }))) : h("div", { class: "empty-note" }, "No traffic measured yet."));
  const busiest = topDev.slice(0, 3);
  const colors = trafficColors(busiest.map((d) => d.name));
  Promise.all(history.slice(0, 3)).then((all) => trafficBox.replaceChildren(lineChart(
    busiest.map((d, i) => ({ name: d.name, color: colors[i], points: all[i].map(([t, v]) => ({ t, v })) })),
    { yFmt: fmtBps, height: 240, range: { hours: 24 } })));
  const share = (n, all) => (n === all ? "--good" : n / all >= 0.9 ? "--warning" : "--critical");
  const tiles = h("div", { class: "grid tiles" },
    tile("devices", "Devices up", sum.up, { of: sum.devices, color: share(sum.up, sum.devices),
      chips: [sum.down ? chip("critical", `${sum.down} down`) : null, sum.pending ? chip("", `${sum.pending} not polled yet`) : null, sum.devices && sum.up === sum.devices ? chip("ok", "all reachable") : null] }),
    // unused ports are normal, so this ring is a plain blue rather than a warning
    tile("ports", "Ports up", sum.ports_up, { of: sum.ports, color: "--series-1", chips: [chip("", `${sum.ports_down} down`), chip("", `${sum.ports_disabled} disabled`)] }),
    tile("managed", "Managed APs & switches", sum.managed_online, { of: sum.managed, color: share(sum.managed_online, sum.managed),
      chips: [!sum.managed ? chip("", "none found") : sum.managed_online < sum.managed ? chip("critical", `${sum.managed - sum.managed_online} offline`) : chip("ok", "all online")] }),
    tile("clients", "Clients", fmtNum(sum.clients), { chips: [chip("", "connected now")] }),
    tile("alerts", "Active alerts", active.length, { cls: crit ? "alerting" : "",
      chips: [crit ? chip("critical", `${crit} critical`) : null, active.length > crit ? chip("warning", `${active.length - crit} warning`) : null, active.length ? null : chip("ok", "all clear"),
        alerts.length > active.length ? chip("", `${alerts.length - active.length} acknowledged`) : null] }),
  );
  // Every widget is one card in a single grid, so any of them can be dragged anywhere.
  const widget = (key, title, size, head, ...kids) => h("div", { class: "card widget" + (size ? " " + size : ""), "data-key": key, "data-title": title },
    h("div", { class: "toolbar" }, h("h2", {}, title), h("span", { class: "spacer" }), ...head), ...kids);
  const dash = h("div", { class: "dash" },
    topDev.length ? widget("traffic", "Traffic on the busiest devices", "wide", [h("span", { class: "muted small" }, "in + out · last 24 h")], trafficBox) : null,
    widget("toptraffic", "Top devices by traffic", "", [h("span", { class: "muted small" }, "now · last 24 h")], topDevBox),
    widget("summary", "Device summary", "", [h("a", { href: "#/devices" }, "All devices")], deviceSummary(sum)),
    widget("availmap", "Availability map", "wide", [h("span", { class: "muted small" }, `${sum.up} up, ${sum.down} down, ${sum.pending} pending`)], map),
    widget("cpu", "Busiest devices (CPU)", "", [], top(topCpu, (d) => d.facts.cpu_pct, fmtPct, (d) => "#/device/" + encodeURIComponent(d.name))),
    widget("mem", "Memory use", "", [], top(topMem, (d) => d.facts.mem_pct, fmtPct, (d) => "#/device/" + encodeURIComponent(d.name))),
    widget("topports", "Top ports by traffic", "", [], top(topPorts, portTotal, fmtBps, (p) => `#/device/${encodeURIComponent(p.device)}/Ports/${encodeURIComponent(p.name)}`, portMax)),
    widget("alerts", "Active alerts", "", [h("a", { href: "#/alerts" }, "All alerts")], alertFeed(active.slice(0, 8))),
    widget("events", "Recent events", "", [h("a", { href: "#/events" }, "Event log")], eventFeed(sum.events.slice(0, 8))),
    widget("syslog", "Syslog", "double", [h("a", { href: "#/syslog" }, "All syslog")], slog.enabled ? syslogTable(slog.messages, true) : syslogOff(slog)),
  );
  sortable(tiles, "netctl.dash.tiles");
  sortable(dash, "netctl.dash.widgets");
  resizable(dash, "netctl.dash.sizes");
  masonry(dash);
  const reset = h("button", { type: "button", class: "small ghost", onclick: () => { localStorage.removeItem("netctl.dash.tiles"); localStorage.removeItem("netctl.dash.widgets"); localStorage.removeItem("netctl.dash.sizes"); viewOverview(); } }, "Reset layout");
  main().replaceChildren(tiles, dash,
    h("p", { class: "muted toolbar" }, "netctl " + sum.version, h("span", { class: "spacer" }), h("span", { class: "small" }, "Point at a tile or widget for its controls: drag ⠿ to move it, ◂ ▸ to make a widget narrower or wider. The layout is remembered in this browser."), reset),
  );
}

// Short lists of alerts and events for the dashboard, readable in a widget of any width.
// A long message is cut after two lines; the full text is in its tooltip and on the full page.
function feedRow({ severity, device, tab, ts, message, action }) {
  const cls = { ok: "ok", warning: "warning", critical: "critical" }[severity] || "";
  return h("div", { class: "feed-row" },
    h("span", { class: "chip feed-icon " + cls, "aria-hidden": "true" }, { ok: "✓", warning: "!", critical: "✕" }[severity] || "i"),
    h("div", { class: "feed-main" },
      h("div", { class: "feed-top" }, h("a", { href: `#/device/${encodeURIComponent(device)}/${tab}` }, device),
        h("span", { class: "muted small", title: fmtTime(ts) }, `${severity} · ${fmtAgo(ts)}`)),
      h("div", { class: "feed-msg", title: message }, message)), action);
}
const feed = (rows, empty) => rows.length ? h("div", { class: "feed" }, ...rows.map(feedRow)) : h("div", { class: "empty-note" }, empty);
const alertFeed = (list) => feed(list.map((a) => ({ severity: a.severity, device: a.device, tab: "Alerts", ts: a.since, message: a.message,
  action: h("button", { type: "button", class: "small", "aria-label": `Acknowledge alert on ${a.device}`, onclick: () => ackAlert(a, true) }, "Ack…") })), "No active alerts.");
const eventFeed = (list) => feed(list.map((e) => ({ severity: e.severity, device: e.device, tab: "Logs", ts: e.ts, message: e.message })), "No events yet.");

function eventsTable(evs, showDevice = true) {
  return table([
    { label: "Time", get: (e) => timeCell(e.ts) },
    { label: "Severity", get: (e) => h("span", { class: "sev " + e.severity }, e.severity) },
    ...(showDevice ? [{ label: "Device", get: (e) => h("a", { href: "#/device/" + encodeURIComponent(e.device) }, e.device) }] : []),
    { label: "Message", get: (e) => e.message },
  ], evs, { empty: "No events yet." });
}

// Acknowledged alerts stay listed (greyed, with who and why) but no longer count as active.
const unacked = (list) => (list || []).filter((a) => !a.ack_ts);
async function ackAlert(a, ack) {
  let note = "";
  if (ack) {
    const v = await modal(`Acknowledge alert on ${a.device}?`, [
      { text: `"${a.message}" will leave the active alerts until it clears. If it comes back, or a warning turns critical, it shows up again.` },
      { name: "note", label: "Note (optional)", placeholder: "e.g. disk cleanup scheduled Friday" }], "Acknowledge");
    if (!v) return;
    note = v.note;
  }
  try { await post("/alerts/ack", { device: a.device, key: a.key, ack, note }); toast(ack ? "Alert acknowledged" : "Acknowledgement removed"); route(); }
  catch (e) { toast(e.message, true); }
}
function alertsTable(list, showDevice, { actions = true } = {}) {
  return table([
    { label: "Severity", sort: (a) => (a.ack_ts ? 2 : a.severity === "critical" ? 0 : 1), get: (a) => h("span", { class: "sev " + (a.ack_ts ? "acked" : a.severity) }, a.ack_ts ? `${a.severity}, acked` : a.severity) },
    ...(showDevice ? [{ label: "Device", sort: (a) => a.device, get: (a) => h("a", { href: `#/device/${encodeURIComponent(a.device)}/Alerts` }, a.device) }] : []),
    { label: "Alert", get: (a) => a.ack_ts ? h("div", {}, a.message, h("div", { class: "muted small" }, `Acknowledged ${fmtAgo(a.ack_ts)} by ${a.ack_by || "web"}` + (a.ack_note ? `: ${a.ack_note}` : ""))) : a.message },
    { label: "Since", sort: (a) => a.since, get: (a) => h("span", { class: "nowrap", title: fmtTime(a.since) }, fmtAgo(a.since)) },
    ...(actions ? [{ label: "", get: (a) => h("button", { type: "button", class: "small", onclick: (e) => { e.stopPropagation(); ackAlert(a, !a.ack_ts); } }, a.ack_ts ? "Unacknowledge" : "Acknowledge…") }] : []),
  ], list, { empty: "No active alerts." });
}

// ---- device page
function deviceTabsFor(d) {
  const has = (k) => (d[k] || []).length > 0;
  return [
    ["Overview", true],
    ["Graphs", true],
    ["Health", has("sensors") || has("processors") || has("mempools") || has("storage")],
    ["Ports", has("interfaces")],
    ["VLANs", has("vlans")],
    ["Neighbours", has("neighbors")],
    ["Inventory", has("inventory")],
    ["ARP", has("arp")],
    ["VMs", has("guests") || d.kind === "proxmox"],
    ["Wireless", has("managed_devices") || has("client_list")],
    ["Firewall", has("firewall_rules") || d.kind === "fortigate" || d.kind === "opnsense"],
    ["Alerts", true],
    ["Syslog", true],
    ["Logs", true],
    ["Backups", true],
    ["Console", true],
  ].filter((t) => t[1]).map((t) => t[0]);
}

async function viewDevice(name, tab, sub) {
  setNav("");
  const [d, sp] = await Promise.all([api("/devices/" + encodeURIComponent(name)), api(`/devices/${encodeURIComponent(name)}/sparks?hours=24`)]);
  const tabsList = deviceTabsFor(d);
  if (tab === "Neighbors") tab = "Neighbours";
  tab = tabsList.includes(tab) ? tab : "Overview";
  const f = d.facts || {};
  const spark = (label, pairs, fmt, color) => h("div", { class: "hspark" }, h("span", { class: "muted small" }, label),
    sparkline(pairs, { label, fmt, color }), h("strong", {}, pairs?.length ? fmt(pairs[pairs.length - 1][1]) : "–"));
  const head = h("div", { class: "card devhead" },
    h("div", { class: "toolbar" },
      h("h1", {}, d.name), status(d.status),
      h("span", { class: "badge" }, KIND[d.kind] || d.kind),
      ...unacked(d.alerts).length ? [h("a", { class: "badge alert", href: `#/device/${encodeURIComponent(name)}/Alerts` }, `${unacked(d.alerts).length} alert${unacked(d.alerts).length > 1 ? "s" : ""}`)] : [],
      h("span", { class: "spacer" }),
      h("button", { type: "button", onclick: async (e) => { const page = pageNo; e.target.disabled = true; try { await post(`/devices/${encodeURIComponent(name)}/poll`); toast("Polled " + name); if (page === pageNo) route(); } catch (err) { toast(err.message, true); } finally { e.target.disabled = false; } } }, "Poll now"),
      h("button", { type: "button", onclick: () => (location.hash = `#/device/${encodeURIComponent(name)}/edit`) }, d.editable ? "Edit…" : "Settings"),
      d.editable ? h("button", { type: "button", class: "danger", onclick: () => deleteDevice(d) }, "Delete…") : null,
      h("button", { type: "button", class: "danger", onclick: () => doReboot(d) }, "Reboot…")),
    h("div", { class: "devsub" },
      h("div", { class: "muted" }, [f.model, f.os_version && (f.vendor ? f.vendor + " " : "") + f.os_version, d.host, f.location || d.site].filter(Boolean).join(" · "),
        f.uptime_secs != null ? ` · up ${fmtUptime(f.uptime_secs)}` : ""),
      h("div", { class: "sparks" },
        spark("CPU", sp.cpu, fmtPct, "--series-1"),
        spark("Memory", sp.mem, fmtPct, "--series-1"),
        spark("Traffic", sp.traffic, fmtBps, "--series-1"))),
    d.error ? h("p", { class: "sev critical" }, d.error) : null,
    ...(d.warnings || []).map((w) => h("p", { class: "sev warning" }, w)),
  );
  const tabs = h("div", { class: "tabs" }, ...tabsList.map((t) =>
    h("button", { type: "button", class: t === tab ? "active" : "", onclick: () => (location.hash = `#/device/${encodeURIComponent(name)}/${t}`) }, t)));
  const body = h("div");
  main().replaceChildren(head, tabs, body);
  const fn = { Overview: tabOverview, Graphs: tabGraphs, Health: tabHealth, Ports: tabPorts, VLANs: tabVlans, Neighbours: tabNeighbors, Inventory: tabInventory, ARP: tabArp,
    VMs: tabGuests, Wireless: tabWireless, Firewall: tabFirewall, Alerts: tabAlerts, Syslog: tabSyslog, Logs: tabLogs, Backups: tabBackups, Console: tabConsole }[tab];
  await fn(d, body, sub, sp);
}

async function act(name, action, okMsg) {
  try {
    const r = await post(`/devices/${encodeURIComponent(name)}/actions`, action);
    if (r.ok === false) { showOutput("Device reported a failure", r.output); return null; }
    toast(okMsg || "Done");
    return r;
  } catch (e) {
    toast(e.message, true);
    return null;
  }
}

async function doReboot(d, target) {
  const what = target ? `${target} (via ${d.name})` : d.name;
  if (!(await confirmBox("Reboot " + what + "?", "The device will drop off the network while it restarts.", "Reboot"))) return;
  await act(d.name, { type: "reboot", target: target || null }, "Reboot sent to " + what);
}

async function portActions(d, i) {
  const choice = await modal("Port " + i.name, [
    { name: "action", label: "Action", type: "select", options: [i.admin_up === false ? "Enable port" : "Disable port", "Set description", "Set access VLAN"] },
  ], "Next");
  if (!choice) return;
  if (choice.action.endsWith("port")) {
    const up = choice.action === "Enable port";
    if (!up && !(await confirmBox(`Disable ${i.name}?`, `Anything connected to ${i.name} on ${d.name} will lose its link.`, "Disable"))) return;
    await act(d.name, { type: "set_interface_admin", interface: i.name, up }, `${i.name} ${up ? "enabled" : "disabled"}`);
  } else if (choice.action === "Set description") {
    const v = await modal("Description for " + i.name, [{ name: "description", label: "Description", value: i.description || "" }], "Save");
    if (v) await act(d.name, { type: "set_interface_description", interface: i.name, description: v.description }, "Description saved");
  } else {
    const v = await modal("Access VLAN for " + i.name, [{ name: "vlan", label: "VLAN ID (1–4094)", type: "number", value: i.vlan || "" }], "Save");
    if (v && +v.vlan >= 1 && +v.vlan <= 4094) await act(d.name, { type: "set_access_vlan", interface: i.name, vlan: +v.vlan }, "VLAN set");
  }
}

const devApi = (d, path) => api(`/devices/${encodeURIComponent(d.name)}${path}`);
const card = (title, ...kids) => h("div", { class: "card" }, typeof title === "string" ? h("h2", {}, title) : title, ...kids);
const kv = (rows) => h("table", { class: "kv" }, h("tbody", {}, ...rows.filter((r) => r[1] != null && r[1] !== "").map(([k, v]) => h("tr", {}, h("th", {}, k), h("td", {}, v)))));
const portState = (i) => (i.admin_up === false ? "disabled" : i.oper_up ? "up" : i.oper_up === false ? "down" : "unknown");
const SENSOR_CLASSES = [["temperature", "Temperature"], ["fan", "Fans"], ["power", "Power"], ["voltage", "Voltage"], ["current", "Current"], ["dbm", "Optical power (dBm)"], ["humidity", "Humidity"], ["state", "State"], ["other", "Other"]];

// Overview: system facts, overall traffic, port summary, availability and health at a glance.
async function tabOverview(d, body) {
  const f = d.facts || {};
  const ifs = d.interfaces || [];
  let r = { hours: 24 };
  const trafficBox = h("div"), cpuBox = h("div"), memBox = h("div");
  const loadCharts = async () => {
    const [tr, ser] = await Promise.all([devApi(d, `/traffic?${rq(r)}`), devApi(d, `/series?${rq(r)}`)]);
    trafficBox.replaceChildren(h("div", { class: "chart-head" }, h("h2", {}, "Overall traffic"), rangePicker(r, (x) => { r = x; loadCharts(); })),
      lineChart([
        { name: "In", color: "--series-1", points: tr.map((p) => ({ t: p.ts, v: p.in_bps })) },
        { name: "Out", color: "--series-2", neg: true, points: tr.map((p) => ({ t: p.ts, v: p.out_bps })) },
      ], { yFmt: fmtBps, height: 200, range: r }));
    cpuBox.replaceChildren(lineChart([{ name: "CPU", color: "--series-1", points: ser.filter((p) => p.cpu != null).map((p) => ({ t: p.ts, v: p.cpu })) }], { yFmt: fmtPct, yMax: 100, height: 120, range: r }));
    memBox.replaceChildren(lineChart([{ name: "Memory", color: "--series-1", points: ser.filter((p) => p.mem != null).map((p) => ({ t: p.ts, v: p.mem })) }], { yFmt: fmtPct, yMax: 100, height: 120, range: r }));
  };
  const [avail, evs] = await Promise.all([devApi(d, "/availability?days=90"), api(`/events?device=${encodeURIComponent(d.name)}&limit=8`)]);

  const counts = { total: ifs.length, up: 0, down: 0, disabled: 0 };
  for (const i of ifs) { const st = portState(i); if (counts[st] != null) counts[st]++; }
  const portList = h("div", { class: "portlist" }, ...ifs.map((i) => {
    const st = portState(i);
    return h("a", { class: "pchip " + st, href: `#/device/${encodeURIComponent(d.name)}/Ports/${encodeURIComponent(i.name)}`, title: `${i.name}: ${st}` + (i.description ? ` (${i.description})` : "") }, h("span", { class: "dot" }), i.name);
  }));

  const availBar = h("div", { class: "availbar", role: "img", "aria-label": `Availability over ${avail.days.length} days` });
  const tip = $("#tooltip");
  for (const day of avail.days) {
    const lvl = day.pct == null ? "none" : day.pct >= 99.9 ? "good" : day.pct >= 95 ? "warn" : "bad";
    const seg = h("span", { class: "seg " + lvl });
    seg.addEventListener("mousemove", (ev) => {
      tip.replaceChildren(h("div", { class: "muted" }, new Date(day.ts * 1000).toLocaleDateString() + " – " + new Date((day.ts + 86400) * 1000).toLocaleDateString()),
        h("div", { class: "row" }, h("span", {}, "Reachable"), h("strong", {}, day.pct == null ? "no data" : day.pct.toFixed(2) + "%")));
      tip.hidden = false; tip.style.left = Math.min(ev.clientX + 14, window.innerWidth - 220) + "px"; tip.style.top = ev.clientY + 14 + "px";
    });
    seg.addEventListener("mouseleave", () => (tip.hidden = true));
    availBar.append(seg);
  }

  const sensors = d.sensors || [];
  const byClass = (c) => sensors.filter((x) => x.class === c);
  const sensorBadge = (x) => h("span", { class: "sbadge " + x.status, title: x.name },
    x.status === "warning" || x.status === "critical" ? h("span", { class: "flag" }, "!") : null, h("span", { class: "sname" }, x.name), h("strong", {}, fmtSensor(x)));
  const healthRows = SENSOR_CLASSES.map(([c, label]) => byClass(c).length ? h("div", { class: "hgroup" }, h("div", { class: "muted small" }, label), h("div", { class: "sbadges" }, ...byClass(c).map(sensorBadge))) : null).filter(Boolean);
  const poe = d.poe;

  const left = h("div", {},
    card("System", kv([
      ["System name", f.hostname],
      ["Address", d.host],
      ["Hardware", f.model],
      ["Operating system", [KIND[d.kind] || d.kind, f.os_version].filter(Boolean).join(" ")],
      ["Serial", f.serial],
      ["Object ID", f.object_id ? h("span", { class: "mono" }, f.object_id) : null],
      ["Contact", f.contact],
      ["Location", f.location],
      ["Site", d.site],
      ["Device added", d.first_seen ? `${fmtAgo(d.first_seen)} (${fmtTime(d.first_seen)})` : null],
      ["Last polled", d.last_poll ? `${fmtAgo(d.last_poll)} (${fmtTime(d.last_poll)})` : "never"],
      ["Data from", (d.sources || []).join(", ")],
      ["Uptime", f.uptime_secs != null ? fmtUptime(f.uptime_secs) : null],
      ["Description", f.description],
    ])),
    h("div", { class: "card", "data-key": "Overall traffic", "data-title": "Overall traffic" }, trafficBox),
    ifs.length ? card(h("div", { class: "toolbar" }, h("h2", {}, "Ports"), h("span", { class: "spacer" }), h("a", { href: `#/device/${encodeURIComponent(d.name)}/Ports` }, "All ports")),
      h("div", { class: "pcounts" },
        h("span", {}, h("strong", {}, counts.total), " total"),
        h("span", { class: "pchip up" }, h("span", { class: "dot" }), h("strong", {}, counts.up), " up"),
        h("span", { class: "pchip down" }, h("span", { class: "dot" }), h("strong", {}, counts.down), " down"),
        h("span", { class: "pchip disabled" }, h("span", { class: "dot" }), h("strong", {}, counts.disabled), " disabled")),
      portList) : null,
    card(h("div", { class: "toolbar" }, h("h2", {}, `Availability (${avail.days.length} days)`), h("span", { class: "spacer" }),
      h("strong", {}, avail.pct == null ? "no data" : avail.pct.toFixed(3) + "% reachable")), availBar,
      h("div", { class: "muted small availlegend" }, h("span", { class: "seg good" }), "100%", h("span", { class: "seg warn" }), "95–99.9%", h("span", { class: "seg bad" }), "below 95%", h("span", { class: "seg none" }), "no data")),
    card(h("div", { class: "toolbar" }, h("h2", {}, "Recent events"), h("span", { class: "spacer" }), h("a", { href: `#/device/${encodeURIComponent(d.name)}/Logs` }, "All events")), eventsTable(evs, false)),
  );
  const procs = d.processors || [], pools = d.mempools || [], disks = d.storage || [];
  const right = h("div", {},
    unacked(d.alerts).length ? card(h("div", { class: "toolbar" }, h("h2", {}, "Active alerts")), alertsTable(unacked(d.alerts), false)) : null,
    card(h("div", { class: "toolbar" }, h("h2", {}, "Processors"), h("span", { class: "spacer" }), h("span", { class: "muted" }, f.cpu_pct != null ? `average ${fmtPct(f.cpu_pct)}` : "")),
      cpuBox, ...procs.map((p) => usageBar(p.name, p.load_pct))),
    card(h("div", { class: "toolbar" }, h("h2", {}, "Memory"), h("span", { class: "spacer" }), h("span", { class: "muted" }, f.mem_pct != null ? `${fmtPct(f.mem_pct)} used` : "")),
      memBox, ...pools.map((m) => usageBar(m.name, usagePct(m), `${fmtBytes(m.used)} / ${fmtBytes(m.total)} (${fmtPct(usagePct(m))})`))),
    disks.length ? card("Storage", ...disks.map((m) => usageBar(m.name, usagePct(m), `${fmtBytes(m.used)} / ${fmtBytes(m.total)} (${fmtPct(usagePct(m))})`))) : null,
    healthRows.length ? card(h("div", { class: "toolbar" }, h("h2", {}, "Health"), h("span", { class: "spacer" }), h("a", { href: `#/device/${encodeURIComponent(d.name)}/Health` }, "Health details")), ...healthRows) : null,
    poe ? card("Power over Ethernet", kv([
      ["Powered devices connected", poe.ports_delivering],
      ["Power drawn", poe.consumption_w != null ? `${poe.consumption_w} W` : null],
      ["Power budget", poe.budget_w != null ? `${poe.budget_w} W` : null],
    ]), poe.budget_w ? usageBar("Budget used", (poe.consumption_w / poe.budget_w) * 100) : null) : null,
    (d.managed_devices || []).length ? card("Managed devices", kv([
      ["Online", `${d.managed_online} of ${d.managed}`], ["Clients", d.clients]])) : null,
  );
  const keyCards = (col, prefix) => [...col.children].forEach((c, n) => { if (c.dataset.key) return; c.dataset.key = prefix + (c.querySelector("h2")?.textContent || n).replace(/\s*\(.*$/, ""); c.dataset.title = c.querySelector("h2")?.textContent || "card"; });
  keyCards(left, ""); keyCards(right, "");
  sortable(left, "netctl.device.left");
  sortable(right, "netctl.device.right");
  body.replaceChildren(h("div", { class: "grid devgrid" }, left, right),
    h("p", { class: "muted small toolbar" }, h("span", {}, "Point at a box and drag its ⠿ handle to rearrange this page. The order is kept for every device."), h("span", { class: "spacer" }),
      h("button", { type: "button", class: "small ghost", onclick: () => { localStorage.removeItem("netctl.device.left"); localStorage.removeItem("netctl.device.right"); tabOverview(d, body); } }, "Reset layout")));
  await loadCharts();
}

// Graphs: pick a metric, see it at every preset range (thumbnails), and large for the chosen one.
const GRAPHS = {
  Traffic: { src: "traffic", fmt: fmtBps, series: (p) => [["In", "--series-1", p.map((x) => ({ t: x.ts, v: x.in_bps })), false], ["Out", "--series-2", p.map((x) => ({ t: x.ts, v: x.out_bps })), true]] },
  Packets: { src: "traffic", fmt: fmtPps, series: (p) => [["In", "--series-1", p.map((x) => ({ t: x.ts, v: x.in_pps })), false], ["Out", "--series-2", p.map((x) => ({ t: x.ts, v: x.out_pps })), true]] },
  Errors: { src: "traffic", fmt: (v) => v.toFixed(2) + "/s", series: (p) => [["In", "--series-1", p.map((x) => ({ t: x.ts, v: x.in_err })), false], ["Out", "--series-2", p.map((x) => ({ t: x.ts, v: x.out_err })), true]] },
  CPU: { src: "series", fmt: fmtPct, max: 100, series: (p) => [["CPU", "--series-1", p.filter((x) => x.cpu != null).map((x) => ({ t: x.ts, v: x.cpu }))]] },
  Memory: { src: "series", fmt: fmtPct, max: 100, series: (p) => [["Memory", "--series-1", p.filter((x) => x.mem != null).map((x) => ({ t: x.ts, v: x.mem }))]] },
  Clients: { src: "series", fmt: (v) => Math.round(v), series: (p) => [["Clients", "--series-1", p.filter((x) => x.clients != null).map((x) => ({ t: x.ts, v: x.clients }))]] },
  Availability: { src: "series", fmt: fmtPct, max: 100, series: (p) => [["Reachable", "--series-1", p.map((x) => ({ t: x.ts, v: x.up * 100 }))]] },
};
const toSeries = (g, pts) => g.series(pts).map(([name, color, points, neg]) => ({ name, color, points, neg }));

function graphPage(title, fetcher, g, initial) {
  let r = initial || { hours: 24 };
  const thumbs = h("div", { class: "thumbs" });
  const big = h("div");
  const loadBig = async () => {
    const pts = await fetcher(r);
    big.replaceChildren(h("div", { class: "chart-head" }, h("h2", {}, `${title}: ${rangeLabel(r)}`), rangePicker(r, (x) => { r = x; loadBig(); markThumbs(); })),
      lineChart(toSeries(g, pts), { yFmt: g.fmt, yMax: g.max, height: 300, range: r }));
  };
  const markThumbs = () => thumbs.querySelectorAll(".thumb").forEach((t) => t.classList.toggle("active", !r.from && +t.dataset.hours === r.hours));
  for (const [hrs, label] of RANGES) {
    const box = h("div", { class: "thumb-chart" });
    const t = h("button", { type: "button", class: "thumb", "data-hours": hrs, onclick: () => { r = { hours: hrs }; loadBig(); markThumbs(); } }, h("span", { class: "small" }, label), box);
    thumbs.append(t);
    fetcher({ hours: hrs }).then((pts) => box.replaceChildren(lineChart(toSeries(g, pts), { yFmt: g.fmt, yMax: g.max, height: 60, mini: true, range: { hours: hrs } }))).catch(() => {});
  }
  markThumbs();
  loadBig();
  return h("div", {}, h("div", { class: "card" }, thumbs), h("div", { class: "card" }, big));
}

async function tabGraphs(d, body, sub) {
  const pick = GRAPHS[sub] ? sub : "Traffic";
  const g = GRAPHS[pick];
  const sel = h("div", { class: "range graphsel" }, ...Object.keys(GRAPHS).map((k) =>
    h("button", { type: "button", class: "small" + (k === pick ? " active" : ""), onclick: () => (location.hash = `#/device/${encodeURIComponent(d.name)}/Graphs/${k}`) }, k)));
  body.replaceChildren(h("div", { class: "toolbar" }, sel), graphPage(pick, (r) => devApi(d, `/${g.src}?${rq(r)}`), g));
}

// Health: every sensor with its 24-hour trend; click one for its full graph.
async function tabHealth(d, body, sub, sp) {
  const sensors = d.sensors || [];
  const graph = h("div");
  const showSensor = (x) => {
    const g = { fmt: (v) => (Math.round(v * 10) / 10) + (x.unit ? " " + x.unit : ""), series: (p) => [[x.name, "--series-1", p.map((q) => ({ t: q.ts, v: q.v }))]] };
    graph.replaceChildren(graphPage(`${x.name}`, (r) => devApi(d, `/sensor?key=${encodeURIComponent(x.key)}&${rq(r)}`), g));
    graph.scrollIntoView({ behavior: "smooth", block: "nearest" });
  };
  const sections = SENSOR_CLASSES.map(([c, label]) => {
    const list = sensors.filter((x) => x.class === c);
    if (!list.length) return null;
    return card(`${label} (${list.length})`, table([
      { label: "Status", sort: (x) => x.status, get: (x) => status(x.status === "ok" ? "up" : x.status === "critical" ? "down" : x.status === "warning" ? "warn" : "unknown", x.status) },
      { label: "Sensor", sort: (x) => x.name, get: (x) => x.name },
      { label: "Current", num: true, sort: (x) => x.value, get: (x) => fmtSensor(x) },
      { label: "Last 24 hours", get: (x) => x.value != null ? sparkline(sp.sensors?.[x.key] || [], { label: x.name, fmt: (v) => fmtSensor({ ...x, value: v, state: null }) }) : null },
    ], list, { sortBy: 1, onRow: (x) => x.value != null && showSensor(x) }));
  }).filter(Boolean);
  const procs = d.processors || [], pools = d.mempools || [], disks = d.storage || [];
  body.replaceChildren(
    graph,
    h("div", { class: "grid three" },
      procs.length ? card("Processors", ...procs.map((p) => usageBar(p.name, p.load_pct))) : null,
      pools.length ? card("Memory pools", ...pools.map((m) => usageBar(m.name, usagePct(m), `${fmtBytes(m.used)} / ${fmtBytes(m.total)}`))) : null,
      disks.length ? card("Storage", ...disks.map((m) => usageBar(m.name, usagePct(m), `${fmtBytes(m.used)} / ${fmtBytes(m.total)}`))) : null),
    ...sections,
    sections.length ? h("p", { class: "muted" }, "Click a sensor with a value to see its history.") : card("Sensors", h("div", { class: "empty-note" }, "No temperature, fan or power sensors reported over SNMP.")),
  );
}

// Ports: the detailed table from LibreNMS, plus traffic, packets and errors per port.
function portColumns(showDevice) {
  return [
    ...(showDevice ? [{ label: "Device", sort: (i) => i.device, get: (i) => h("a", { href: `#/device/${encodeURIComponent(i.device)}/Ports` }, i.device) }] : []),
    { label: "Status", sort: portState, get: (i) => { const st = portState(i); return status({ up: "up", down: "down", disabled: "pending" }[st] || "unknown", st); } },
    { label: "Port", fixed: true, sort: (i) => i.name, get: (i) => showDevice ? h("a", { href: `#/device/${encodeURIComponent(i.device)}/Ports/${encodeURIComponent(i.name)}` }, i.name) : i.name },
    { label: "Description", sort: (i) => i.description, get: (i) => i.description },
    { label: "Changed", num: true, sort: (i) => i.last_change_secs, get: (i) => (i.last_change_secs == null ? null : h("span", { title: fmtTime(Date.now() / 1000 - i.last_change_secs) }, fmtUptime(i.last_change_secs) + " ago")) },
    { label: "Speed", num: true, sort: (i) => i.speed_mbps, get: (i) => fmtSpeed(i.speed_mbps) },
    { label: "Duplex", sort: (i) => i.duplex, get: (i) => i.duplex },
    { label: "VLAN", num: true, sort: (i) => i.vlan, get: (i) => i.vlan },
    { label: "In", num: true, sort: (i) => i.in_bps, get: (i) => fmtBps(i.in_bps) },
    { label: "Out", num: true, sort: (i) => i.out_bps, get: (i) => fmtBps(i.out_bps) },
    { label: "Pkts in", num: true, sort: (i) => i.in_pps, get: (i) => (i.in_pps == null ? null : fmtPps(i.in_pps)) },
    { label: "Pkts out", num: true, sort: (i) => i.out_pps, get: (i) => (i.out_pps == null ? null : fmtPps(i.out_pps)) },
    { label: "Err rate", num: true, sort: (i) => (i.in_err_rate || 0) + (i.out_err_rate || 0), get: (i) => (i.in_err_rate == null ? null : `${i.in_err_rate.toFixed(2)}/${i.out_err_rate.toFixed(2)}`) },
    { label: "Errors in/out", num: true, sort: (i) => (i.in_errors || 0) + (i.out_errors || 0), get: (i) => (i.in_errors == null ? null : `${fmtNum(i.in_errors)}/${fmtNum(i.out_errors ?? 0)}`) },
    { label: "Media", sort: (i) => i.if_type, get: (i) => i.if_type },
    { label: "MAC", get: (i) => (i.mac ? h("span", { class: "mono" }, i.mac) : null) },
    { label: "IP", sort: (i) => i.ip, get: (i) => i.ip },
    { label: "PoE", get: (i) => (i.poe_delivering == null ? null : i.poe_delivering ? "powering" : "off") },
  ];
}

// Columns hidden until someone turns them on.
const PORT_HIDDEN = ["Pkts in", "Pkts out", "Errors in/out", "MAC", "PoE"];

function portFilter(all, render) {
  const filter = h("input", { type: "search", placeholder: "Filter ports…" });
  const state = h("select", {}, ...["All ports", "Up", "Down", "Disabled", "With errors"].map((o) => h("option", {}, o)));
  const apply = () => {
    const q = filter.value.toLowerCase();
    const st = state.value;
    render(all.filter((i) => (!q || [i.device, i.name, i.description, i.ip, i.mac].join(" ").toLowerCase().includes(q))
      && (st === "All ports" || (st === "With errors" ? (i.in_err_rate || i.out_err_rate) > 0 : portState(i) === st.toLowerCase()))));
  };
  filter.addEventListener("input", apply);
  state.addEventListener("change", apply);
  return { controls: [state, filter], apply };
}

async function tabPorts(d, body, sub) {
  const ifs = d.interfaces || [];
  const graph = h("div");
  const list = h("div");
  const showGraph = (i) => {
    const fetcher = (r) => devApi(d, `/port?if=${encodeURIComponent(i.name)}&${rq(r)}`);
    let r = { hours: 24 };
    const box = h("div");
    const load = async () => {
      const pts = await fetcher(r);
      box.replaceChildren(
        h("div", { class: "chart-head" }, h("h2", {}, `${i.name}` + (i.description ? ` (${i.description})` : "") + `: ${rangeLabel(r)}`),
          h("span", { class: "toolbar" }, rangePicker(r, (x) => { r = x; load(); }), h("button", { class: "small", type: "button", onclick: () => portActions(d, i) }, "Change port…"))),
        h("h2", { class: "sub" }, "Traffic"), lineChart(toSeries(GRAPHS.Traffic, pts), { yFmt: fmtBps, height: 240, range: r }),
        h("div", { class: "grid two" },
          h("div", {}, h("h2", { class: "sub" }, "Packets"), lineChart(toSeries(GRAPHS.Packets, pts), { yFmt: fmtPps, height: 140, range: r })),
          h("div", {}, h("h2", { class: "sub" }, "Errors"), pts.some((p) => p.in_err || p.out_err)
            ? lineChart(toSeries(GRAPHS.Errors, pts), { yFmt: GRAPHS.Errors.fmt, height: 140, range: r })
            : h("p", { class: "muted" }, "No errors in this period."))));
    };
    graph.replaceChildren(h("div", { class: "card" }, box));
    load().then(() => graph.scrollIntoView({ behavior: "smooth", block: "nearest" }));
  };
  const allCols = [...portColumns(false), { label: "", get: (i) => h("button", { class: "small", type: "button", onclick: () => portActions(d, i) }, "Change…") }];
  const cc = columnChooser(allCols, "netctl.ports.device.cols", () => f.apply(), PORT_HIDDEN);
  const f = portFilter(ifs, (rows) => list.replaceChildren(table(cc.visible(), rows, { onRow: showGraph, empty: ifs.length ? "No ports match." : "No interfaces reported (add SNMP, or check the driver credentials)." })));
  f.apply();
  body.replaceChildren(graph, h("div", { class: "card" },
    h("div", { class: "toolbar" }, h("h2", {}, `Ports (${ifs.length})`), h("span", { class: "spacer" }), ...f.controls, cc.control),
    h("p", { class: "muted" }, "Click a port for its traffic, packet and error graphs. Click a column title to sort."), list));
  const pre = sub && ifs.find((i) => i.name === sub);
  if (pre) showGraph(pre);
}

async function tabVlans(d, body) {
  const ifs = d.interfaces || [];
  body.replaceChildren(card(`VLANs (${(d.vlans || []).length})`, table([
    { label: "VLAN", num: true, sort: (v) => v.id, get: (v) => v.id },
    { label: "Name", sort: (v) => v.name, get: (v) => v.name },
    { label: "Access ports", get: (v) => ifs.filter((i) => i.vlan === v.id).map((i) => i.name).join(", ") },
  ], d.vlans || [], { sortBy: 0 })));
}

async function tabNeighbors(d, body) {
  body.replaceChildren(card("LLDP / CDP neighbours and uplinks", table([
    { label: "Local port", sort: (n) => n.local_port, get: (n) => n.local_port },
    { label: "Neighbour", sort: (n) => n.remote_name, get: (n) => n.remote_name },
    { label: "Remote port", get: (n) => n.remote_port },
    { label: "Address", get: (n) => n.remote_ip },
    { label: "Learned via", get: (n) => n.protocol },
  ], d.neighbors || [], { empty: "No neighbours seen. Enable LLDP or CDP on the device." })));
}

// Inventory: the ENTITY-MIB tree (chassis, modules, PSUs, fans, transceivers), indented by containment.
async function tabInventory(d, body) {
  const items = d.inventory || [];
  const kids = new Map();
  for (const it of items) { const k = it.parent || 0; if (!kids.has(k)) kids.set(k, []); kids.get(k).push(it); }
  const ids = new Set(items.map((i) => i.index));
  const ordered = [];
  const walk = (p, depth) => { for (const it of kids.get(p) || []) { ordered.push([it, depth]); walk(it.index, depth + 1); } };
  for (const it of items) if (!it.parent || !ids.has(it.parent)) { ordered.push([it, 0]); walk(it.index, 1); }
  body.replaceChildren(card(`Inventory (${items.length})`, table([
    { label: "Name", get: ([it, depth]) => { const s = h("span", { class: "tree" }, it.name || it.description || `#${it.index}`); s.style.paddingLeft = depth * 18 + "px"; return s; } },
    { label: "Class", get: ([it]) => it.class },
    { label: "Description", get: ([it]) => it.description },
    { label: "Model", get: ([it]) => it.model },
    { label: "Serial", get: ([it]) => (it.serial ? h("span", { class: "mono" }, it.serial) : null) },
    { label: "Hardware", get: ([it]) => it.hardware_rev },
    { label: "Firmware", get: ([it]) => it.firmware_rev },
    { label: "Software", get: ([it]) => it.software_rev },
  ], ordered)));
}

async function tabArp(d, body) {
  const all = d.arp || [];
  const list = h("div");
  const filter = h("input", { type: "search", placeholder: "Filter by IP, MAC or interface…" });
  const render = () => {
    const q = filter.value.toLowerCase();
    list.replaceChildren(table([
      { label: "IP address", sort: (a) => a.ip.split(".").map((x) => x.padStart(3, "0")).join("."), get: (a) => a.ip },
      { label: "MAC address", sort: (a) => a.mac, get: (a) => h("span", { class: "mono" }, a.mac) },
      { label: "Interface", sort: (a) => a.interface, get: (a) => a.interface },
    ], all.filter((a) => !q || [a.ip, a.mac, a.interface].join(" ").toLowerCase().includes(q)), { sortBy: 0, empty: "No entries match." }));
  };
  filter.addEventListener("input", render);
  render();
  body.replaceChildren(h("div", { class: "card" }, h("div", { class: "toolbar" }, h("h2", {}, `ARP table (${all.length})`), h("span", { class: "spacer" }), filter), list));
}

async function tabAlerts(d, body) {
  body.replaceChildren(
    card("Active alerts", alertsTable(unacked(d.alerts), false)),
    ...((d.alerts || []).some((a) => a.ack_ts) ? [card("Acknowledged", alertsTable(d.alerts.filter((a) => a.ack_ts), false))] : []),
    card("Alert rules", h("p", { class: "muted" }, "Built-in rules, checked on every poll: device unreachable; a processor at 90% or more; a memory pool at 90% or more; storage at 90% (warning) or 95% (critical); a sensor reporting warning or critical; a managed AP or switch offline; PoE draw at 90% of the budget. Each alert writes an event when it starts and when it clears.")),
  );
}

async function tabLogs(d, body) {
  const evs = await api(`/events?device=${encodeURIComponent(d.name)}&limit=500`);
  body.replaceChildren(card(`netctl events for ${d.name} (${evs.length})`, eventsTable(evs, false)));
}

// Syslog: messages the device sent to netctl, and the device's own log buffer read over SSH.
async function tabSyslog(d, body) {
  const slog = await api(`/syslog?device=${encodeURIComponent(d.name)}&limit=500`);
  const bufBox = h("div", {}, h("p", { class: "muted" }, "Reads the log kept on the device (for example show logging) over SSH."));
  const readBtn = h("button", { type: "button", class: "primary", onclick: async () => {
    readBtn.disabled = true; readBtn.textContent = "Reading…";
    try {
      const r = await api(`/devices/${encodeURIComponent(d.name)}/devicelog`);
      bufBox.replaceChildren(r.ok ? h("div", {}, h("div", { class: "muted small" }, r.command), cliPre(r.text)) : h("p", { class: "sev critical" }, r.error));
    } catch (e) { bufBox.replaceChildren(h("p", { class: "sev critical" }, e.message)); }
    readBtn.disabled = false; readBtn.textContent = "Read again";
  } }, "Read device log");
  body.replaceChildren(
    card(h("div", { class: "toolbar" }, h("h2", {}, "Device log buffer"), h("span", { class: "spacer" }), readBtn), bufBox),
    card(`Syslog received (${slog.messages.length})`, slog.enabled ? syslogTable(slog.messages, false) : syslogOff(slog)));
}

// Proxmox guests: every VM and container with its state, load and power controls.
async function tabGuests(d, body) {
  const all = d.guests || [];
  const list = h("div");
  const power = async (g, op) => {
    const label = { start: "Start", shutdown: "Shut down", stop: "Stop (power off)", reboot: "Reboot" }[op];
    if (op !== "start" && !(await confirmBox(`${label} ${g.kind.toLowerCase()} ${g.id} (${g.name})?`, op === "stop" ? "This cuts power to the guest without a clean shutdown." : "Anything running on it will be interrupted.", label))) return;
    try {
      const r = await post(`/devices/${encodeURIComponent(d.name)}/actions`, { type: "guest_power", id: g.id, op });
      toast(r.ok === false ? r.output : `${label}: ${g.name} (task started)`, r.ok === false);
      const page = pageNo;
      setTimeout(() => post(`/devices/${encodeURIComponent(d.name)}/poll`).then(() => { if (page === pageNo) route(); }).catch(() => {}), 4000);
    } catch (e) { toast(e.message, true); }
  };
  const btn = (g, op, text) => h("button", { type: "button", class: "small" + (op === "stop" ? " danger" : ""), onclick: (e) => { e.stopPropagation(); power(g, op); } }, text);
  const cols = [
    { label: "ID", num: true, sort: (g) => g.id, get: (g) => g.id },
    { label: "Name", fixed: true, sort: (g) => g.name, get: (g) => g.name },
    { label: "Type", sort: (g) => g.kind, get: (g) => g.kind },
    { label: "Node", sort: (g) => g.node, get: (g) => g.node },
    { label: "Status", sort: (g) => g.status, get: (g) => g.template ? status("pending", "template") : status(g.status === "running" ? "up" : g.status === "stopped" ? "down" : "warn", g.status) },
    { label: "CPU", num: true, sort: (g) => g.cpu_pct, get: (g) => g.status === "running" && g.cpu_pct != null ? `${fmtPct(g.cpu_pct)} of ${g.cpus}` : null },
    { label: "Memory", num: true, sort: (g) => g.mem_used, get: (g) => g.mem_total ? (g.status === "running" ? `${fmtBytes(g.mem_used)} / ${fmtBytes(g.mem_total)}` : fmtBytes(g.mem_total)) : null },
    { label: "Disk", num: true, sort: (g) => g.disk_total, get: (g) => (g.disk_total ? fmtBytes(g.disk_total) : null) },
    { label: "Uptime", num: true, sort: (g) => g.uptime_secs, get: (g) => (g.uptime_secs ? fmtUptime(g.uptime_secs) : null) },
    { label: "Net in/out", num: true, sort: (g) => (g.net_in || 0) + (g.net_out || 0), get: (g) => (g.net_in == null ? null : `${fmtBytes(g.net_in)} / ${fmtBytes(g.net_out)}`) },
    { label: "Tags", sort: (g) => g.tags, get: (g) => g.tags },
    { label: "", fixed: true, get: (g) => g.template ? null : h("span", { class: "acts" }, ...(g.status === "running"
      ? [btn(g, "shutdown", "Shut down"), btn(g, "reboot", "Reboot"), btn(g, "stop", "Stop")]
      : [btn(g, "start", "Start")])) },
  ];
  const cc = columnChooser(cols, "netctl.guests.cols", () => render(), ["Disk", "Tags"]);
  const filter = h("input", { type: "search", placeholder: "Filter VMs…" });
  const state = h("select", {}, ...["All", "Running", "Stopped"].map((o) => h("option", {}, o)));
  const render = () => {
    const q = filter.value.toLowerCase(), st = state.value.toLowerCase();
    list.replaceChildren(table(cc.visible(), all.filter((g) => (!q || [g.id, g.name, g.node, g.tags].join(" ").toLowerCase().includes(q)) && (st === "all" || g.status === st)),
      { sortBy: 0, empty: all.length ? "No VMs match." : (d.warnings || []).find((w) => /pvesh|guests/.test(w)) || "No VMs or containers reported. netctl reads them with an API token, or over SSH as root (or a user allowed \"sudo -n pvesh\")." }));
  };
  filter.addEventListener("input", render);
  state.addEventListener("change", render);
  render();
  const running = all.filter((g) => g.status === "running").length;
  body.replaceChildren(h("div", { class: "card" },
    h("div", { class: "toolbar" }, h("h2", {}, `VMs and containers (${running} running of ${all.length})`), h("span", { class: "spacer" }), state, filter, cc.control),
    h("p", { class: "muted" }, "Shut down asks the guest OS to stop cleanly; Stop powers it off. Net in/out counts bytes since the guest started."), list));
}

async function tabWireless(d, body) {
  const managed = d.managed_devices || [];
  const clients = d.client_list || [];
  const cf = h("input", { type: "search", placeholder: "Filter clients…" });
  const clientBox = h("div");
  const renderClients = () => {
    const q = cf.value.toLowerCase();
    clientBox.replaceChildren(table([
      { label: "Name", get: (c) => c.name },
      { label: "MAC", get: (c) => h("span", { class: "mono" }, c.mac) },
      { label: "IP", get: (c) => c.ip },
      { label: "SSID / network", get: (c) => c.ssid },
      { label: "Connected to", get: (c) => c.ap },
      { label: "Channel / port", get: (c) => c.channel },
      { label: "Signal", num: true, get: (c) => c.signal },
    ], clients.filter((c) => !q || JSON.stringify(c).toLowerCase().includes(q)), { empty: "No clients reported." }));
  };
  cf.addEventListener("input", renderClients);
  renderClients();
  body.replaceChildren(
    h("div", { class: "card" }, h("h2", {}, `Managed access points and switches (${managed.length})`), table([
      { label: "Status", get: (m) => status(m.online === true ? "up" : m.online === false ? "down" : "unknown", m.online === true ? "online" : m.online === false ? "offline" : "unknown") },
      { label: "Name", get: (m) => m.name },
      { label: "Type", get: (m) => m.kind },
      { label: "Model", get: (m) => m.model },
      { label: "IP", get: (m) => m.ip },
      { label: "MAC", get: (m) => m.mac ? h("span", { class: "mono" }, m.mac) : null },
      { label: "Firmware", get: (m) => m.firmware },
      { label: "Clients", num: true, get: (m) => m.clients },
      { label: "CPU", get: (m) => meter(m.cpu_pct) },
      { label: "Uplink", get: (m) => m.uplink },
      { label: "Site", get: (m) => m.site },
      { label: "", get: (m) => (m.mac || m.name) ? h("button", { class: "small danger", type: "button", onclick: () => doReboot(d, (m.mac && !m.mac.startsWith("serial")) ? m.mac : m.name) }, "Reboot…") : null },
    ], managed, { empty: "This device does not manage other devices." })),
    h("div", { class: "card" }, h("div", { class: "toolbar" }, h("h2", {}, `Clients (${clients.length})`), h("span", { class: "spacer" }), cf), clientBox));
}

async function tabFirewall(d, body) {
  const rules = d.firewall_rules || [];
  body.replaceChildren(h("div", { class: "card" }, h("h2", {}, `Firewall policies (${rules.length})`), table([
    { label: "Enabled", get: (r) => status(r.enabled ? "up" : "pending", r.enabled ? "on" : "off") },
    { label: "ID", get: (r) => h("span", { class: "mono" }, r.id) },
    { label: "Name", get: (r) => r.name },
    { label: "Interfaces", get: (r) => r.interfaces },
    { label: "Source", get: (r) => r.source },
    { label: "Destination", get: (r) => r.destination },
    { label: "Service", get: (r) => r.service },
    { label: "Action", get: (r) => r.action },
    { label: "Hits", num: true, get: (r) => r.hits },
    { label: "", get: (r) => h("button", { class: "small", type: "button", onclick: async () => {
      const en = !r.enabled;
      if (!(await confirmBox(`${en ? "Enable" : "Disable"} policy ${r.name || r.id}?`, "The change is applied to the firewall immediately.", en ? "Enable" : "Disable"))) return;
      if (await act(d.name, { type: "set_firewall_rule_enabled", id: r.id, enabled: en }, "Policy updated")) setTimeout(route, 3500);
    } }, r.enabled ? "Disable…" : "Enable…") },
  ], rules, { empty: "No firewall policies (FortiGate and OPNsense with API access show them here)." })));
}

function diffView(text) {
  const pre = h("pre", { class: "diff" });
  for (const line of text.split("\n")) {
    const cls = line.startsWith("+") && !line.startsWith("+++") ? "add" : line.startsWith("-") && !line.startsWith("---") ? "del" : line.startsWith("@@") ? "hunk" : "";
    pre.append(h("span", { class: cls }, line + "\n"));
  }
  return pre;
}

async function downloadBackup(b) {
  const t = localStorage.getItem(tokenKey);
  const r = await fetch(`/api/backups/${b.id}/download`, { headers: t ? { Authorization: "Bearer " + t } : {} });
  if (!r.ok) return toast("Download failed: HTTP " + r.status, true);
  const cd = r.headers.get("content-disposition") || "";
  const name = (cd.match(/filename="([^"]+)"/) || [])[1] || `backup-${b.id}.cfg`;
  const url = URL.createObjectURL(await r.blob());
  const a = h("a", { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 2000);
}

function backupsTable(list, { showDevice, reload }) {
  return table([
    ...(showDevice ? [{ label: "Device", get: (b) => h("a", { href: `#/device/${encodeURIComponent(b.device)}/Backups` }, b.device) }] : []),
    { label: "#", num: true, get: (b) => b.id },
    { label: "Taken", get: (b) => fmtTime(b.ts) },
    { label: "Trigger", get: (b) => b.trigger },
    { label: "Size", num: true, get: (b) => (b.size / 1024).toFixed(1) + " KB" },
    { label: "Changed", get: (b) => (b.changed ? "yes" : "no") },
    { label: "", get: (b) => h("span", {},
      h("button", { class: "small", type: "button", onclick: async () => { const r = await api(`/backups/${b.id}`); showOutput(`${b.device} backup #${b.id}`, r.content, { cli: true }); } }, "View"), " ",
      h("button", { class: "small", type: "button", onclick: async () => { const r = await api(`/backups/${b.id}/diff`); const dlg = $("#modal"), form = $("#modal-form"); dlg.style.width = "min(1000px, 95vw)"; form.replaceChildren(h("h2", {}, `Changes in #${b.id}` + (r.from ? ` since #${r.from}` : "")), r.diff ? diffView(r.diff) : h("p", { class: "muted" }, r.note || "No differences."), h("div", { class: "actions" }, h("button", { type: "submit", class: "primary" }, "Close"))); form.onsubmit = () => { dlg.style.width = ""; }; dlg.showModal(); } }, "Diff"), " ",
      h("button", { class: "small", type: "button", onclick: () => downloadBackup(b) }, "Download"), " ",
      h("button", { class: "small danger", type: "button", onclick: async () => {
        if (!(await confirmBox(`Delete backup #${b.id}?`, "This backup is removed from the server for good.", "Delete"))) return;
        try { await api(`/backups/${b.id}`, { method: "DELETE" }); toast("Deleted"); reload(); } catch (e) { toast(e.message, true); }
      } }, "Delete")) },
  ], list, { empty: "No backups yet." });
}

async function tabBackups(d, body) {
  const reload = () => tabBackups(d, body);
  const list = await api(`/devices/${encodeURIComponent(d.name)}/backups`);
  const p = d.backup_policy || {};
  const sched = !p.enabled ? "Scheduled backups are off for this device." :
    (p.at && p.at.length ? `Scheduled daily at ${p.at.join(", ")}` : `Scheduled every ${p.interval_hours} h`) +
    `. Keeping the newest ${p.keep_last || "unlimited"} backups` + (p.max_age_days ? ` and none older than ${p.max_age_days} days` : "") + ".";
  body.replaceChildren(h("div", { class: "card" },
    h("div", { class: "toolbar" }, h("h2", {}, "Configuration backups"), h("span", { class: "spacer" }),
      h("button", { class: "primary", type: "button", onclick: async (e) => {
        e.target.disabled = true;
        try { const r = await post(`/devices/${encodeURIComponent(d.name)}/backups`); toast(r.backup_id ? `Saved backup #${r.backup_id}` : "Configuration unchanged"); reload(); }
        catch (err) { toast(err.message, true); } finally { e.target.disabled = false; }
      } }, "Back up now")),
    h("p", { class: "muted" }, sched + " Change this under [server.backup] or [device.backup] in netctl.toml."),
    backupsTable(list, { showDevice: false, reload })));
}

async function tabConsole(d, body) {
  const out = h("div", {}, h("pre", { class: "output" }, "Output appears here."));
  const cmd = h("input", { type: "text", placeholder: "show interfaces status", style: null });
  cmd.style.width = "100%";
  const cfg = h("textarea", { placeholder: "interface GigabitEthernet1/0/5\n description printer\n switchport access vlan 30" });
  const save = h("input", { type: "checkbox", id: "save", checked: true });
  const apiM = h("select", {}, ...["GET", "POST", "PUT", "PATCH", "DELETE"].map((m) => h("option", {}, m)));
  const apiP = h("input", { type: "text", placeholder: "/api/v2/monitor/system/status" });
  apiP.style.width = "100%";
  const apiB = h("textarea", { placeholder: "{ \"json\": \"body\" }" });
  const run = async (action, label, mutating) => {
    if (mutating && !(await confirmBox(label + " on " + d.name + "?", "This changes the device configuration.", "Apply"))) return;
    out.replaceChildren(h("pre", { class: "output" }, "Running…"));
    try {
      const r = await post(`/devices/${encodeURIComponent(d.name)}/actions`, action);
      const failed = r.ok === false;
      const hint = failed && action.type === "run_command" && /invalid input|unrecognized command|bad command|unknown command|incomplete command/i.test(r.output || "") ? invalidHint(d.kind, action.command) : "";
      out.replaceChildren(
        h("div", { class: "muted small" }, action.type === "run_command" ? `${d.name}: ${action.command}` : label),
        ...(failed ? [h("p", { class: "sev critical" }, action.type === "run_command" ? "The device rejected the command." : "The device reported a failure.")] : []),
        ...(hint ? [h("p", { class: "sev info" }, hint)] : []),
        cliPre(r.output || "(no output)"));
    } catch (e) { out.replaceChildren(h("p", { class: "sev critical" }, e.message)); }
  };
  body.replaceChildren(h("div", { class: "grid two" },
    h("div", {},
      h("div", { class: "card" }, h("h2", {}, "Run a command"),
        h("p", { class: "muted" }, "Runs over SSH (or the vendor API for Aruba show commands) and shows the output."),
        h("form", { onsubmit: (e) => { e.preventDefault(); if (cmd.value.trim()) run({ type: "run_command", command: cmd.value.trim() }, "Run"); } }, cmd,
          h("div", { class: "quick" }, h("span", { class: "muted small" }, "Common:"), ...(QUICK_CMDS[d.kind] || []).map((c) =>
            h("button", { type: "button", class: "small", onclick: () => { cmd.value = c; run({ type: "run_command", command: c }, "Run"); } }, c))),
          h("div", { class: "actions" }, h("button", { class: "primary", type: "submit" }, "Run")))),
      h("div", { class: "card" }, h("h2", {}, "Push configuration"),
        h("p", { class: "muted" }, "Lines are sent in configuration mode (configure terminal … end) and saved when the box is ticked."),
        cfg, h("label", { for: "save" }, save, " Save to startup configuration"),
        h("div", { class: "actions" }, h("button", { class: "primary", type: "button", onclick: () => {
          const lines = cfg.value.split("\n").map((l) => l.replace(/\s+$/, "")).filter((l) => l.trim());
          if (lines.length) run({ type: "push_config", lines, save: save.checked }, `Push ${lines.length} line(s)`, true);
        } }, "Push"))),
      h("div", { class: "card" }, h("h2", {}, "Vendor API request"),
        h("p", { class: "muted" }, "Calls the device's REST API with the stored credentials (FortiGate, OPNsense, Omada, Aruba Instant, Cisco RESTCONF)."),
        h("div", { class: "toolbar" }, apiM), apiP, h("label", {}, "Body (JSON, optional)"), apiB,
        h("div", { class: "actions" }, h("button", { class: "primary", type: "button", onclick: () => {
          let b = null;
          if (apiB.value.trim()) { try { b = JSON.parse(apiB.value); } catch { return toast("Body is not valid JSON", true); } }
          if (apiP.value.trim()) run({ type: "api_request", method: apiM.value, path: apiP.value.trim(), body: b }, `${apiM.value} ${apiP.value}`, apiM.value !== "GET");
        } }, "Send")))),
    h("div", { class: "card" }, h("h2", {}, "Output"), out)));
}


// ---- add / edit device
const KIND_HELP = {
  cisco_ios: "SSH for control (and monitoring if SNMP is off). SNMP recommended for graphs.",
  fortigate: "REST API token for monitoring and control; SSH optional for commands; SNMP optional.",
  opnsense: "API key and secret (System › Access › Users › API keys); SNMP optional (os-net-snmp).",
  omada: "Omada Open API app (Global › Settings › Platform Integration › Open API).",
  tplink_switch: "SNMP for monitoring, SSH (JetStream CLI) for control. Many models need legacy SSH algorithms.",
  tplink_ap: "SNMP for monitoring, SSH for commands.",
  proxmox: "API token (Datacenter › Permissions › API Tokens) as user@realm!tokenid=secret, PVEAuditor role to monitor, plus VM.PowerMgmt to start and stop guests. SSH optional for commands; SNMP optional for interface graphs.",
  aruba_instant: "REST API on the virtual controller (allow-rest-api, port 4343); SSH for configuration changes.",
  snmp: "Monitoring over SNMP; port enable/disable needs a write community.",
};

async function viewDeviceForm(name) {
  setNav("overview");
  let cur = {}, editable = true;
  if (name) {
    const r = await api(`/devices/${encodeURIComponent(name)}/settings`);
    cur = r.settings; editable = r.editable;
  }
  const ssh = cur.ssh || {}, snmp = cur.snmp || {}, om = cur.omada || {}, bk = cur.backup || null;
  const el = {};
  const field = (key, label, input, help) => {
    el[key] = input;
    input.id = "fld-" + key;
    if (input.type === "checkbox") {
      return h("div", { class: "fld check", "data-key": key }, h("label", { for: input.id, class: "inline" }, input, " " + label), help ? h("div", { class: "muted small" }, help) : null);
    }
    return h("div", { class: "fld", "data-key": key }, h("label", { for: input.id }, label), input, help ? h("div", { class: "muted small" }, help) : null);
  };
  const text = (v, ph) => { const i = h("input", { type: "text", placeholder: ph || "" }); if (v != null) i.value = v; return i; };
  const num = (v, ph) => { const i = h("input", { type: "number", placeholder: ph || "" }); if (v != null) i.value = v; return i; };
  const check = (v) => { const i = h("input", { type: "checkbox" }); i.checked = !!v; return i; };
  const sel = (v, opts) => { const i = h("select", {}, ...opts.map(([val, l]) => h("option", { value: val }, l))); if (v != null) i.value = v; return i; };
  const secret = (stored) => {
    const i = h("input", { type: "password", autocomplete: "new-password" });
    i.placeholder = stored ? `Saved (${stored.stored}). Leave blank to keep.` : "";
    return i;
  };
  const kindSel = sel(cur.kind || "cisco_ios", Object.entries(KIND));
  const help = h("p", { class: "muted" });
  const nameIn = text(cur.name, "core-sw1");
  if (name) nameIn.disabled = true;

  const general = h("div", { class: "card" }, h("h2", {}, "Device"),
    h("div", { class: "form-grid" },
      field("name", "Name", nameIn, name ? "Names can't be changed." : "Unique; letters, numbers, dashes."),
      field("kind", "Type", kindSel),
      field("host", "Management address", text(cur.host, "10.0.0.2 or sw1.example.com")),
      field("site", "Site", text(cur.site, "HQ")),
      field("tags", "Tags", text((cur.tags || []).join(", "), "core, floor-2"), "Comma separated."),
      field("api_port", "HTTPS API port", num(cur.api_port, "default for the type")),
      field("verify_tls", "Verify TLS certificate", check(cur.verify_tls ?? false), "Most appliances use self-signed certificates; leave off unless yours has a trusted one.")),
    help);

  const sshCard = h("div", { class: "card", "data-sec": "ssh" }, h("h2", {}, "SSH"),
    h("p", { class: "muted" }, "Leave the username empty to not use SSH."),
    h("div", { class: "form-grid" },
      field("ssh_username", "Username", text(ssh.username)),
      field("ssh_password", "Password", secret(ssh.password)),
      field("ssh_enable", "Enable password", secret(ssh.enable_password), "Cisco / TP-Link, if the user doesn't land in privileged mode."),
      field("ssh_port", "Port", num(ssh.port ?? 22)),
      field("ssh_legacy", "Allow legacy algorithms", check(ssh.legacy_algorithms), "SHA-1 key exchange, ssh-rsa and CBC ciphers for older firmware.")));

  const snmpCard = h("div", { class: "card", "data-sec": "snmp" }, h("h2", {}, "SNMP"),
    h("div", { class: "form-grid" },
      field("snmp_version", "Version", sel(cur.snmp ? snmp.version || "2c" : "", [["", "Don't use SNMP"], ["1", "v1"], ["2c", "v2c"], ["3", "v3"]])),
      field("snmp_port", "Port", num(snmp.port ?? 161)),
      field("snmp_community", "Read community", secret(snmp.community)),
      field("snmp_write", "Write community (optional)", secret(snmp.write_community), "Lets netctl enable/disable ports over SNMP."),
      field("v3_user", "v3 user", text(snmp.v3_user)),
      field("v3_auth_protocol", "v3 auth protocol", sel(snmp.v3_auth_protocol || "sha256", [["md5", "MD5"], ["sha1", "SHA-1"], ["sha224", "SHA-224"], ["sha256", "SHA-256"], ["sha384", "SHA-384"], ["sha512", "SHA-512"]])),
      field("v3_auth_password", "v3 auth password", secret(snmp.v3_auth_password), "Leave empty for noAuthNoPriv."),
      field("v3_priv_protocol", "v3 privacy protocol", sel(snmp.v3_priv_protocol || "aes128", [["des", "DES"], ["aes128", "AES-128"], ["aes192", "AES-192"], ["aes256", "AES-256"]])),
      field("v3_priv_password", "v3 privacy password", secret(snmp.v3_priv_password), "Leave empty for authNoPriv.")));

  const apiCard = h("div", { class: "card", "data-sec": "api" }, h("h2", {}, "Vendor API"),
    h("div", { class: "form-grid" },
      field("api_token", "FortiGate REST API token", secret(cur.api_token)),
      field("api_key", "OPNsense API key", secret(cur.api_key)),
      field("api_secret", "OPNsense API secret", secret(cur.api_secret)),
      field("api_username", "Aruba Instant API username", text(cur.api_username, "admin")),
      field("api_password", "Aruba Instant API password", secret(cur.api_password)),
      field("restconf", "Use RESTCONF (IOS-XE)", check(cur.restconf), "Uses the SSH username and password.")));

  const omadaCard = h("div", { class: "card", "data-sec": "omada" }, h("h2", {}, "Omada Open API"),
    h("div", { class: "form-grid" },
      field("om_base", "Interface access address", text(om.base_url, "https://10.0.0.5:8043")),
      field("om_id", "Omada ID", text(om.omadac_id)),
      field("om_client", "Client ID", text(om.client_id)),
      field("om_secret", "Client secret", secret(om.client_secret)),
      field("om_sites", "Only these sites", text((om.sites || []).join(", ")), "Comma separated; empty for all sites.")));

  const bkCard = h("div", { class: "card" }, h("h2", {}, "Backups"),
    h("div", { class: "form-grid" },
      field("bk_custom", "Use a custom backup schedule for this device", check(!!bk)),
      field("bk_enabled", "Scheduled backups on", check(bk ? bk.enabled : true)),
      field("bk_interval", "Every N hours", num(bk ? bk.interval_hours : 24)),
      field("bk_at", "Or at these times (HH:MM)", text(bk ? (bk.at || []).join(", ") : "", "02:00, 14:00")),
      field("bk_keep", "Keep newest N backups (0 = all)", num(bk ? bk.keep_last : 30)),
      field("bk_age", "Delete after N days (0 = never)", num(bk ? bk.max_age_days : 90))));

  const show = (key, on) => { const f = el[key].closest(".fld"); f.hidden = !on; };
  const refresh = () => {
    const k = kindSel.value;
    help.textContent = KIND_HELP[k] || "";
    sshCard.hidden = k === "omada";
    omadaCard.hidden = k !== "omada";
    apiCard.hidden = !["fortigate", "opnsense", "aruba_instant", "cisco_ios", "proxmox"].includes(k);
    show("api_token", k === "fortigate" || k === "proxmox");
    el.api_token.closest(".fld").querySelector("label").textContent = k === "proxmox" ? "Proxmox API token (user@realm!tokenid=secret)" : "FortiGate REST API token";
    show("api_key", k === "opnsense"); show("api_secret", k === "opnsense");
    show("api_username", k === "aruba_instant"); show("api_password", k === "aruba_instant");
    show("restconf", k === "cisco_ios");
    show("ssh_enable", ["cisco_ios", "tplink_switch"].includes(k));
    show("api_port", ["fortigate", "opnsense", "aruba_instant", "cisco_ios", "proxmox"].includes(k));
    show("verify_tls", k !== "snmp" && k !== "tplink_ap" && k !== "tplink_switch");
    const v = el.snmp_version.value;
    for (const key of ["snmp_port", "snmp_community", "snmp_write"]) show(key, v === "1" || v === "2c" || (key === "snmp_port" && v === "3"));
    for (const key of ["v3_user", "v3_auth_protocol", "v3_auth_password", "v3_priv_protocol", "v3_priv_password"]) show(key, v === "3");
    for (const key of ["bk_enabled", "bk_interval", "bk_at", "bk_keep", "bk_age"]) show(key, el.bk_custom.checked);
  };
  kindSel.addEventListener("change", refresh);
  el.snmp_version.addEventListener("change", refresh);
  el.bk_custom.addEventListener("change", refresh);

  const list = (v) => v.split(",").map((x) => x.trim()).filter(Boolean);
  const intOr = (v, d) => (v === "" || v == null ? d : parseInt(v, 10));
  const sec = (input) => ({ value: input.value });
  const collect = () => {
    const k = kindSel.value;
    const d = {
      name: nameIn.value.trim(), kind: k, host: el.host.value.trim(),
      site: el.site.value.trim() || null, tags: list(el.tags.value),
      verify_tls: el.verify_tls.checked, restconf: k === "cisco_ios" && el.restconf.checked,
    };
    if (el.api_port.value) d.api_port = intOr(el.api_port.value);
    if (k !== "omada" && el.ssh_username.value.trim()) {
      d.ssh = { username: el.ssh_username.value.trim(), password: sec(el.ssh_password), enable_password: sec(el.ssh_enable),
        key_file: ssh.key_file, timeout_secs: ssh.timeout_secs, // not in the form; keep what is saved
        port: intOr(el.ssh_port.value, 22), legacy_algorithms: el.ssh_legacy.checked };
    }
    const v = el.snmp_version.value;
    if (v) {
      d.snmp = { version: v, port: intOr(el.snmp_port.value, 161), timeout_secs: snmp.timeout_secs };
      if (v === "3") Object.assign(d.snmp, { v3_user: el.v3_user.value.trim(), v3_auth_protocol: el.v3_auth_protocol.value, v3_auth_password: sec(el.v3_auth_password), v3_priv_protocol: el.v3_priv_protocol.value, v3_priv_password: sec(el.v3_priv_password) });
      else Object.assign(d.snmp, { community: sec(el.snmp_community), write_community: sec(el.snmp_write) });
    }
    if (k === "fortigate" || k === "proxmox") d.api_token = sec(el.api_token);
    if (k === "opnsense") { d.api_key = sec(el.api_key); d.api_secret = sec(el.api_secret); }
    if (k === "aruba_instant") { if (el.api_username.value.trim()) d.api_username = el.api_username.value.trim(); d.api_password = sec(el.api_password); }
    if (k === "omada") d.omada = { base_url: el.om_base.value.trim(), omadac_id: el.om_id.value.trim(), client_id: el.om_client.value.trim(), client_secret: sec(el.om_secret), sites: list(el.om_sites.value) };
    if (el.bk_custom.checked) d.backup = { enabled: el.bk_enabled.checked, interval_hours: intOr(el.bk_interval.value, 24), at: list(el.bk_at.value), keep_last: intOr(el.bk_keep.value, 30), max_age_days: intOr(el.bk_age.value, 90), skip_unchanged: bk ? bk.skip_unchanged : true };
    return d;
  };

  const result = h("div");
  const testBtn = h("button", { type: "button", onclick: async () => {
    testBtn.disabled = true; testBtn.textContent = "Testing…";
    result.replaceChildren(h("p", { class: "muted" }, "Contacting the device…"));
    try {
      const r = await post("/devices/test" + (name ? "?existing=" + encodeURIComponent(name) : ""), collect());
      const sshLine = r.ssh ? h("p", { class: "sev " + (r.ssh.ok ? "ok" : "critical") }, `SSH: ${r.ssh.ok ? "" : "failed: "}${r.ssh.detail}`)
        : h("p", { class: "muted" }, "SSH: not configured.");
      result.replaceChildren(r.ok
        ? h("div", {}, h("p", { class: "sev ok" }, `Polled via ${r.sources.join(" + ") || "?"}: ${r.hostname || "?"}${r.model ? " · " + r.model : ""}${r.version ? " · " + r.version : ""}`),
          sshLine,
          h("p", { class: "muted" }, `${r.interfaces} interfaces, ${r.neighbors} neighbours, ${r.managed} managed devices, ${r.clients} clients.`),
          ...r.warnings.map((w) => h("p", { class: "sev warning" }, w)))
        : h("div", {}, h("p", { class: "sev critical" }, r.error), r.ssh ? sshLine : null));
    } catch (e) { result.replaceChildren(h("p", { class: "sev critical" }, e.message)); }
    testBtn.disabled = false; testBtn.textContent = "Test connection";
  } }, "Test connection");
  const saveBtn = h("button", { type: "submit", class: "primary" }, name ? "Save changes" : "Add device");
  const form = h("form", { onsubmit: async (e) => {
    e.preventDefault();
    saveBtn.disabled = true;
    try {
      const d = collect();
      if (name) await api(`/devices/${encodeURIComponent(name)}`, { method: "PUT", body: JSON.stringify(d) });
      else await post("/devices", d);
      toast(name ? "Saved" : `Added ${d.name}; polling it now`);
      location.hash = "#/device/" + encodeURIComponent(d.name);
    } catch (err) { toast(err.message, true); saveBtn.disabled = false; }
  } },
    h("div", { class: "toolbar" }, h("h1", {}, name ? `Edit ${name}` : "Add a device"), h("span", { class: "spacer" })),
    !editable ? h("p", { class: "sev warning" }, "This device is defined in netctl.toml and can only be changed there.") : null,
    h("p", { class: "muted" }, "Passwords, communities and API keys are encrypted before they are saved."),
    general, sshCard, snmpCard, apiCard, omadaCard, bkCard,
    h("div", { class: "card" }, h("div", { class: "toolbar" }, testBtn, h("span", { class: "spacer" }),
      h("button", { type: "button", onclick: () => history.back() }, "Cancel"), editable ? saveBtn : null), result));
  main().replaceChildren(form);
  refresh();
  (name ? el.host : nameIn).focus();
}

async function deleteDevice(d) {
  if (!(await confirmBox(`Delete ${d.name}?`, "The device and its saved credentials are removed from netctl. Its history and backups stay in the database.", "Delete"))) return;
  try { await api(`/devices/${encodeURIComponent(d.name)}`, { method: "DELETE" }); toast("Deleted " + d.name); location.hash = "#/"; }
  catch (e) { toast(e.message, true); }
}

// ---- topology
async function viewTopology() {
  setNav("topology");
  const data = await api("/topology");
  const svg = s("svg", { id: "topo", role: "img", "aria-label": "Network topology" });
  const legend = h("p", { class: "muted" }, "Green: up · red: down · grey: unknown · hollow: seen as a neighbour but not in the inventory · dashed: managed by a controller. Drag to pan, scroll to zoom, drag a device to move it, double-click to open it.");
  main().replaceChildren(h("div", { class: "card" }, h("h2", {}, `Topology (${data.nodes.length} devices, ${data.edges.length} links)`), legend, svg));
  if (!data.nodes.length) return;
  const W = svg.clientWidth || 1000, H = svg.clientHeight || 600;
  const nodes = data.nodes.map((n, i) => ({ ...n, x: W / 2 + Math.cos(i * 2.4) * (120 + i * 6), y: H / 2 + Math.sin(i * 2.4) * (120 + i * 6), vx: 0, vy: 0 }));
  const byId = Object.fromEntries(nodes.map((n) => [n.id, n]));
  const edges = data.edges.filter((e) => byId[e.source] && byId[e.target]).map((e) => ({ ...e, a: byId[e.source], b: byId[e.target] }));
  // simple force layout
  for (let it = 0; it < 400; it++) {
    const k = 1 - it / 400;
    for (const a of nodes) for (const b of nodes) {
      if (a === b) continue;
      let dx = a.x - b.x, dy = a.y - b.y, d2 = dx * dx + dy * dy + 0.01;
      const f = 9000 / d2;
      a.vx += (dx / Math.sqrt(d2)) * f; a.vy += (dy / Math.sqrt(d2)) * f;
    }
    for (const e of edges) {
      const dx = e.b.x - e.a.x, dy = e.b.y - e.a.y, d = Math.sqrt(dx * dx + dy * dy) + 0.01;
      const f = (d - 110) * 0.04;
      e.a.vx += (dx / d) * f; e.a.vy += (dy / d) * f; e.b.vx -= (dx / d) * f; e.b.vy -= (dy / d) * f;
    }
    for (const n of nodes) {
      n.vx += (W / 2 - n.x) * 0.004; n.vy += (H / 2 - n.y) * 0.004;
      n.x += Math.max(-20, Math.min(20, n.vx)) * k; n.y += Math.max(-20, Math.min(20, n.vy)) * k;
      n.vx *= 0.5; n.vy *= 0.5;
    }
  }
  const g = s("g");
  svg.append(g);
  let view = { x: 0, y: 0, k: 1 };
  const apply = () => g.setAttribute("transform", `translate(${view.x},${view.y}) scale(${view.k})`);
  const edgeEls = edges.map((e) => {
    const line = s("line", { class: "edge " + (e.protocol || "") });
    line.append(s("title", {}, `${e.source} — ${e.target}: ${e.label || ""} (${e.protocol})`));
    return line;
  });
  const nodeEls = nodes.map((n) => {
    const el = s("g", { class: `node ${n.status} ${n.external ? "external" : ""}`, tabindex: 0 });
    el.append(s("circle", { r: n.managed ? 7 : n.external ? 8 : 11 }), s("text", { x: 14, y: 4 }, n.id), s("title", {}, `${n.id}\n${KIND[n.kind] || n.kind || "neighbour"}\nstatus: ${n.status}`));
    el.addEventListener("dblclick", () => { const target = n.managed ? n.parent : n.id; if (!n.external) location.hash = "#/device/" + encodeURIComponent(target); });
    let drag = null;
    el.addEventListener("pointerdown", (ev) => { ev.stopPropagation(); drag = { x: ev.clientX, y: ev.clientY, nx: n.x, ny: n.y }; el.setPointerCapture(ev.pointerId); });
    el.addEventListener("pointermove", (ev) => { if (!drag) return; n.x = drag.nx + (ev.clientX - drag.x) / view.k; n.y = drag.ny + (ev.clientY - drag.y) / view.k; place(); });
    el.addEventListener("pointerup", () => (drag = null));
    return el;
  });
  g.append(...edgeEls, ...nodeEls);
  const place = () => {
    edges.forEach((e, i) => { const l = edgeEls[i]; l.setAttribute("x1", e.a.x); l.setAttribute("y1", e.a.y); l.setAttribute("x2", e.b.x); l.setAttribute("y2", e.b.y); });
    nodes.forEach((n, i) => nodeEls[i].setAttribute("transform", `translate(${n.x},${n.y})`));
  };
  place();
  let pan = null;
  svg.addEventListener("pointerdown", (ev) => { pan = { x: ev.clientX - view.x, y: ev.clientY - view.y }; });
  svg.addEventListener("pointermove", (ev) => { if (pan) { view.x = ev.clientX - pan.x; view.y = ev.clientY - pan.y; apply(); } });
  svg.addEventListener("pointerup", () => (pan = null));
  svg.addEventListener("wheel", (ev) => {
    ev.preventDefault();
    const r = svg.getBoundingClientRect(), mx = ev.clientX - r.left, my = ev.clientY - r.top;
    const k2 = Math.max(0.2, Math.min(4, view.k * (ev.deltaY < 0 ? 1.1 : 0.9)));
    view.x = mx - ((mx - view.x) * k2) / view.k; view.y = my - ((my - view.y) * k2) / view.k; view.k = k2; apply();
  }, { passive: false });
}

async function viewBackups() {
  setNav("backups");
  const list = await api("/backups");
  const devices = [...new Set(list.map((b) => b.device))];
  main().replaceChildren(h("div", { class: "card" },
    h("div", { class: "toolbar" }, h("h2", {}, `All configuration backups (${list.length} across ${devices.length} devices)`), h("span", { class: "spacer" }),
      h("button", { class: "primary", type: "button", onclick: async (e) => {
        e.target.disabled = true; e.target.textContent = "Backing up…";
        try {
          const r = await post("/backups/run-all");
          const failed = Object.entries(r).filter(([, v]) => !v.ok);
          if (failed.length) showOutput("Some backups failed", failed.map(([k, v]) => `${k}: ${v.error}`).join("\n"));
          else toast("All devices backed up");
          viewBackups();
        } catch (err) { toast(err.message, true); e.target.disabled = false; e.target.textContent = "Back up all devices now"; }
      } }, "Back up all devices now")),
    backupsTable(list, { showDevice: true, reload: viewBackups })));
}

async function viewPorts() {
  setNav("ports");
  const all = await api("/ports");
  const list = h("div");
  const cc = columnChooser(portColumns(true), "netctl.ports.all.cols", () => f.apply(), PORT_HIDDEN);
  const f = portFilter(all, (rows) => list.replaceChildren(table(cc.visible(), rows, { sortBy: 0,
    onRow: (i) => (location.hash = `#/device/${encodeURIComponent(i.device)}/Ports/${encodeURIComponent(i.name)}`), empty: "No ports match." })));
  f.apply();
  main().replaceChildren(h("div", { class: "card" },
    h("div", { class: "toolbar" }, h("h2", {}, `All ports (${all.length})`), h("span", { class: "spacer" }), ...f.controls, cc.control), list));
}

async function viewAlerts() {
  setNav("alerts");
  const list = await api("/alerts");
  const acked = list.filter((a) => a.ack_ts);
  main().replaceChildren(card(`Active alerts (${unacked(list).length})`, alertsTable(unacked(list), true)),
    ...(acked.length ? [card(`Acknowledged (${acked.length})`, h("p", { class: "muted" }, "Hidden from active alerts and counts until they clear. If one comes back, or a warning turns critical, it is active again."), alertsTable(acked, true))] : []),
    h("p", { class: "muted" }, "Alerts are raised and cleared on each poll. Their history is in the event log."));
}

async function viewEvents() {
  setNav("events");
  const evs = await api("/events?limit=500");
  main().replaceChildren(h("div", { class: "card" }, h("h2", {}, "Events"), eventsTable(evs)));
}

async function viewAudit() {
  setNav("audit");
  const rows = await api("/audit?limit=500");
  main().replaceChildren(h("div", { class: "card" }, h("h2", {}, "Audit log (every change and command)"), table([
    { label: "Time", get: (a) => timeCell(a.ts) },
    { label: "Device", get: (a) => a.device },
    { label: "By", get: (a) => a.actor },
    { label: "Result", get: (a) => status(a.ok ? "up" : "down", a.ok ? "ok" : "failed") },
    { label: "Action", get: (a) => h("span", { class: "mono" }, a.action) },
    { label: "", get: (a) => h("button", { class: "small", type: "button", onclick: () => showOutput("Output", a.output) }, "Output") },
  ], rows, { empty: "No actions yet." })));
}

// ---------------------------------------------------------------- router
async function route() {
  clearInterval(refreshTimer);
  const page = ++pageNo;
  revealUntil = Date.now() + 1500;
  $("#tooltip").hidden = true;
  const parts = location.hash.replace(/^#\/?/, "").split("/").map(decodeURIComponent);
  try {
    if (parts[0] === "devices" && parts[1] === "new") await viewDeviceForm(null);
    else if (parts[0] === "device" && parts[1] && parts[2] === "edit") await viewDeviceForm(parts[1]);
    else if (parts[0] === "device" && parts[1]) await viewDevice(parts[1], parts[2], parts[3]);
    else if (parts[0] === "ports") await viewPorts();
    else if (parts[0] === "devices") await viewDevices(parts[1] === "type" ? parts[2] : null);
    else if (parts[0] === "syslog") await viewSyslog();
    else if (parts[0] === "alerts") await viewAlerts();
    else if (parts[0] === "topology") await viewTopology();
    else if (parts[0] === "backups") await viewBackups();
    else if (parts[0] === "events") await viewEvents();
    else if (parts[0] === "audit") await viewAudit();
    else {
      await viewOverview();
      if (page !== pageNo) return;
      refreshTimer = setInterval(() => { if (!$("#modal").open && !document.hidden) if (!document.querySelector(".dragging")) viewOverview().catch(() => {}); }, 30000);
    }
  } catch (e) {
    if (page === pageNo && e.message !== "Sign in required") main().replaceChildren(h("div", { class: "card" }, h("p", { class: "sev critical" }, e.message)));
  }
}

$("#logout").addEventListener("click", () => { localStorage.removeItem(tokenKey); showLogin(); });
$("#theme").addEventListener("click", () => {
  const dark = document.documentElement.dataset.theme
    ? document.documentElement.dataset.theme === "dark"
    : matchMedia("(prefers-color-scheme: dark)").matches;
  document.documentElement.dataset.theme = dark ? "light" : "dark";
  localStorage.setItem("netctl.theme", document.documentElement.dataset.theme);
  route();
});
if (localStorage.getItem("netctl.theme")) document.documentElement.dataset.theme = localStorage.getItem("netctl.theme");
window.addEventListener("hashchange", route);
route();
