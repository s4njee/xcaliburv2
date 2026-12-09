/* @ds-bundle: {"format":4,"namespace":"Blackbird","components":[{"name":"Button"},{"name":"IconButton"},{"name":"SegmentedControl"},{"name":"ProgressBar"},{"name":"StatusDot"},{"name":"Rate"},{"name":"LabelChip"},{"name":"SidebarItem"},{"name":"Checkbox"},{"name":"TextField"},{"name":"StatCard"},{"name":"Sparkline"},{"name":"ContextMenu"},{"name":"TorrentRow"},{"name":"PieceMap"},{"name":"ThroughputChart"},{"name":"Panel"},{"name":"VolumeMeter"},{"name":"LabelUsage"},{"name":"Dialog"},{"name":"Dropzone"},{"name":"SettingsRow"},{"name":"Toggle"},{"name":"Banner"},{"name":"TrayPopover"},{"name":"Notification"}]} */
(function () {
  var React = window.React;
  var h = React.createElement;
  function cx() { return Array.prototype.filter.call(arguments, Boolean).join(" "); }
  function omit(o, keys) { var r = {}; for (var k in o) if (keys.indexOf(k) < 0) r[k] = o[k]; return r; }

  function Button(p) {
    var variant = p.variant || "default", size = p.size || "sm";
    var rest = omit(p, ["variant", "size", "glyph", "className", "children"]);
    return h("button", Object.assign({ type: "button" }, rest, {
      className: cx("bb-btn", variant !== "default" && "bb-btn-" + variant, size === "lg" && "bb-btn-lg", p.className)
    }), p.glyph ? h("span", { className: "bb-glyph", "aria-hidden": "true" }, p.glyph) : null, p.children);
  }

  function IconButton(p) {
    var rest = omit(p, ["label", "native", "pressed", "className", "children"]);
    return h("button", Object.assign({ type: "button" }, rest, {
      "aria-label": p.label, "aria-pressed": p.pressed == null ? undefined : String(!!p.pressed),
      className: cx("bb-iconbtn", p.native && "bb-native", p.className)
    }), h("span", { "aria-hidden": "true" }, p.children));
  }

  function SegmentedControl(p) {
    var opts = p.options || [];
    var st = React.useState(p.value != null ? p.value : (opts[0] && (opts[0].value != null ? opts[0].value : opts[0])));
    var cur = p.value != null ? p.value : st[0];
    return h("div", { role: "group", "aria-label": p.label, className: cx("bb-seg", p.native && "bb-native", p.className) },
      opts.map(function (o) {
        var v = o.value != null ? o.value : o, l = o.label != null ? o.label : o;
        return h("button", { key: v, type: "button", "aria-pressed": String(v === cur),
          onClick: function () { st[1](v); if (p.onChange) p.onChange(v); } }, l);
      }));
  }

  function progressState(p) {
    if (p.state) return p.state;
    return p.value >= 100 ? "complete" : "active";
  }
  function ProgressBar(p) {
    var v = Math.max(0, Math.min(100, p.value || 0));
    var label = v >= 100 ? "100%" : v.toFixed(1) + "%";
    return h("div", { className: cx("bb-progress", p.thin && "bb-progress-thin", p.className), "data-state": progressState(p),
      role: "progressbar", "aria-valuenow": v, "aria-valuemin": 0, "aria-valuemax": 100, "aria-label": p.label || label, style: p.style },
      h("div", { className: "bb-progress-fill", style: { width: v + "%" } }),
      p.showLabel && !p.thin ? h("span", { className: "bb-progress-label", "aria-hidden": "true" }, label) : null);
  }

  function StatusDot(p) {
    return h("span", { className: cx("bb-dot", p.className), "data-state": p.state || "active",
      role: p.label ? "img" : undefined, "aria-label": p.label, "aria-hidden": p.label ? undefined : "true" });
  }

  function Rate(p) {
    var dir = p.direction || "down", idle = !p.value || p.value === "—";
    return h("span", { className: "bb-rate", "data-dir": dir, "data-idle": String(idle) },
      p.arrow === false ? null : h("span", { className: "bb-rate-arrow", "aria-hidden": "true" }, dir === "down" ? "▼" : "▲"),
      h("span", { className: "bb-rate-v" }, idle ? "—" : p.value),
      !idle && p.unit ? h("span", { className: "bb-rate-unit" }, p.unit) : null);
  }

  function LabelChip(p) {
    return h("span", { className: cx("bb-chip", p.pill && "bb-chip-pill", p.className), "data-tone": p.tone || "neutral" }, p.children);
  }

  function SidebarItem(p) {
    var rest = omit(p, ["label", "count", "active", "swatch", "dot", "native", "className"]);
    return h("button", Object.assign({ type: "button" }, rest, {
      "aria-current": p.active ? "true" : undefined, className: cx("bb-side", p.native && "bb-native", p.className)
    }),
      p.swatch ? h("span", { className: "bb-swatch", style: { background: p.swatch }, "aria-hidden": "true" }) : null,
      p.dot ? h(StatusDot, { state: p.dot }) : null,
      h("span", { className: "bb-side-label" }, p.label),
      p.count != null ? h("span", { className: "bb-side-count" }, p.count) : null);
  }

  function Checkbox(p) {
    var st = React.useState(!!p.defaultChecked);
    var checked = p.checked != null ? p.checked : st[0];
    return h("label", { className: "bb-check" },
      h("input", { type: "checkbox", checked: checked, onChange: function (e) { st[1](e.target.checked); if (p.onChange) p.onChange(e.target.checked); } }),
      h("span", { className: "bb-check-box", "aria-hidden": "true" }, checked ? "✓" : ""),
      p.label);
  }

  function TextField(p) {
    var rest = omit(p, ["label", "glyph", "mono", "className"]);
    var field = h("span", { className: cx("bb-field", p.mono && "bb-mono", p.className) },
      p.glyph ? h("span", { className: "bb-field-glyph", "aria-hidden": "true" }, p.glyph) : null,
      h("input", Object.assign({ "aria-label": p.label ? undefined : p.placeholder }, rest)));
    return p.label ? h("label", { className: "bb-fieldlabel" }, p.label, field) : field;
  }

  function StatCard(p) {
    return h("div", { className: "bb-stat", "data-tone": p.tone || "neutral" },
      h("div", { className: "bb-stat-label" }, p.label),
      h("div", { className: "bb-stat-value" }, p.value),
      p.sub ? h("div", { className: "bb-stat-sub" }, p.sub) : null);
  }

  function pts(arr, w, hh) {
    if (!arr || !arr.length) return "";
    return arr.map(function (v, i) { return ((i / Math.max(1, arr.length - 1)) * w).toFixed(1) + "," + ((1 - v / 100 * 0.9) * hh).toFixed(1); }).join(" ");
  }
  function Sparkline(p) {
    var w = p.width || 170, hh = p.height || 26;
    var all = (p.down || []).concat(p.up || []);
    var max = Math.max.apply(null, all.length ? all : [1]);
    var norm = function (a) { return (a || []).map(function (v) { return v / max * 100; }); };
    var vw = 340, vh = 44;
    return h("svg", { className: "bb-spark", width: w, height: hh, viewBox: "0 0 " + vw + " " + vh, preserveAspectRatio: "none",
      role: "img", "aria-label": p.label || "Throughput" },
      p.down ? h("polyline", { className: "bb-spark-down", points: pts(norm(p.down), vw, vh), fill: "none", strokeWidth: 2 }) : null,
      p.up ? h("polyline", { className: "bb-spark-up", points: pts(norm(p.up), vw, vh), fill: "none", strokeWidth: 2 }) : null);
  }

  function ContextMenu(p) {
    return h("div", { role: "menu", "aria-label": p.label || "Torrent actions", className: "bb-menu", style: p.style },
      (p.items || []).map(function (it, i) {
        if (it === "-" || it.separator) return h("hr", { key: "s" + i });
        return h("button", { key: it.label, type: "button", role: "menuitem", "data-danger": String(!!it.danger), "data-active": String(!!it.active), onClick: it.onSelect },
          h("span", { className: "bb-menu-label" }, it.label),
          it.hint ? h("span", { className: "bb-menu-hint" }, it.hint) : null);
      }));
  }

  var LABEL_TONE = { iso: "accent", kernel: "cyan", archive: "warn", apps: "apps", media: "error" };
  function TorrentRow(p) {
    var t = p.torrent || {};
    var state = t.state || (t.pct >= 100 ? "seeding" : "downloading");
    var bar = state === "error" ? "error" : (state === "stopped" || state === "queued") ? "stopped" : (t.pct >= 100 ? "complete" : "active");
    var pct = t.pct >= 100 ? "100%" : (t.pct || 0).toFixed(1) + "%";
    return h("button", { type: "button", className: "bb-trow", "data-state": state, "aria-selected": String(!!p.selected), title: t.status || state, onClick: p.onClick },
      h("span", { style: { width: 10, flex: "none", display: "flex", justifyContent: "center" } }, h(StatusDot, { state: state })),
      h("span", { className: "bb-trow-name" }, t.name),
      h("span", { className: "bb-trow-cell", style: { width: 58 } }, t.size),
      h("span", { className: "bb-trow-done" }, h(ProgressBar, { value: t.pct, state: bar, thin: true, label: pct }), h("span", { className: "bb-trow-pct" }, pct)),
      h("span", { className: "bb-trow-cell", style: { width: 70 } }, h(Rate, { direction: "down", value: t.down, arrow: false })),
      h("span", { className: "bb-trow-cell", style: { width: 70 } }, h(Rate, { direction: "up", value: t.up, arrow: false })),
      h("span", { className: cx("bb-trow-cell", state === "error" && "bb-trow-err"), style: { width: 58 } }, state === "error" ? "error" : (t.eta || "—")),
      h("span", { className: "bb-trow-cell", style: { width: 44 } }, t.ratio),
      h("span", { style: { width: 60, flex: "none", paddingLeft: 6, display: "flex" } }, t.label ? h(LabelChip, { tone: LABEL_TONE[t.label] || "neutral", pill: true }, t.label) : null));
  }

  function linePts(arr, w, hh, max) {
    return (arr || []).map(function (v, i) { return ((i / Math.max(1, arr.length - 1)) * w).toFixed(1) + "," + (hh - (v / max) * hh * 0.92).toFixed(1); }).join(" ");
  }
  function ThroughputChart(p) {
    var W = 1180, H = 220, down = p.down || [], up = p.up || [];
    var max = Math.max.apply(null, down.concat(up).concat([1]));
    var dl = linePts(down, W, H, max), ul = linePts(up, W, H, max);
    return h("div", { className: "bb-chart" },
      h("div", { className: "bb-chart-head" },
        h("span", { className: "bb-chart-title" }, p.title || "Throughput — last 60 min"),
        h("span", { className: "bb-chart-key-down" }, "▼ download"),
        h("span", { className: "bb-chart-key-up" }, "▲ upload"),
        p.peak ? h("span", { className: "bb-chart-peak" }, "peak " + p.peak) : null),
      h("svg", { viewBox: "0 0 " + W + " " + H, preserveAspectRatio: "none", style: { height: p.height || 200 }, role: "img", "aria-label": (p.title || "Throughput") + (p.peak ? ", peak " + p.peak : "") },
        [55, 110, 165].map(function (y) { return h("line", { key: y, className: "bb-chart-grid", x1: 0, y1: y, x2: W, y2: y }); }),
        dl ? h("polygon", { className: "bb-chart-area", points: "0," + H + " " + dl + " " + W + "," + H }) : null,
        dl ? h("polyline", { className: "bb-chart-down", points: dl }) : null,
        ul ? h("polyline", { className: "bb-chart-up", points: ul }) : null));
  }

  function Panel(p) {
    return h("section", { className: cx("bb-panel", p.className), style: p.style },
      p.title ? h("h3", { className: "bb-panel-title", style: { margin: 0, fontWeight: 400 } }, p.title) : null, p.children);
  }

  function VolumeMeter(p) {
    var pct = Math.max(0, Math.min(100, p.pct || 0));
    var tone = pct >= 90 ? "full" : (p.tone || "accent");
    return h("div", { className: "bb-volume", "data-tone": tone },
      h("div", { className: "bb-volume-head" }, h("span", { className: "bb-volume-path" }, p.path), h("span", { className: "bb-volume-detail" }, p.detail)),
      h("div", { className: "bb-volume-track", role: "meter", "aria-valuenow": pct, "aria-valuemin": 0, "aria-valuemax": 100, "aria-label": p.path + " " + pct + "% used" },
        h("div", { className: "bb-volume-fill", style: { width: pct + "%" } })));
  }

  function LabelUsage(p) {
    var rows = p.rows || [];
    var max = Math.max.apply(null, rows.map(function (r) { return r.bytes || r.pct || 0; }).concat([1]));
    return h("div", { className: "bb-usage" }, rows.map(function (r) {
      var pct = r.pct != null ? r.pct : (r.bytes / max * 100);
      return h("div", { key: r.label, className: "bb-usage-row" },
        h("span", { className: "bb-swatch", style: { background: r.color }, "aria-hidden": "true" }),
        h("span", { className: "bb-usage-name" }, r.label),
        h("span", { className: "bb-usage-track", "aria-hidden": "true" }, h("span", { className: "bb-usage-fill", style: { display: "block", width: pct + "%", background: r.color } })),
        h("span", { className: "bb-usage-size" }, r.size));
    }));
  }

  function PieceMap(p) {
    var n = p.count || 192, cols = p.columns || 48, v = (p.value || 0) / 100, cells = [];
    for (var i = 0; i < n; i++) {
      var noise = Math.abs(Math.sin(i * 12.9898) * 43758.5453) % 1;
      var have = v >= 1 || i / n < v * 0.8 || noise < v * 0.45;
      var active = !have && p.downloading && noise > 0.93;
      cells.push(h("span", { key: i, className: "bb-piece", "data-s": have ? (v >= 1 ? "done" : "have") : (active ? "active" : "miss") }));
    }
    return h("div", { className: "bb-pieces", style: { gridTemplateColumns: "repeat(" + cols + ", minmax(0, 1fr))" }, role: "img", "aria-label": "Pieces: " + Math.round(v * 100) + "% present" }, cells);
  }

  function Dialog(p) {
    var sheet = p.variant === "sheet";
    return h("div", { role: "dialog", "aria-modal": "true", "aria-label": p.title, className: cx("bb-dialog", sheet && "bb-sheet"), style: p.style },
      sheet
        ? h("div", { className: "bb-dialog-head" }, h("h2", { className: "bb-dialog-title" }, p.title), p.description ? h("p", { className: "bb-dialog-desc" }, p.description) : null)
        : h("div", { className: "bb-dialog-bar" }, h("h2", { className: "bb-dialog-title" }, p.title),
            h("button", { type: "button", className: "bb-dialog-close", "aria-label": "Close", onClick: p.onClose }, "✕")),
      h("div", { className: "bb-dialog-body" }, p.children),
      p.footer || p.footerStart ? h("div", { className: "bb-dialog-foot" },
        p.footerStart ? h("div", { className: "bb-dialog-foot-start" }, p.footerStart) : null, p.footer) : null);
  }

  function Dropzone(p) {
    var over = React.useState(false), files = React.useState([]);
    function take(list) { var names = Array.prototype.map.call(list || [], function (f) { return f.name; }); files[1](names); if (p.onFiles) p.onFiles(list); }
    return h("label", { className: "bb-drop", "data-over": String(over[0] || !!p.over),
        onDragOver: function (e) { e.preventDefault(); over[1](true); }, onDragLeave: function () { over[1](false); },
        onDrop: function (e) { e.preventDefault(); over[1](false); take(e.dataTransfer.files); } },
      h("input", { type: "file", multiple: true, accept: p.accept || ".torrent", onChange: function (e) { take(e.target.files); } }),
      h("span", { className: "bb-drop-title" }, p.title || "Drop .torrent files here"),
      h("span", { className: "bb-drop-hint" }, p.hint || "or click to browse"),
      files[0].length ? h("span", { className: "bb-drop-files" }, files[0].join(" · ")) : null);
  }

  function SettingsRow(p) {
    return h("div", { className: "bb-setting" },
      h("div", { className: "bb-setting-label" }, h("span", { className: "bb-setting-name", id: p.id }, p.label), p.hint ? h("span", { className: "bb-setting-key" }, p.hint) : null),
      h("div", { className: "bb-setting-control" }, p.children, p.unit ? h("span", { className: "bb-setting-unit" }, p.unit) : null));
  }

  function Toggle(p) {
    var st = React.useState(!!p.defaultChecked);
    var on = p.checked != null ? p.checked : st[0];
    return h("span", { className: "bb-toggle" },
      p.label && !p.labelAfter ? h("span", null, p.label) : null,
      h("button", { type: "button", role: "switch", "aria-checked": String(on), "aria-label": typeof p.label === "string" ? p.label : undefined,
        onClick: function () { st[1](!on); if (p.onChange) p.onChange(!on); } }, h("span", { className: "bb-toggle-knob" })),
      p.label && p.labelAfter ? h("span", null, p.label) : null);
  }

  function TrayPopover(p) {
    var active = p.active || [];
    return h("div", { className: "bb-tray", role: "dialog", "aria-label": (p.server || "Server") + " status" },
      h("div", { className: "bb-tray-top" },
        h("div", { className: "bb-tray-server" }, h("span", { className: "bb-tray-name" }, p.server),
          h("span", { className: "bb-tray-conn" }, h(StatusDot, { state: p.connected === false ? "disconnected" : "connected" }), p.connected === false ? "Disconnected" : "Connected")),
        h("div", { className: "bb-tray-rates" },
          h("div", { className: "bb-tray-rate", "data-dir": "down" }, h("span", { className: "bb-tray-rate-k" }, "Download"), h("span", { className: "bb-tray-rate-v" }, p.down, " ", h("small", null, p.unit || "MB/s"))),
          h("div", { className: "bb-tray-rate", "data-dir": "up" }, h("span", { className: "bb-tray-rate-k" }, "Upload"), h("span", { className: "bb-tray-rate-v" }, p.up, " ", h("small", null, p.unit || "MB/s")))),
        p.downSamples ? h(Sparkline, { down: p.downSamples, up: p.upSamples, width: 330, height: 46, label: "Throughput, last 10 minutes" }) : null),
      h("div", { className: "bb-tray-section" }, "Active · " + active.length),
      h("div", { className: "bb-tray-list" }, active.map(function (a) {
        return h("div", { key: a.name, className: "bb-tray-item" },
          h("div", { className: "bb-tray-item-head" }, h("span", { className: "bb-tray-item-name" }, a.name), h("span", { className: "bb-tray-item-eta" }, a.eta)),
          h(ProgressBar, { value: a.pct, thin: true, label: a.name }));
      })),
      h("div", { className: "bb-tray-row" }, h(Toggle, { label: "Alternative speed limits", checked: p.altLimits, onChange: p.onAltLimits })),
      h("div", { className: "bb-tray-actions" }, h(Button, { onClick: p.onPauseAll }, "Pause all"), h(Button, { variant: "primary", onClick: p.onOpen }, "Open rTorrent")));
  }

  function Notification(p) {
    return h("div", { className: "bb-toast", role: "status" },
      h("div", { className: "bb-toast-icon", "aria-hidden": "true" }, h("span", { className: "bb-toast-mark" })),
      h("div", { className: "bb-toast-main" },
        h("div", { className: "bb-toast-head" }, h("span", { className: "bb-toast-title" }, p.title), p.time ? h("span", { className: "bb-toast-time" }, p.time) : null),
        p.body ? h("span", { className: "bb-toast-body" }, p.body) : null,
        p.meta ? h("span", { className: "bb-toast-meta" }, p.meta) : null,
        p.actions ? h("div", { className: "bb-toast-actions" }, p.actions.map(function (a) { return h(Button, { key: a.label, onClick: a.onSelect }, a.label); })) : null));
  }

  function Banner(p) {
    return h("div", { className: "bb-banner", "data-tone": p.tone || "ok", role: p.tone === "error" ? "alert" : "status" },
      h("span", { "aria-hidden": "true" }, p.tone === "error" ? "!" : "✓"), p.children);
  }

  var api = { Button: Button, IconButton: IconButton, SegmentedControl: SegmentedControl, ProgressBar: ProgressBar, StatusDot: StatusDot, Rate: Rate,
    LabelChip: LabelChip, SidebarItem: SidebarItem, Checkbox: Checkbox, TextField: TextField, StatCard: StatCard, Sparkline: Sparkline,
    ContextMenu: ContextMenu, TorrentRow: TorrentRow,
    ThroughputChart: ThroughputChart, Panel: Panel, VolumeMeter: VolumeMeter, LabelUsage: LabelUsage, PieceMap: PieceMap, Dialog: Dialog, Dropzone: Dropzone,
    SettingsRow: SettingsRow, Toggle: Toggle, Banner: Banner, TrayPopover: TrayPopover, Notification: Notification };
  window.Blackbird = Object.assign(window.Blackbird || {}, api);
})();
