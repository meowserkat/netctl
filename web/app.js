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
async function api(path, opts = {}) {
  const headers = { "Content-Type": "application/json" };
  const t = localStorage.getItem(tokenKey);
  if (t) headers.Authorization = "Bearer " + t;
  const r = await fetch("/api" + path, { ...opts, headers: { ...headers, ...(opts.headers || {}) } });
  if (r.status === 401) { showLogin(); throw new Error("Sign in required"); }
  const ct = r.headers.get("content-type") || "";
  const body = ct.includes("json") ? await r.json() : await r.text();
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
const fmtSpeed = (m) => (m == null || m === 0 ? "–" : m >= 1000 ? m / 1000 + "G" : m + "M");
const KIND = {
  cisco_ios: "Cisco IOS", fortigate: "FortiGate", opnsense: "OPNsense", omada: "Omada controller",
  tplink_switch: "TP-Link switch", tplink_ap: "TP-Link AP", aruba_instant: "Aruba Instant", snmp: "SNMP device",
};

function status(st, label) {
  const icon = { up: "✓", down: "✕", warn: "!", pending: "…", unknown: "?" }[st] || "?";
  return h("span", { class: "status " + st }, h("span", { class: "dot" }), h("span", { class: "icon", "aria-hidden": "true" }, icon), label || st);
}
function meter(pct) {
  if (pct == null) return "–";
  const i = h("i");
  i.style.width = Math.max(0, Math.min(100, pct)) + "%";
  return h("span", {}, h("span", { class: "meter" }, i), fmtPct(pct));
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

function showOutput(title, text) {
  const dlg = $("#modal"), form = $("#modal-form");
  dlg.style.width = "min(1000px, 95vw)";
  form.replaceChildren(
    h("h2", {}, title),
    h("pre", { class: "output" }, text || "(no output)"),
    h("div", { class: "actions" }, h("button", { type: "submit", class: "primary" }, "Close"))
  );
  form.onsubmit = () => { dlg.style.width = ""; };
  dlg.showModal();
}

// ---------------------------------------------------------------- chart
// Line chart: one y axis, 2px lines, crosshair + tooltip, legend for >= 2 series.
function lineChart(series, { yFmt = (v) => v, height = 220, yMax = null } = {}) {
  const wrap = h("div", { class: "chart" });
  if (series.length > 1) {
    wrap.append(h("div", { class: "legend" }, ...series.map((sr) => {
      const sw = h("span", { class: "sw" });
      sw.style.background = `var(${sr.color})`;
      return h("span", {}, sw, sr.name);
    })));
  }
  const svg = s("svg", { height, role: "img", "aria-label": series.map((x) => x.name).join(", ") + " over time" });
  wrap.append(svg);
  const draw = () => {
    const W = Math.max(svg.clientWidth || wrap.clientWidth || 600, 200), H = height;
    const m = { l: 64, r: 12, t: 10, b: 24 };
    svg.replaceChildren();
    const pts = series.flatMap((x) => x.points);
    if (!pts.length) {
      svg.append(s("text", { x: W / 2, y: H / 2, "text-anchor": "middle", class: "empty" }, "No data yet: graphs fill in after two polls"));
      return;
    }
    const t0 = Math.min(...pts.map((p) => p.t)), t1 = Math.max(...pts.map((p) => p.t));
    let vmax = yMax ?? Math.max(...pts.map((p) => p.v), 0);
    if (vmax <= 0) vmax = 1;
    vmax = niceMax(vmax);
    const x = (t) => m.l + ((t - t0) / Math.max(t1 - t0, 1)) * (W - m.l - m.r);
    const y = (v) => H - m.b - (v / vmax) * (H - m.t - m.b);
    for (let i = 0; i <= 4; i++) {
      const v = (vmax * i) / 4, yy = y(v);
      svg.append(s("line", { x1: m.l, x2: W - m.r, y1: yy, y2: yy, class: i === 0 ? "baseline" : "gridline" }));
      svg.append(s("text", { x: m.l - 8, y: yy + 4, "text-anchor": "end", class: "tick" }, yFmt(v)));
    }
    const span = t1 - t0, nt = Math.min(6, Math.floor((W - m.l) / 110));
    for (let i = 0; i <= nt; i++) {
      const t = t0 + (span * i) / Math.max(nt, 1);
      const d = new Date(t * 1000);
      const lbl = span > 2 * 86400 ? d.toLocaleDateString([], { month: "short", day: "numeric" })
        : span < 900 ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })
        : d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
      svg.append(s("text", { x: x(t), y: H - 6, "text-anchor": i === 0 ? "start" : i === nt ? "end" : "middle", class: "tick" }, lbl));
    }
    for (const sr of series) {
      if (!sr.points.length) continue;
      const d = sr.points.map((p, i) => (i ? "L" : "M") + x(p.t).toFixed(1) + "," + y(p.v).toFixed(1)).join("");
      if (series.length === 1) {
        const area = d + `L${x(sr.points[sr.points.length - 1].t)},${y(0)}L${x(sr.points[0].t)},${y(0)}Z`;
        svg.append(s("path", { d: area, class: "area", fill: `var(${sr.color})` }));
      }
      svg.append(s("path", { d, class: "line", stroke: `var(${sr.color})` }));
    }
    // hover layer
    const cross = s("line", { y1: m.t, y2: H - m.b, class: "cross", visibility: "hidden" });
    const markers = series.map((sr) => s("circle", { r: 4, class: "marker", fill: `var(${sr.color})`, visibility: "hidden" }));
    svg.append(cross, ...markers);
    const hit = s("rect", { x: m.l, y: 0, width: W - m.l - m.r, height: H, fill: "transparent" });
    svg.append(hit);
    const tip = $("#tooltip");
    hit.addEventListener("mousemove", (ev) => {
      const rect = svg.getBoundingClientRect();
      const t = t0 + ((ev.clientX - rect.left - m.l) / (W - m.l - m.r)) * (t1 - t0);
      let best = null;
      for (const p of series[0].points.length ? series[0].points : pts) if (!best || Math.abs(p.t - t) < Math.abs(best.t - t)) best = p;
      if (!best) return;
      cross.setAttribute("x1", x(best.t)); cross.setAttribute("x2", x(best.t)); cross.setAttribute("visibility", "visible");
      tip.replaceChildren(h("div", { class: "muted" }, new Date(best.t * 1000).toLocaleString()));
      series.forEach((sr, i) => {
        const p = sr.points.find((q) => q.t === best.t);
        if (!p) { markers[i].setAttribute("visibility", "hidden"); return; }
        markers[i].setAttribute("cx", x(p.t)); markers[i].setAttribute("cy", y(p.v)); markers[i].setAttribute("visibility", "visible");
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
function niceMax(v) {
  const p = Math.pow(10, Math.floor(Math.log10(v)));
  for (const f of [1, 2, 2.5, 5, 10]) if (f * p >= v) return f * p;
  return 10 * p;
}
function rangePicker(current, onChange) {
  const opts = [[6, "6 h"], [24, "24 h"], [168, "7 d"], [720, "30 d"]];
  return h("span", { class: "range" }, ...opts.map(([hrs, l]) =>
    h("button", { class: "small" + (hrs === current ? " active" : ""), type: "button", onclick: () => onChange(hrs) }, l)));
}

// ---------------------------------------------------------------- table helper
function table(cols, rows, { onRow, empty = "Nothing to show." } = {}) {
  if (!rows.length) return h("div", { class: "empty-note" }, empty);
  const thead = h("thead", {}, h("tr", {}, ...cols.map((c) => h("th", { class: c.num ? "num" : "" }, c.label))));
  const tbody = h("tbody", {}, ...rows.map((r) => {
    const tr = h("tr", { class: onRow ? "click" : "" }, ...cols.map((c) => {
      const v = c.get(r);
      return h("td", { class: c.num ? "num" : "" }, v == null || v === "" ? "–" : v);
    }));
    if (onRow) tr.addEventListener("click", (e) => { if (!e.target.closest("button,a,input")) onRow(r); });
    return tr;
  }));
  return h("div", { class: "table-wrap" }, h("table", {}, thead, tbody));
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

async function viewOverview() {
  setNav("overview");
  const [sum, devs] = await Promise.all([api("/summary"), api("/devices")]);
  const tile = (label, value, sub) => h("div", { class: "tile" }, h("div", { class: "label" }, label), h("div", { class: "value" }, value), sub ? h("div", { class: "sub" }, sub) : null);
  const filter = h("input", { type: "search", placeholder: "Filter by name, kind, site, model…" });
  const listBox = h("div");
  const render = () => {
    const q = filter.value.toLowerCase();
    const rows = devs.filter((d) => !q || JSON.stringify([d.name, d.kind, d.site, d.host, d.facts?.model, d.tags]).toLowerCase().includes(q));
    listBox.replaceChildren(table([
      { label: "Status", get: (d) => status(d.status === "up" && d.warnings?.length ? "warn" : d.status, d.status === "up" && d.warnings?.length ? "partial" : d.status) },
      { label: "Device", get: (d) => h("a", { href: "#/device/" + encodeURIComponent(d.name) }, d.name) },
      { label: "Type", get: (d) => KIND[d.kind] || d.kind },
      { label: "Address", get: (d) => d.host },
      { label: "Site", get: (d) => d.site },
      { label: "Model", get: (d) => d.facts?.model },
      { label: "Version", get: (d) => d.facts?.os_version },
      { label: "Uptime", get: (d) => fmtUptime(d.facts?.uptime_secs) },
      { label: "CPU", get: (d) => meter(d.facts?.cpu_pct) },
      { label: "Memory", get: (d) => meter(d.facts?.mem_pct) },
      { label: "Ports up", num: true, get: (d) => (d.ports ? `${d.ports_up}/${d.ports}` : null) },
      { label: "APs/switches", num: true, get: (d) => (d.managed ? `${d.managed_online}/${d.managed}` : null) },
      { label: "Clients", num: true, get: (d) => d.clients || null },
      { label: "Last backup", get: (d) => fmtAgo(d.last_backup) },
    ], rows, { onRow: (d) => (location.hash = "#/device/" + encodeURIComponent(d.name)), empty: devs.length ? "No devices match." : "No devices yet. Use Add device to add your first one." }));
  };
  filter.addEventListener("input", render);
  render();
  main().replaceChildren(
    h("div", { class: "grid tiles" },
      tile("Devices up", `${sum.up} / ${sum.devices}`, sum.down ? `${sum.down} down` : sum.pending ? `${sum.pending} not polled yet` : "all reachable"),
      tile("Ports up", `${sum.ports_up} / ${sum.ports}`),
      tile("Managed APs & switches online", `${sum.managed_online} / ${sum.managed}`),
      tile("Clients", sum.clients),
    ),
    h("div", { class: "card" }, h("div", { class: "toolbar" }, h("h2", {}, "Devices"), h("span", { class: "spacer" }), filter,
      h("button", { class: "primary", type: "button", onclick: () => (location.hash = "#/devices/new") }, "Add device")), listBox),
    h("div", { class: "card" }, h("h2", {}, "Recent events"), eventsTable(sum.events)),
    h("p", { class: "muted" }, "netctl " + sum.version),
  );
}

function eventsTable(evs) {
  return table([
    { label: "Time", get: (e) => fmtTime(e.ts) },
    { label: "Severity", get: (e) => h("span", { class: "sev " + e.severity }, e.severity) },
    { label: "Device", get: (e) => h("a", { href: "#/device/" + encodeURIComponent(e.device) }, e.device) },
    { label: "Message", get: (e) => e.message },
  ], evs, { empty: "No events yet." });
}

// ---- device page
const deviceTabs = ["Overview", "Ports", "Neighbors", "Wireless", "Firewall", "Backups", "Console"];
async function viewDevice(name, tab) {
  setNav("");
  const d = await api("/devices/" + encodeURIComponent(name));
  tab = tab || "Overview";
  const f = d.facts || {};
  const head = h("div", { class: "card" },
    h("div", { class: "toolbar" },
      h("h1", {}, d.name), status(d.status),
      h("span", { class: "badge" }, KIND[d.kind] || d.kind),
      ...(d.capabilities || []).map((c) => h("span", { class: "badge" }, c)),
      h("span", { class: "spacer" }),
      h("button", { type: "button", onclick: async (e) => { e.target.disabled = true; try { await post(`/devices/${encodeURIComponent(name)}/poll`); toast("Polled " + name); route(); } catch (err) { toast(err.message, true); } finally { e.target.disabled = false; } } }, "Poll now"),
      h("button", { type: "button", onclick: () => (location.hash = `#/device/${encodeURIComponent(name)}/edit`) }, d.editable ? "Edit…" : "Settings"),
      d.editable ? h("button", { type: "button", class: "danger", onclick: () => deleteDevice(d) }, "Delete…") : null,
      h("button", { type: "button", class: "danger", onclick: () => doReboot(d) }, "Reboot…")),
    d.error ? h("p", { class: "sev critical" }, d.error) : null,
    ...(d.warnings || []).map((w) => h("p", { class: "sev warning" }, w)),
    h("div", { class: "facts" },
      ...[["Hostname", f.hostname], ["Address", d.host], ["Model", f.model], ["Version", f.os_version], ["Serial", f.serial],
        ["Uptime", fmtUptime(f.uptime_secs)], ["Site", d.site], ["Last poll", fmtAgo(d.last_poll)], ["Data from", (d.sources || []).join(", ")]]
        .map(([k, v]) => h("div", {}, h("span", {}, k), v || "–"))),
    f.description ? h("p", { class: "muted" }, f.description) : null,
  );
  const tabs = h("div", { class: "tabs" }, ...deviceTabs.map((t) =>
    h("button", { type: "button", class: t === tab ? "active" : "", onclick: () => (location.hash = `#/device/${encodeURIComponent(name)}/${t}`) }, t)));
  const body = h("div");
  main().replaceChildren(head, tabs, body);
  const fn = { Overview: tabOverview, Ports: tabPorts, Neighbors: tabNeighbors, Wireless: tabWireless, Firewall: tabFirewall, Backups: tabBackups, Console: tabConsole }[tab];
  await fn(d, body);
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

async function tabOverview(d, body) {
  let hours = 24;
  const box = h("div");
  const load = async () => {
    const pts = await api(`/devices/${encodeURIComponent(d.name)}/series?hours=${hours}`);
    const cpu = pts.filter((p) => p.cpu != null).map((p) => ({ t: p.ts, v: p.cpu }));
    const mem = pts.filter((p) => p.mem != null).map((p) => ({ t: p.ts, v: p.mem }));
    const cl = pts.filter((p) => p.clients != null).map((p) => ({ t: p.ts, v: p.clients }));
    const avail = pts.length ? Math.round((pts.filter((p) => p.up).length / pts.length) * 1000) / 10 : null;
    box.replaceChildren(
      h("div", { class: "grid two" },
        h("div", { class: "card" }, h("div", { class: "chart-head" }, h("h2", {}, "CPU and memory"), rangePicker(hours, (x) => { hours = x; load(); })),
          lineChart([{ name: "CPU", color: "--series-1", points: cpu }, { name: "Memory", color: "--series-2", points: mem }], { yFmt: fmtPct, yMax: 100 })),
        h("div", { class: "card" }, h("h2", {}, "Availability"),
          h("div", { class: "tile" }, h("div", { class: "label" }, `Polls answered, last ${hours} h`), h("div", { class: "value" }, avail == null ? "–" : avail + "%")),
          cl.length ? h("div", {}, h("h2", {}, "Clients"), lineChart([{ name: "Clients", color: "--series-1", points: cl }], { yFmt: (v) => Math.round(v) })) : null),
      ));
  };
  body.replaceChildren(box);
  await load();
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

async function tabPorts(d, body) {
  const ifs = d.interfaces || [];
  const graph = h("div");
  const filter = h("input", { type: "search", placeholder: "Filter ports…" });
  const onlyUp = h("input", { type: "checkbox", id: "onlyup" });
  const list = h("div");
  const showGraph = (i, hours = 24) => {
    const load = async () => {
      const pts = await api(`/devices/${encodeURIComponent(d.name)}/port?if=${encodeURIComponent(i.name)}&hours=${hours}`);
      graph.replaceChildren(h("div", { class: "card" },
        h("div", { class: "chart-head" }, h("h2", {}, `Traffic on ${i.name}` + (i.description ? ` (${i.description})` : "")), rangePicker(hours, (x) => { hours = x; load(); })),
        lineChart([
          { name: "In", color: "--series-1", points: pts.map((p) => ({ t: p.ts, v: p.in_bps })) },
          { name: "Out", color: "--series-2", points: pts.map((p) => ({ t: p.ts, v: p.out_bps })) },
        ], { yFmt: fmtBps, height: 260 }),
        pts.some((p) => p.in_err || p.out_err)
          ? h("div", {}, h("h2", {}, "Errors per second"), lineChart([
            { name: "In errors", color: "--series-1", points: pts.map((p) => ({ t: p.ts, v: p.in_err })) },
            { name: "Out errors", color: "--series-2", points: pts.map((p) => ({ t: p.ts, v: p.out_err })) }], { yFmt: (v) => v.toFixed(2), height: 140 }))
          : h("p", { class: "muted" }, "No errors in this period.")));
      graph.scrollIntoView({ behavior: "smooth", block: "nearest" });
    };
    load();
  };
  const render = () => {
    const q = filter.value.toLowerCase();
    const rows = ifs.filter((i) => (!q || (i.name + " " + (i.description || "")).toLowerCase().includes(q)) && (!onlyUp.checked || i.oper_up));
    list.replaceChildren(table([
      { label: "Status", get: (i) => i.admin_up === false ? status("pending", "disabled") : status(i.oper_up ? "up" : i.oper_up === false ? "down" : "unknown") },
      { label: "Port", get: (i) => i.name },
      { label: "Description", get: (i) => i.description },
      { label: "Speed", get: (i) => fmtSpeed(i.speed_mbps) },
      { label: "VLAN", num: true, get: (i) => i.vlan },
      { label: "IP", get: (i) => i.ip },
      { label: "In", num: true, get: (i) => fmtBps(i.in_bps) },
      { label: "Out", num: true, get: (i) => fmtBps(i.out_bps) },
      { label: "Errors in/out", num: true, get: (i) => (i.in_errors == null ? null : `${i.in_errors}/${i.out_errors ?? 0}`) },
      { label: "", get: (i) => h("button", { class: "small", type: "button", onclick: () => portActions(d, i) }, "Change…") },
    ], rows, { onRow: (i) => showGraph(i), empty: "No interfaces reported (add SNMP, or check the driver credentials)." }));
  };
  filter.addEventListener("input", render);
  onlyUp.addEventListener("change", render);
  render();
  body.replaceChildren(graph, h("div", { class: "card" },
    h("div", { class: "toolbar" }, h("h2", {}, `Ports (${ifs.length})`), h("span", { class: "spacer" }), h("label", { for: "onlyup" }, onlyUp, " Only ports that are up"), filter),
    h("p", { class: "muted" }, "Click a port to see its traffic graph."), list));
}

async function tabNeighbors(d, body) {
  body.replaceChildren(h("div", { class: "card" }, h("h2", {}, "LLDP / CDP neighbours and uplinks"), table([
    { label: "Local port", get: (n) => n.local_port },
    { label: "Neighbour", get: (n) => n.remote_name },
    { label: "Remote port", get: (n) => n.remote_port },
    { label: "Address", get: (n) => n.remote_ip },
    { label: "Learned via", get: (n) => n.protocol },
  ], d.neighbors || [], { empty: "No neighbours seen. Enable LLDP or CDP on the device." })));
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
      h("button", { class: "small", type: "button", onclick: async () => { const r = await api(`/backups/${b.id}`); showOutput(`${b.device} backup #${b.id}`, r.content); } }, "View"), " ",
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
  const out = h("pre", { class: "output" }, "Output appears here.");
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
    out.textContent = "Running…";
    try {
      const r = await post(`/devices/${encodeURIComponent(d.name)}/actions`, action);
      out.textContent = (r.ok === false ? "FAILED\n" : "") + (r.output || "(no output)");
    } catch (e) { out.textContent = "Error: " + e.message; }
  };
  body.replaceChildren(h("div", { class: "grid two" },
    h("div", {},
      h("div", { class: "card" }, h("h2", {}, "Run a command"),
        h("p", { class: "muted" }, "Runs over SSH (or the vendor API for Aruba show commands) and shows the output."),
        h("form", { onsubmit: (e) => { e.preventDefault(); if (cmd.value.trim()) run({ type: "run_command", command: cmd.value }, "Run"); } }, cmd,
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
    apiCard.hidden = !["fortigate", "opnsense", "aruba_instant", "cisco_ios"].includes(k);
    show("api_token", k === "fortigate");
    show("api_key", k === "opnsense"); show("api_secret", k === "opnsense");
    show("api_username", k === "aruba_instant"); show("api_password", k === "aruba_instant");
    show("restconf", k === "cisco_ios");
    show("ssh_enable", ["cisco_ios", "tplink_switch"].includes(k));
    show("api_port", ["fortigate", "opnsense", "aruba_instant", "cisco_ios"].includes(k));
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
        port: intOr(el.ssh_port.value, 22), legacy_algorithms: el.ssh_legacy.checked };
    }
    const v = el.snmp_version.value;
    if (v) {
      d.snmp = { version: v, port: intOr(el.snmp_port.value, 161) };
      if (v === "3") Object.assign(d.snmp, { v3_user: el.v3_user.value.trim(), v3_auth_protocol: el.v3_auth_protocol.value, v3_auth_password: sec(el.v3_auth_password), v3_priv_protocol: el.v3_priv_protocol.value, v3_priv_password: sec(el.v3_priv_password) });
      else Object.assign(d.snmp, { community: sec(el.snmp_community), write_community: sec(el.snmp_write) });
    }
    if (k === "fortigate") d.api_token = sec(el.api_token);
    if (k === "opnsense") { d.api_key = sec(el.api_key); d.api_secret = sec(el.api_secret); }
    if (k === "aruba_instant") { if (el.api_username.value.trim()) d.api_username = el.api_username.value.trim(); d.api_password = sec(el.api_password); }
    if (k === "omada") d.omada = { base_url: el.om_base.value.trim(), omadac_id: el.om_id.value.trim(), client_id: el.om_client.value.trim(), client_secret: sec(el.om_secret), sites: list(el.om_sites.value) };
    if (el.bk_custom.checked) d.backup = { enabled: el.bk_enabled.checked, interval_hours: intOr(el.bk_interval.value, 24), at: list(el.bk_at.value), keep_last: intOr(el.bk_keep.value, 30), max_age_days: intOr(el.bk_age.value, 90), skip_unchanged: true };
    return d;
  };

  const result = h("div");
  const testBtn = h("button", { type: "button", onclick: async () => {
    testBtn.disabled = true; testBtn.textContent = "Testing…";
    result.replaceChildren(h("p", { class: "muted" }, "Contacting the device…"));
    try {
      const r = await post("/devices/test" + (name ? "?existing=" + encodeURIComponent(name) : ""), collect());
      result.replaceChildren(r.ok
        ? h("div", {}, h("p", { class: "sev ok" }, `Connected via ${r.sources.join(" + ") || "?"}: ${r.hostname || "?"}${r.model ? " · " + r.model : ""}${r.version ? " · " + r.version : ""}`),
          h("p", { class: "muted" }, `${r.interfaces} interfaces, ${r.neighbors} neighbours, ${r.managed} managed devices, ${r.clients} clients.`),
          ...r.warnings.map((w) => h("p", { class: "sev warning" }, w)))
        : h("p", { class: "sev critical" }, r.error));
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

async function viewEvents() {
  setNav("events");
  const evs = await api("/events?limit=500");
  main().replaceChildren(h("div", { class: "card" }, h("h2", {}, "Events"), eventsTable(evs)));
}

async function viewAudit() {
  setNav("audit");
  const rows = await api("/audit?limit=500");
  main().replaceChildren(h("div", { class: "card" }, h("h2", {}, "Audit log (every change and command)"), table([
    { label: "Time", get: (a) => fmtTime(a.ts) },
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
  $("#tooltip").hidden = true;
  const parts = location.hash.replace(/^#\/?/, "").split("/").map(decodeURIComponent);
  try {
    if (parts[0] === "devices" && parts[1] === "new") await viewDeviceForm(null);
    else if (parts[0] === "device" && parts[1] && parts[2] === "edit") await viewDeviceForm(parts[1]);
    else if (parts[0] === "device" && parts[1]) await viewDevice(parts[1], parts[2]);
    else if (parts[0] === "topology") await viewTopology();
    else if (parts[0] === "backups") await viewBackups();
    else if (parts[0] === "events") await viewEvents();
    else if (parts[0] === "audit") await viewAudit();
    else {
      await viewOverview();
      refreshTimer = setInterval(() => { if (!$("#modal").open && !document.hidden) viewOverview().catch(() => {}); }, 30000);
    }
  } catch (e) {
    if (e.message !== "Sign in required") main().replaceChildren(h("div", { class: "card" }, h("p", { class: "sev critical" }, e.message)));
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
