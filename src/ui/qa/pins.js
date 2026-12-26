pins => {
  window.__loccleClearPins?.();
  if (!pins.length || !document.body) return;
  const layer = document.createElement('div');
  layer.style.cssText = 'all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483646;overflow:hidden';
  const shadow = layer.attachShadow({mode: 'closed'});
  const labels = pins.map(([number, css]) => {
    const label = document.createElement('span');
    label.textContent = number;
    label.style.cssText = 'position:absolute;background:#6155cc;color:white;font:600 12px/20px system-ui;text-align:center;min-width:20px;border-radius:12px;border:1px solid white';
    shadow.append(label);
    return {css, label};
  });
  document.documentElement.append(layer);
  let frame;
  const paint = () => {
    frame = null;
    const offsets = new Map();
    for (const {css, label} of labels) {
      const el = document.querySelector(css);
      const r = el?.getBoundingClientRect();
      label.hidden = !r || el === layer || !r.width || !r.height || r.bottom <= 0 || r.right <= 0;
      if (label.hidden) continue;
      const offset = offsets.get(css) || 0;
      offsets.set(css, offset + 24);
      label.style.left = Math.max(0, r.left + offset) + 'px';
      label.style.top = Math.max(0, r.top) + 'px';
    }
  };
  const queue = () => { if (frame == null) frame = requestAnimationFrame(paint); };
  const observer = new MutationObserver(queue);
  observer.observe(document.body, {subtree:true, childList:true, attributes:true});
  const events = new AbortController();
  const options = {capture:true, signal:events.signal};
  for (const type of ['scroll', 'resize', 'load', 'transitionend']) addEventListener(type, queue, options);
  window.__loccleClearPins = () => {
    observer.disconnect();
    events.abort();
    cancelAnimationFrame(frame);
    layer.remove();
    delete window.__loccleClearPins;
  };
  addEventListener('pagehide', window.__loccleClearPins, options);
  paint();
}