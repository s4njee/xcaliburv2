// Stand-in for the design canvas runtime that `design/*.dc.html` reference as ./support.js
// (the real one is not checked in). Enough of it to render an artboard statically:
// `<x-dc>` templates with {{expr}} interpolation, <sc-if value>, <sc-for list as>, a
// `DCLogic` component with setState, and <helmet> contents moved into <head>.
//
// Initial state can be overridden from the URL hash: Main.dc.html#view=icons&sel=readme
(function () {
  class DCLogic {
    constructor(props) {
      this.props = props || {};
      this.state = {};
    }
    setState(s) {
      Object.assign(this.state, s);
      render();
    }
  }
  window.DCLogic = DCLogic;

  let template = null;
  let host = null;
  let component = null;

  function evaluate(expr, scope) {
    try {
      return new Function('scope', 'with (scope) { return (' + expr + '); }')(scope);
    } catch (e) {
      return undefined;
    }
  }

  const ONLY = /^\s*\{\{([\s\S]+?)\}\}\s*$/;
  function interpolate(text, scope) {
    return text.replace(/\{\{([\s\S]+?)\}\}/g, (_, e) => {
      const v = evaluate(e, scope);
      return v === undefined || v === null ? '' : String(v);
    });
  }

  function expand(node, scope, out) {
    if (node.nodeType === Node.TEXT_NODE) {
      out.appendChild(document.createTextNode(interpolate(node.textContent, scope)));
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    const tag = node.tagName.toLowerCase();
    if (tag === 'sc-if') {
      const m = (node.getAttribute('value') || '').match(ONLY);
      if (m && evaluate(m[1], scope)) {
        for (const c of node.childNodes) expand(c, scope, out);
      }
      return;
    }
    if (tag === 'sc-for') {
      const m = (node.getAttribute('list') || '').match(ONLY);
      const as = node.getAttribute('as') || 'item';
      const list = (m && evaluate(m[1], scope)) || [];
      for (const item of list) {
        const inner = Object.assign(Object.create(scope), { [as]: item });
        for (const c of node.childNodes) expand(c, inner, out);
      }
      return;
    }
    const el = node.namespaceURI === 'http://www.w3.org/2000/svg'
      ? document.createElementNS(node.namespaceURI, node.tagName)
      : document.createElement(node.tagName);
    for (const a of node.attributes) {
      const m = a.value.match(ONLY);
      if (m && /^on/i.test(a.name)) {
        const fn = evaluate(m[1], scope);
        if (typeof fn === 'function') el.addEventListener(a.name.slice(2).toLowerCase(), fn);
        continue;
      }
      if (m) {
        const v = evaluate(m[1], scope);
        if (v === false || v === undefined || v === null) {
          if (/^aria-/.test(a.name)) el.setAttribute(a.name, 'false');
          continue;
        }
        el.setAttribute(a.name, v === true ? 'true' : String(v));
      } else {
        el.setAttribute(a.name, interpolate(a.value, scope));
      }
    }
    for (const c of node.childNodes) expand(c, scope, el);
    out.appendChild(el);
  }

  function render() {
    const vals = component ? component.renderVals() : {};
    const frag = document.createDocumentFragment();
    for (const c of template.childNodes) expand(c, vals, frag);
    host.replaceChildren(frag);
  }

  document.addEventListener('DOMContentLoaded', () => {
    for (const h of document.querySelectorAll('helmet')) {
      for (const c of [...h.childNodes]) document.head.appendChild(c);
      h.remove();
    }
    host = document.querySelector('x-dc');
    template = host.cloneNode(true);
    const script = document.querySelector('script[type="text/x-dc"]');
    if (script) {
      const props = JSON.parse(script.getAttribute('data-props') || '{}');
      // eslint-disable-next-line no-new-func
      const Component = new Function(script.textContent + '\nreturn Component;')();
      component = new Component(props);
      const hash = new URLSearchParams(location.hash.slice(1));
      for (const [k, v] of hash) component.state[k] = v;
    }
    render();
  });
})();
