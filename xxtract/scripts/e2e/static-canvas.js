// Minimal renderer for the checked-in design DSL and static Blackbird components.
// Load only the repo's artboards. Their renderVals() supplies the sample data.
window.React = {
  useState: (value) => [value, () => {}],
  createElement(tag, props, ...children) {
    props ??= {};
    if (typeof tag === "function") return tag({ ...props, children });
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(props)) {
      if (value == null || value === false || key === "key" || /^on/i.test(key)) continue;
      if (key === "style" && typeof value === "object") Object.assign(node.style, value);
      else node.setAttribute(key === "className" ? "class" : key, value === true ? "" : String(value));
    }
    for (const child of children.flat(Infinity)) {
      if (child != null && child !== false) node.append(child instanceof Node ? child : String(child));
    }
    return node;
  },
};

function mountStaticCanvas() {
  const script = document.querySelector("[data-dc-script]");
  const vals = script ? new Function("DCLogic", script.textContent + "\nreturn new Component({}).renderVals();")(class {}) : {};
  const canvas = document.querySelector("x-dc");
  const binding = /^\s*\{\{\s*([^{}]+?)\s*\}\}\s*$/;

  function value(path, scope) {
    if (path === "true") return true;
    if (path === "false") return false;
    return path.split(".").reduce((value, name) => value?.[name], scope);
  }
  function interpolate(text, scope) {
    return text.replace(/\{\{\s*([^{}]+?)\s*\}\}/g, (_, path) => String(value(path, scope) ?? ""));
  }
  function attribute(text, scope) {
    const match = binding.exec(text);
    return match ? value(match[1], scope) : interpolate(text, scope);
  }
  function expand(node, scope) {
    if (node.nodeType === Node.TEXT_NODE) {
      node.textContent = interpolate(node.textContent, scope);
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE || node.localName === "style") return;
    if (node.localName === "sc-for" || node.localName === "sc-if") {
      const loop = node.localName === "sc-for";
      const result = attribute(node.getAttribute(loop ? "list" : "value"), scope);
      const contexts = loop
        ? result.map((row) => ({ ...scope, [node.getAttribute("as")]: row }))
        : result ? [scope] : [];
      for (const context of contexts) {
        for (const child of [...node.childNodes]) {
          const copy = child.cloneNode(true);
          node.before(copy);
          expand(copy, context);
        }
      }
      node.remove();
      return;
    }
    if (node.localName === "x-import") {
      const component = node.getAttribute("component-from-global-scope").split(".").at(-1);
      for (const child of [...node.childNodes]) expand(child, scope);
      const props = { children: [...node.childNodes] };
      for (const { name, value } of [...node.attributes]) {
        if (name !== "component-from-global-scope") {
          const key = name.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase());
          props[key] = attribute(value, scope);
        }
      }
      node.replaceWith(window.Blackbird[component](props));
      return;
    }
    for (const { name, value } of [...node.attributes]) {
      if (value.includes("{{")) {
        const resolved = attribute(value, scope);
        if (resolved == null || typeof resolved === "function") node.removeAttribute(name);
        else node.setAttribute(name, String(resolved));
      }
    }
    for (const child of [...node.childNodes]) expand(child, scope);
  }

  const helmet = canvas.querySelector("helmet");
  if (helmet) {
    document.head.append(...helmet.childNodes);
    helmet.remove();
  }
  if (document.documentElement.dataset.nativeMainFrame === "true") {
    const mat = canvas.firstElementChild;
    const frame = mat.firstElementChild;
    // Match the compositor's 10 px inset instead of the artboard's 24 px
    // decorative mat. Do not scale or change any client-region styles.
    mat.style.padding = "10px";
    frame.style.minHeight = "880px";
    frame.style.boxSizing = "border-box";
  }
  for (const child of [...canvas.childNodes]) expand(child, vals);
  canvas.replaceWith(...canvas.childNodes);
}
