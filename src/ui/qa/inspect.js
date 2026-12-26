(() => {
  window.__loccleStopPick?.();
  const box = document.createElement('div');
  box.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;outline:2px solid #6155cc;background:#6155cc22;display:none';
  document.documentElement.append(box);
  const details = document.createElement('div');
  details.style.cssText = 'all:initial;position:fixed;pointer-events:none;z-index:2147483647;display:none;left:8px;right:8px;background:#242532;color:white;border-radius:6px;padding:8px;font:12px/1.5 system-ui;white-space:pre-line;overflow-wrap:anywhere';
  document.documentElement.append(details);
  const events = new AbortController();
  const listen = (type, handler) => window.addEventListener(type, handler, {
    capture: true, signal: events.signal
  });
  const stop = window.__loccleStopPick = () => {
    events.abort();
    box.remove();
    details.remove();
    delete window.__loccleStopPick;
  };
  listen('pagehide', stop);
  listen('pointermove', e => {
    const r = e.target.getBoundingClientRect();
    const s = getComputedStyle(e.target);
    details.textContent = `${e.target.localName} · ${Math.round(r.width)} × ${Math.round(r.height)} px · ${s.fontSize} ${s.fontFamily.slice(0, 60)}\nColor ${s.color} · Background ${s.backgroundColor}\nPadding ${s.padding} · Margin ${s.margin}`;
    const above = e.clientY > innerHeight / 2;
    Object.assign(details.style, {display:'block', top:above?'8px':'auto', bottom:above?'auto':'8px'});
    Object.assign(box.style, {display:'block', left:r.left+'px', top:r.top+'px',
      width:r.width+'px', height:r.height+'px'});
  });
  const block = e => { e.preventDefault(); e.stopImmediatePropagation(); };
  for (const type of ['pointerdown','pointerup','mousedown','mouseup']) listen(type, block);
  listen('click', e => {
    block(e);
    if (!e.isTrusted) return;
    const path = [];
    for (let el = e.target; el; el = el.parentElement) {
      let index = 1;
      for (let prev = el.previousElementSibling; prev; prev = prev.previousElementSibling) index++;
      path.unshift(`:nth-child(${index})`);
    }
    stop();
    window.ipc.postMessage(path.join(' > '));
  });
})();