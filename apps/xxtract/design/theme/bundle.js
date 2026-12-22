/* @ds-bundle: {"format":4,"namespace":"Blackbird","components":[{"name":"Button"},{"name":"IconButton"},{"name":"SegmentedControl"},{"name":"ProgressBar"},{"name":"StatusDot"},{"name":"Rate"},{"name":"LabelChip"},{"name":"SidebarItem"},{"name":"Checkbox"},{"name":"TextField"},{"name":"StatCard"},{"name":"Sparkline"},{"name":"ContextMenu"},{"name":"TorrentRow"}]} */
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
      h("span", { className: "bb-trow-cell", style: { width: 58, color: state === "error" ? "#e9907d" : undefined } }, state === "error" ? "error" : (t.eta || "—")),
      h("span", { className: "bb-trow-cell", style: { width: 44 } }, t.ratio),
      h("span", { style: { width: 60, flex: "none", paddingLeft: 6, display: "flex" } }, t.label ? h(LabelChip, { tone: LABEL_TONE[t.label] || "neutral", pill: true }, t.label) : null));
  }

  var api = { Button: Button, IconButton: IconButton, SegmentedControl: SegmentedControl, ProgressBar: ProgressBar, StatusDot: StatusDot, Rate: Rate,
    LabelChip: LabelChip, SidebarItem: SidebarItem, Checkbox: Checkbox, TextField: TextField, StatCard: StatCard, Sparkline: Sparkline,
    ContextMenu: ContextMenu, TorrentRow: TorrentRow };
  window.Blackbird = Object.assign(window.Blackbird || {}, api);
})();
